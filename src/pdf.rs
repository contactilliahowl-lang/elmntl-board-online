//! PDF drop: a PDF dropped on the board comes in as one picture per page ("slides"), and the web
//! links in it stay clickable (Ctrl+click, as on notes) through `Item::links`.
//!
//! The file is read in a helper process (this exe with `--pdf-pages <pdf> <dir>`): a PDF that
//! makes the reader fall over (or loop) can't take the app with it. Windows draws the pages
//! (Windows.Data.Pdf, so nothing extra to ship), `lopdf` reads the links.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The most pages taken from one PDF.
pub const MAX_PAGES: usize = 300;
/// The most links kept on one page, and the longest link.
pub const MAX_LINKS: usize = 100;
pub const MAX_URL: usize = 2048;
/// Pages are drawn this big on their longest side (pixels), whatever the PDF's own page size.
const PAGE_PX: f64 = 2560.0;
/// The helper is stopped after this long (and a little more per page).
const TIMEOUT: Duration = Duration::from_secs(60);

/// A web link on a picture: where (left, top, right, bottom in 0..1 of the whole picture) and
/// where it goes (http or https only).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Link {
    pub r: [f32; 4],
    pub url: String,
}

pub type Links = Arc<Vec<Link>>;

/// Links from a file, another app or the network: only sensible ones, at most `MAX_LINKS`.
pub fn checked(links: Vec<Link>) -> Vec<Link> {
    links
        .into_iter()
        .filter_map(|mut l| {
            let url = l.url.trim();
            let web = url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) || url.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"));
            if !web || url.len() > MAX_URL || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return None;
            }
            l.url = url.to_string();
            if !l.r.iter().all(|v| v.is_finite()) {
                return None;
            }
            let [a, b, c, d] = l.r.map(|v| v.clamp(0.0, 1.0));
            l.r = [a.min(c), b.min(d), a.max(c), b.max(d)];
            (l.r[2] - l.r[0] > 1e-4 && l.r[3] - l.r[1] > 1e-4).then_some(l)
        })
        .take(MAX_LINKS)
        .collect()
}

/// `checked`, as the item keeps them (None: no links).
pub fn checked_opt(links: Option<Vec<Link>>) -> Option<Links> {
    links.map(checked).filter(|l| !l.is_empty()).map(Arc::new)
}

/// The link at a point of an item (`at`: 0..1 of the whole picture).
pub fn link_at(links: &[Link], at: glam::DVec2) -> Option<&Link> {
    let (x, y) = (at.x as f32, at.y as f32);
    links.iter().rev().find(|l| x >= l.r[0] && x <= l.r[2] && y >= l.r[1] && y <= l.r[3])
}

pub fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// What the helper made: the pages' pictures (in order) and each one's links.
pub struct Split {
    pub pages: Vec<PathBuf>,
    pub links: Vec<Vec<Link>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Out {
    pages: usize,
    links: Vec<Vec<Link>>,
}

/// Turn a PDF into pictures in `dir` (one PNG per page) with the helper process. Slow: run it
/// off the app's own thread.
pub fn split(pdf: &Path, dir: &Path) -> Result<Split, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(exe)
        .arg("--pdf-pages")
        .arg(pdf)
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        // (A page done now and then: more time.)
        let done = std::fs::read_dir(dir).map_or(0, |d| d.count()) as u32;
        if start.elapsed() > TIMEOUT + Duration::from_secs(2) * done {
            let _ = child.kill();
            let _ = child.wait();
            return Err("reading the PDF took too long".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let out: Out = std::fs::read(dir.join("pages.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let pages: Vec<PathBuf> = (0..out.pages.min(MAX_PAGES)).map(|i| page_path(dir, i)).take_while(|p| p.is_file()).collect();
    if pages.is_empty() {
        return Err(if status.success() { "the PDF has no pages".into() } else { "the PDF can't be read".into() });
    }
    let mut links: Vec<Vec<Link>> = out.links.into_iter().map(checked).collect();
    links.resize(pages.len(), Vec::new());
    Ok(Split { pages, links })
}

fn page_path(dir: &Path, i: usize) -> PathBuf {
    dir.join(format!("page-{:03}.png", i + 1))
}

/// The helper: `--pdf-pages <pdf> <dir>`. Returns the exit code when this is the helper.
pub fn helper() -> Option<i32> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_none_or(|a| a != "--pdf-pages") || args.len() != 4 {
        return None;
    }
    let (pdf, dir) = (Path::new(&args[2]), Path::new(&args[3]));
    // Links first (cheap): pages.json is written once the pictures are there.
    let mut links = read_links(pdf).unwrap_or_default();
    let pages = match render(pdf, dir) {
        Ok(n) => n,
        Err(_) => return Some(1),
    };
    links.truncate(pages);
    let out = Out { pages, links };
    let _ = std::fs::write(dir.join("pages.json"), serde_json::to_vec(&out).unwrap_or_default());
    Some(0)
}

/// Draw every page (at most `MAX_PAGES`) to `dir` as PNGs; how many.
#[cfg(windows)]
fn render(pdf: &Path, dir: &Path) -> windows::core::Result<usize> {
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Storage::StorageFile;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
    use windows::core::HSTRING;

    unsafe { windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED)? };
    // (Windows wants a full path.)
    let full = std::path::absolute(pdf).unwrap_or_else(|_| pdf.to_path_buf());
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(full.as_os_str()))?.join()?;
    let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let n = (doc.PageCount()? as usize).min(MAX_PAGES);
    for i in 0..n {
        let page = doc.GetPage(i as u32)?;
        let size = page.Size()?;
        let (w, h) = (size.Width.max(1.0) as f64, size.Height.max(1.0) as f64);
        let k = (PAGE_PX / w.max(h)).clamp(0.5, 8.0);
        let opts = PdfPageRenderOptions::new()?;
        opts.SetDestinationWidth((w * k).round() as u32)?;
        opts.SetDestinationHeight((h * k).round() as u32)?;
        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &opts)?.join()?;
        let len = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(len)?.join()?;
        let mut png = vec![0u8; len as usize];
        reader.ReadBytes(&mut png)?;
        if std::fs::write(page_path(dir, i), &png).is_err() {
            return Ok(i);
        }
    }
    Ok(n)
}

#[cfg(not(windows))]
fn render(_pdf: &Path, _dir: &Path) -> Result<usize, ()> {
    Err(())
}

/// The web links on each page (in 0..1 of the page as Windows draws it: its crop box).
fn read_links(pdf: &Path) -> Option<Vec<Vec<Link>>> {
    use lopdf::{Dictionary, Document, Object};
    let doc = Document::load(pdf).ok()?;
    let deref = |o: &Object| -> Option<Object> {
        match o {
            Object::Reference(id) => doc.get_object(*id).ok().cloned(),
            o => Some(o.clone()),
        }
    };
    let nums = |o: &Object| -> Option<Vec<f32>> {
        let arr = deref(o)?;
        let arr = arr.as_array().ok()?;
        let v: Vec<f32> = arr.iter().filter_map(|x| deref(x).and_then(|x| x.as_float().ok())).collect();
        (v.len() == 4).then_some(v)
    };
    // A page's box, its own or from the pages above it.
    let page_box = |page: &Dictionary| -> Option<[f32; 4]> {
        let mut d = page.clone();
        for _ in 0..32 {
            for key in [b"CropBox".as_slice(), b"MediaBox".as_slice()] {
                if let Some(v) = d.get(key).ok().and_then(nums) {
                    return Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]);
                }
            }
            let parent = d.get(b"Parent").ok().and_then(deref)?;
            d = parent.as_dict().ok()?.clone();
        }
        None
    };
    let text = |o: &Object| -> Option<String> {
        match deref(o)? {
            Object::String(b, _) => Some(String::from_utf8_lossy(&b).into_owned()),
            _ => None,
        }
    };
    let mut out = Vec::new();
    for (_, id) in doc.get_pages().into_iter().take(MAX_PAGES) {
        let mut links = Vec::new();
        let page = doc.get_dictionary(id).ok();
        // (A turned page: its links would be in the wrong places. Rare in slides: none.)
        let turned = page.and_then(|p| p.get(b"Rotate").ok()).and_then(deref).and_then(|r| r.as_i64().ok()).is_some_and(|r| r.rem_euclid(360) != 0);
        if let (Some(page), false) = (page, turned)
            && let Some([x0, y0, x1, y1]) = page_box(page)
            && let Some(annots) = page.get(b"Annots").ok().and_then(deref)
            && let Ok(annots) = annots.as_array()
        {
            let (w, h) = ((x1 - x0).max(1e-3), (y1 - y0).max(1e-3));
            for a in annots.iter().take(1000) {
                let Some(a) = deref(a) else { continue };
                let Ok(a) = a.as_dict() else { continue };
                if a.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) != Some(b"Link".as_slice()) {
                    continue;
                }
                let Some(action) = a.get(b"A").ok().and_then(deref) else { continue };
                let Ok(action) = action.as_dict() else { continue };
                let Some(url) = action.get(b"URI").ok().and_then(text) else { continue };
                let Some(r) = a.get(b"Rect").ok().and_then(nums) else { continue };
                // (PDF: from the bottom up.)
                let (l, rr) = ((r[0].min(r[2]) - x0) / w, (r[0].max(r[2]) - x0) / w);
                let (t, b) = ((y1 - r[1].max(r[3])) / h, (y1 - r[1].min(r[3])) / h);
                links.push(Link { r: [l, t, rr, b], url });
            }
        }
        out.push(checked(links));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sensible_web_links_are_kept() {
        let l = |url: &str, r: [f32; 4]| Link { r, url: url.into() };
        let kept = checked(vec![
            l("https://elmntl.works", [0.1, 0.1, 0.3, 0.2]),
            l("HTTP://example.com/a", [0.5, 0.6, 0.4, 0.5]), // (sides swapped: put right)
            l("file:///C:/Windows/system32/calc.exe", [0.0, 0.0, 1.0, 1.0]),
            l("javascript:alert(1)", [0.0, 0.0, 1.0, 1.0]),
            l("https://a b.com", [0.0, 0.0, 1.0, 1.0]),
            l("https://x.com", [f32::NAN, 0.0, 1.0, 1.0]),
            l("https://x.com", [0.2, 0.2, 0.2, 0.9]), // (no width)
            l(&format!("https://x.com/{}", "a".repeat(MAX_URL)), [0.0, 0.0, 1.0, 1.0]),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].r, [0.4, 0.5, 0.5, 0.6]);
        let many: Vec<Link> = (0..500).map(|_| l("https://x.com", [0.0, 0.0, 1.0, 1.0])).collect();
        assert_eq!(checked(many).len(), MAX_LINKS);
        assert_eq!(link_at(&kept, glam::DVec2::new(0.2, 0.15)).map(|l| l.url.as_str()), Some("https://elmntl.works"));
        assert!(link_at(&kept, glam::DVec2::new(0.9, 0.9)).is_none());
    }
}

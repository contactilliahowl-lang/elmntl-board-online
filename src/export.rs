//! "Export" on a clip: it as an mp4 of its own. One that is an mp4 already is copied as it is;
//! another (mov, webm, ...) is made into one by ffmpeg.

use crate::{ffmpeg, online, video};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The name for the mp4 of a clip with this name (which may come from somebody else).
pub fn file_name(clip: &str) -> String {
    let name = online::safe_media_name(clip, "video");
    let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    format!("{stem}.mp4")
}

/// The clip as `name` ("shot.mp4") in this folder. Nothing is overwritten ("shot (2).mp4");
/// exported before and still the same: that file.
pub fn quick(clip: &Path, folder: &Path, name: &str) -> Result<PathBuf, String> {
    let stem = name.trim_end_matches(".mp4");
    let numbered = |k: u32| folder.join(if k == 1 { format!("{stem}.mp4") } else { format!("{stem} ({k}).mp4") });
    // (Another format: what comes out is compared, so it's made first.)
    let made = if is_mp4(clip) { None } else { Some(convert(clip, &numbered(1))?) };
    let whole = made.as_deref().unwrap_or(clip);
    let place = || {
        let size = std::fs::metadata(whole).map_err(|e| e.to_string())?.len();
        let hash = video::hash_file(whole)?;
        for file in (1..).map(numbered) {
            match std::fs::metadata(&file) {
                Ok(m) if m.len() == size && video::hash_file(&file) == Ok(hash) => return Ok(file),
                Ok(_) => continue,
                Err(_) if made.is_some() => return std::fs::rename(whole, &file).map(|()| file).map_err(|e| e.to_string()),
                Err(_) => return copy_whole(clip, file),
            }
        }
        Err("no free name".into())
    };
    let done = place();
    if let Some(part) = &made {
        let _ = std::fs::remove_file(part); // (gone already when it got its name)
    }
    done
}

/// The clip as the file picked in "Save as". A file that's there is replaced: the dialog asked.
/// (Not for a name it didn't see, with the missing .mp4 added.)
pub fn save_as(clip: &Path, picked: &Path) -> Result<PathBuf, String> {
    let name = picked.file_name().ok_or("no name")?.to_string_lossy();
    let file = if name.to_lowercase().ends_with(".mp4") { picked.to_path_buf() } else { picked.with_file_name(format!("{name}.mp4")) };
    if file != picked && file.exists() {
        return Err(format!("{name}.mp4 is already there"));
    }
    // (Picked the clip itself: that's it already.)
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(clip), std::fs::canonicalize(&file))
        && a == b
    {
        return Ok(file);
    }
    if is_mp4(clip) {
        return copy_whole(clip, file);
    }
    let part = convert(clip, &file)?;
    std::fs::rename(&part, &file).map(|()| file).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })
}

/// By what's in the file, not its name. (A mov is built the same way, with "qt" as its kind.)
fn is_mp4(clip: &Path) -> bool {
    let mut head = [0u8; 12];
    let read = std::fs::File::open(clip).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && &head[4..8] == b"ftyp" && &head[8..12] != b"qt  "
}

/// Beside where it goes, not under its name yet.
fn part_of(file: &Path) -> PathBuf {
    file.with_extension("mp4.part")
}

fn convert(clip: &Path, file: &Path) -> Result<PathBuf, String> {
    let part = part_of(file);
    ffmpeg::to_mp4(&ffmpeg::wait_ready()?, clip, &part).map(|()| part.clone()).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

/// Copied under its name only when it's whole.
fn copy_whole(clip: &Path, file: PathBuf) -> Result<PathBuf, String> {
    let part = part_of(&file);
    let done = std::fs::copy(clip, &part).and_then(|_| std::fs::rename(&part, &file));
    done.map(|()| file).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_end_in_mp4() {
        assert_eq!(file_name("shot.v2.mov"), "shot.v2.mp4");
        assert_eq!(file_name("clip.mp4"), "clip.mp4");
        for bad in ["..\\..\\evil.exe", "a/b:c?.webm", "", "CON.mp4"] {
            let n = file_name(bad);
            assert!(n.ends_with(".mp4") && !n.contains(['/', '\\', ':', '?']) && n != "CON.mp4", "{n}");
        }
    }

    #[test]
    fn mp4s_are_copied_as_they_are() {
        let dir = std::env::temp_dir().join(format!("elmntl-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (clip, mov) = (dir.join("in"), dir.join("mov.mp4"));
        std::fs::write(&clip, b"\0\0\0\x20ftypisom and the rest").unwrap();
        std::fs::write(&mov, b"\0\0\0\x20ftypqt   and the rest").unwrap();
        assert!(is_mp4(&clip) && !is_mp4(&mov) && !is_mp4(&dir.join("none")));
        // Once; a different one under that name stays.
        let a = quick(&clip, &dir, "a.mp4").unwrap();
        assert!(a == dir.join("a.mp4") && std::fs::read(&a).unwrap() == std::fs::read(&clip).unwrap());
        assert_eq!(quick(&clip, &dir, "a.mp4").unwrap(), a);
        std::fs::write(&a, b"another").unwrap();
        assert_eq!(quick(&clip, &dir, "a.mp4").unwrap(), dir.join("a (2).mp4"));
        assert_eq!(std::fs::read(&a).unwrap(), b"another");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

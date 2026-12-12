//! The log: what happened with connections and why, in <app folder>\logs (app.log and
//! server.log; kept to about 4 MB each). Codes and links are never written to it.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX: u64 = 2 * 1024 * 1024;

pub fn dir() -> PathBuf {
    crate::ffmpeg::app_dir().join("logs")
}

struct Tee {
    path: PathBuf,
    file: Option<File>,
    len: u64,
}

fn open(path: &Path) -> (Option<File>, u64) {
    let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    let len = f.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
    (f, len)
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf); // (there's none behind a windowed app)
        if self.len > MAX {
            self.file = None;
            let _ = std::fs::rename(&self.path, self.path.with_extension("old.log"));
            (self.file, self.len) = open(&self.path);
        }
        if let Some(f) = &mut self.file
            && f.write_all(buf).is_ok()
        {
            self.len += buf.len() as u64;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `name`: "app" or "server".
pub fn init(name: &str) {
    let _ = std::fs::create_dir_all(dir());
    let path = dir().join(format!("{name}.log"));
    let (file, len) = open(&path);
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,elmntl_board_online=info"))
        .target(env_logger::Target::Pipe(Box::new(Tee { path, file, len })))
        .write_style(env_logger::WriteStyle::Never)
        .init();
    log::info!("---- {name} V{} started (pid {})", env!("CARGO_PKG_VERSION"), std::process::id());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_stays_small() {
        let dir = std::env::temp_dir().join(format!("elmntl-log-{:016x}", crate::online::random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.log");
        let (file, len) = open(&path);
        let mut t = Tee { path: path.clone(), file, len };
        t.file.as_mut().unwrap().write_all(&vec![b'x'; MAX as usize + 1]).unwrap();
        t.len = MAX + 1;
        t.write_all(b"after\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"after\n");
        assert_eq!(std::fs::metadata(dir.join("app.old.log")).unwrap().len(), MAX + 1);
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

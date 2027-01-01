//! What HomeSM says when it has no window to say it in: `homesm.log` beside the program.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The log grows to this size; then it becomes `homesm.log.1`, in place of the one before.
const MOST: u64 = 5 * 1024 * 1024;
/// What is kept of the last words, to say why HomeSM ended.
const TAIL: usize = 2048;

pub struct Log {
    pub file: PathBuf,
    most: u64,
    tail: Vec<u8>,
}

impl Log {
    pub fn beside(program: &Path) -> Self {
        Self {
            file: program.with_file_name("homesm.log"),
            most: MOST,
            tail: Vec::new(),
        }
    }

    /// HomeSM starts again: what it said before is no reason any more.
    pub fn starts(&mut self) {
        self.tail.clear();
    }

    /// Writes `said` down. The file is open only meanwhile, so that it can be deleted or moved
    /// while HomeSM runs. A folder that takes no file costs the log, not the home.
    pub fn add(&mut self, said: &[u8]) {
        self.tail.extend_from_slice(said);
        let over = self.tail.len().saturating_sub(TAIL);
        self.tail.drain(..over);
        let size = std::fs::metadata(&self.file).map_or(0, |m| m.len());
        if size > 0 && size + said.len() as u64 > self.most {
            let _ = std::fs::rename(&self.file, self.file.with_extension("log.1"));
        }
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .and_then(|mut f| f.write_all(said));
    }

    /// Why HomeSM ended, in its own words: what follows its last `homesm: `.
    pub fn reason(&self) -> Option<String> {
        let said = String::from_utf8_lossy(&self.tail).replace('\r', "");
        let at = if said.starts_with("homesm: ") && !said.contains("\nhomesm: ") {
            0
        } else {
            said.rfind("\nhomesm: ")? + 1
        };
        let why = said.get(at + "homesm: ".len()..)?.trim();
        (!why.is_empty()).then(|| why.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(name: &str) -> Log {
        let dir = std::env::temp_dir().join(format!("homesm-tray-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Log::beside(&dir.join("homesm.exe"))
    }

    #[test]
    fn the_log_has_an_end() {
        let mut log = log("end");
        log.most = 100;
        for i in 0..30 {
            log.add(format!("line {i:02} of the log\n").as_bytes());
        }
        let now = std::fs::read_to_string(&log.file).unwrap();
        let before = std::fs::read_to_string(log.file.with_extension("log.1")).unwrap();
        assert!(now.len() <= 100 && before.len() <= 100, "{now}\n{before}");
        assert!(now.ends_with("line 29 of the log\n"));
        assert_eq!(std::fs::read_dir(log.file.parent().unwrap()).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(log.file.parent().unwrap());
    }

    #[test]
    fn why_it_ended() {
        let mut log = log("why");
        assert_eq!(log.reason(), None);
        log.add(b"INFO data folder D:\\x\r\n");
        assert_eq!(log.reason(), None);
        log.add(b"ERROR cannot listen on 127.0.0.1:8080: in use\nhomesm: cannot listen on ");
        log.add(b"127.0.0.1:8080: in use\n\nAnother program uses this port.\n");
        let why = "cannot listen on 127.0.0.1:8080: in use\n\nAnother program uses this port.";
        assert_eq!(log.reason().as_deref(), Some(why));
        log.starts();
        log.add(b"INFO data folder D:\\x\r\n");
        assert_eq!(log.reason(), None);
        let _ = std::fs::remove_dir_all(log.file.parent().unwrap());
    }
}

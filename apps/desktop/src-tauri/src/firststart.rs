// The first-start report: until AIDrive has once come up healthy on this
// computer, why it did not goes to %LOCALAPPDATA%\AIDrive\logs\first-start.txt,
// a short, fixed place a pilot user can find and send back. The first
// healthy start writes "started OK" there and ends the reporting.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const DONE: &str = "first-start-ok";
const TAIL_LINES: usize = 30;

pub fn report_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| {
        PathBuf::from(d)
            .join("AIDrive")
            .join("logs")
            .join("first-start.txt")
    })
}

pub struct FirstStart {
    data: PathBuf,
    file: PathBuf,
    last: Mutex<String>,
    done: AtomicBool,
}

impl FirstStart {
    /// None once AIDrive has started healthy with this data folder.
    pub fn open(data: &Path) -> Option<FirstStart> {
        if data.join(DONE).is_file() {
            return None;
        }
        Some(FirstStart {
            data: data.to_path_buf(),
            file: report_path()?,
            last: Mutex::new(String::new()),
            done: AtomicBool::new(false),
        })
    }

    /// Rewrites the report for a new reason; the same reason again is skipped.
    pub fn fail(&self, reason: &str, logs: Option<&Path>) {
        if self.done.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut last = self.last.lock().unwrap();
            if *last == reason {
                return;
            }
            *last = reason.to_owned();
        }
        let product = crate::brand::name();
        let mut text = header(&format!("{product} did not start: {reason}"));
        text.push_str(&format!(
            "\nPlease send this file to the person who gave you {product}.\n\
             It holds the error and the end of {product}'s logs; no project files.\n"
        ));
        if let Some(logs) = logs {
            text.push_str(&log_tails(logs));
        }
        self.write(&text);
    }

    pub fn ok(&self) {
        if self.done.swap(true, Ordering::SeqCst) {
            return;
        }
        self.write(&header(&format!("{} started OK.", crate::brand::name())));
        let _ = fs::write(self.data.join(DONE), "");
    }

    fn write(&self, text: &str) {
        if let Some(dir) = self.file.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&self.file, text.replace('\n', "\r\n"));
    }
}

fn header(status: &str) -> String {
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let value = |name| crate::win::machine_value(key, name).unwrap_or_default();
    let product = crate::brand::name();
    format!(
        "{product} first start\n\
         {product} version: {}\n\
         Windows: {} {} (build {})\n\
         Started as administrator: {}\n\
         \n{status}\n",
        env!("CARGO_PKG_VERSION"),
        value("ProductName"),
        value("DisplayVersion"),
        value("CurrentBuildNumber"),
        if crate::win::elevated() { "yes" } else { "no" },
    )
}

// The newest logs first, each cut to its last lines.
fn log_tails(dir: &Path) -> String {
    let mut logs: Vec<_> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect()
        })
        .unwrap_or_default();
    logs.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = String::new();
    for (_, path) in logs.iter().take(6) {
        let Ok(bytes) = fs::read(path) else { continue };
        let text =
            String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(64 * 1024)..]).into_owned();
        let lines: Vec<&str> = text.lines().collect();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push_str(&format!("\n--- {name} (last {TAIL_LINES} lines) ---\n"));
        for line in &lines[lines.len().saturating_sub(TAIL_LINES)..] {
            out.push_str(&mask_secrets(line));
            out.push('\n');
        }
    }
    out
}

// A password inside a connection URL (scheme://user:password@host) is masked.
fn mask_secrets(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '"')
            .unwrap_or(tail.len());
        let (url, after) = tail.split_at(end);
        match (url.find('@'), url.find(':')) {
            (Some(a), Some(c)) if c < a => {
                out.push_str(&url[..c + 1]);
                out.push_str("***");
                out.push_str(&url[a..]);
            }
            _ => out.push_str(url),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::mask_secrets;

    #[test]
    fn connection_passwords_are_masked() {
        assert_eq!(
            mask_secrets("url postgres://aidrive_app:s3cret@127.0.0.1:55440/aidrive ok"),
            "url postgres://aidrive_app:***@127.0.0.1:55440/aidrive ok"
        );
        assert_eq!(
            mask_secrets("http://127.0.0.1:8180/readyz"),
            "http://127.0.0.1:8180/readyz"
        );
        assert_eq!(mask_secrets("no url here"), "no url here");
    }
}

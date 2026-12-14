// aidrive-extract: reads the text of one PDF or XLSX file and prints one JSON
// object on stdout. The API runs it as a short-lived child process per file
// (on Windows inside a Job Object with a memory cap and a deadline), so a
// hostile or broken file can only take this process down, never the API.
//
// Usage: aidrive-extract --pdfium <path to pdfium.dll> <input file>
//
// Every limit below is enforced here; the API checks the output again.
mod pdf;
mod sheet;
mod text;

use serde::Serialize;
use std::path::{Path, PathBuf};

pub const MAX_CHARS: usize = 1_000_000;
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const CHUNK_BYTES: usize = 8 * 1024;

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Everything readable was read.
    Done,
    /// A limit stopped extraction; `coverage` says how far it got.
    Partial,
    /// The file opened but holds no extractable text (for example a scan).
    Empty,
    /// The file is encrypted and needs a password.
    Password,
    /// Not a PDF or XLSX by its own signature.
    Unsupported,
    /// The file could not be parsed.
    Failed,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Unit {
    pub locator: serde_json::Value,
    pub text: String,
}

#[derive(Serialize, Debug)]
pub struct Output {
    pub format: &'static str,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub coverage: serde_json::Value,
    pub units: Vec<Unit>,
}

impl Output {
    pub fn refused(format: &'static str, status: Status, detail: &str) -> Output {
        Output {
            format,
            status,
            detail: Some(detail.to_owned()),
            coverage: serde_json::json!({}),
            units: vec![],
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    Pdf,
    Xlsx,
    Encrypted,
    Other,
}

/// The format comes from the file's own signature, never from its name.
pub fn sniff(head: &[u8]) -> Kind {
    if head.starts_with(b"%PDF-") {
        Kind::Pdf
    } else if head.starts_with(b"PK\x03\x04") {
        Kind::Xlsx
    } else if head.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        // An encrypted Office file is a compound (OLE) container, not a ZIP.
        Kind::Encrypted
    } else {
        Kind::Other
    }
}

pub fn extract(input: &Path, pdfium: &Path) -> Output {
    let mut head = [0u8; 8];
    let read = std::fs::File::open(input).and_then(|mut f| {
        use std::io::Read;
        f.read(&mut head)
    });
    match read {
        Err(_) => Output::refused("unknown", Status::Failed, "The file could not be read."),
        Ok(n) => match sniff(&head[..n]) {
            Kind::Pdf => pdf::extract(input, pdfium),
            Kind::Xlsx => sheet::extract(input),
            Kind::Encrypted => Output::refused(
                "xlsx",
                Status::Password,
                "This workbook is encrypted; text can't be read without its password.",
            ),
            Kind::Other => Output::refused(
                "unknown",
                Status::Unsupported,
                "Only PDF and XLSX files have their text extracted.",
            ),
        },
    }
}

fn args() -> Result<(PathBuf, PathBuf), String> {
    let mut pdfium = None;
    let mut input = None;
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        if arg == "--pdfium" {
            pdfium = it.next().map(PathBuf::from);
        } else if input.is_none() {
            input = Some(PathBuf::from(arg));
        } else {
            return Err("usage: aidrive-extract --pdfium <pdfium.dll> <file>".into());
        }
    }
    match (pdfium, input) {
        (Some(p), Some(i)) => Ok((p, i)),
        _ => Err("usage: aidrive-extract --pdfium <pdfium.dll> <file>".into()),
    }
}

fn main() {
    let (pdfium, input) = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let out = extract(&input, &pdfium);
    match serde_json::to_string(&out) {
        Ok(json) => println!("{json}"),
        Err(_) => std::process::exit(1),
    }
}

#[cfg(test)]
mod tests;

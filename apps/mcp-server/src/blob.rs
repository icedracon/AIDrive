// Binary file transfer for the MCP tools: base64 / local-path input, raw
// upload to the API, and saving downloaded versions under a private folder.
use std::path::{Path, PathBuf};

// The API enforces its configured limit; this only bounds what is read into memory.
pub const LOCAL_READ_CEILING: u64 = 100 * 1024 * 1024;

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let body = match input.find(";base64,") {
        Some(i) if input.starts_with("data:") => &input[i + 8..],
        _ => input,
    };
    let mut out = Vec::with_capacity(body.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut padding = 0;
    for c in body.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err("content_base64 is not valid base64".into()),
        };
        if padding > 0 {
            return Err("content_base64 has data after padding".into());
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if bits >= 6 || padding > 2 {
        return Err("content_base64 has a truncated last group".into());
    }
    Ok(out)
}

pub fn read_local(path: &str, limit: u64) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot read local_path: {e}"))?;
    if !meta.is_file() {
        return Err("local_path must be a regular file".into());
    }
    if meta.len() > limit {
        return Err(format!(
            "local_path is {} bytes; the limit is {limit} bytes",
            meta.len()
        ));
    }
    std::fs::read(path).map_err(|e| format!("Cannot read local_path: {e}"))
}

// Names come from the shared space (other agents chose them), so they are
// made safe for Windows and kept inside the target folder.
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }
    if s.is_empty() || s == "." || s == ".." {
        return "file".into();
    }
    s.chars().take(200).collect()
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub fn download_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIDRIVE_DOWNLOAD_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Path::new(&local).join("AIDrive").join("downloads");
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    Path::new(&home).join(".local/share/aidrive/downloads")
}

pub fn save(
    root: &Path,
    file: &str,
    version: &str,
    name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    if !is_uuid(file) || !is_uuid(version) {
        return Err("unexpected file or version id".into());
    }
    let dir = root.join(file).join(version);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let name = safe_name(name);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    // An assistant may have edited an earlier copy; keep it and use the
    // next free "name (n).ext" instead of overwriting.
    for n in 1..1000 {
        let candidate = if n == 1 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(bytes)
                    .map_err(|e| format!("Cannot write {}: {e}", candidate.display()))?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if std::fs::read(&candidate).is_ok_and(|existing| existing == bytes) {
                    return Ok(candidate);
                }
            }
            Err(e) => return Err(format!("Cannot write {}: {e}", candidate.display())),
        }
    }
    Err(format!("Too many local copies in {}", dir.display()))
}

pub fn query_escape(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_accepts_standard_url_safe_and_data_urls() {
        assert_eq!(decode_base64("JVBERi0xLjcK").unwrap(), b"%PDF-1.7\n");
        assert_eq!(decode_base64("AP/+").unwrap(), vec![0, 255, 254]);
        assert_eq!(decode_base64("AP_-").unwrap(), vec![0, 255, 254]);
        assert_eq!(decode_base64("aGk=").unwrap(), b"hi");
        assert_eq!(decode_base64("aGk").unwrap(), b"hi");
        assert_eq!(decode_base64("aG\nk=").unwrap(), b"hi");
        assert_eq!(
            decode_base64("data:application/pdf;base64,aGk=").unwrap(),
            b"hi"
        );
        assert_eq!(decode_base64("").unwrap(), b"");
        assert!(decode_base64("a").is_err());
        assert!(decode_base64("aGk=x").is_err());
        assert!(decode_base64("a$==").is_err());
    }

    #[test]
    fn names_are_safe_on_windows() {
        assert_eq!(safe_name("contract v2.pdf"), "contract v2.pdf");
        assert_eq!(safe_name("..\\..\\evil.exe"), ".._.._evil.exe");
        assert_eq!(safe_name("a:b|c?.zip"), "a_b_c_.zip");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("computer.png"), "computer.png");
        assert_eq!(safe_name("trail. . "), "trail");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name("պատկեր.png"), "պատկեր.png");
    }

    #[test]
    fn saves_inside_root_only_for_real_ids() {
        let root = std::env::temp_dir().join(format!("aidrive-blob-test-{}", std::process::id()));
        let id = "11111111-2222-4333-8444-555555555555";
        let path = save(&root, id, id, "../x.bin", &[1, 2]).unwrap();
        assert!(path.starts_with(&root));
        assert_eq!(std::fs::read(&path).unwrap(), vec![1, 2]);
        assert!(save(&root, "../..", id, "x", &[]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_again_never_overwrites_a_changed_local_copy() {
        let root = std::env::temp_dir().join(format!("aidrive-blob-keep-{}", std::process::id()));
        let id = "11111111-2222-4333-8444-555555555555";
        let first = save(&root, id, id, "deck.pptx", &[1]).unwrap();
        assert_eq!(save(&root, id, id, "deck.pptx", &[1]).unwrap(), first);
        std::fs::write(&first, [9, 9]).unwrap();
        let second = save(&root, id, id, "deck.pptx", &[1]).unwrap();
        assert_ne!(second, first);
        assert_eq!(second.file_name().unwrap(), "deck (2).pptx");
        assert_eq!(std::fs::read(&first).unwrap(), vec![9, 9]);
        assert_eq!(std::fs::read(&second).unwrap(), vec![1]);
        let noext = save(&root, id, id, "README", &[1]).unwrap();
        std::fs::write(&noext, [2]).unwrap();
        assert_eq!(
            save(&root, id, id, "README", &[1])
                .unwrap()
                .file_name()
                .unwrap(),
            "README (2)"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_files_are_checked_before_reading() {
        let dir = std::env::temp_dir().join(format!("aidrive-local-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.bin");
        std::fs::write(&file, [0u8; 10]).unwrap();
        assert_eq!(read_local(file.to_str().unwrap(), 10).unwrap().len(), 10);
        assert!(
            read_local(file.to_str().unwrap(), 9)
                .unwrap_err()
                .contains("limit")
        );
        assert!(read_local(dir.to_str().unwrap(), 10).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

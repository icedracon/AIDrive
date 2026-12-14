// Why a service program did not run, in words the owner can act on: a
// Windows exit status named, and for "DLL not found" the DLL itself, read
// from the program's import table and the folders Windows would search.
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
};

const DLL_NOT_FOUND: u32 = 0xC000_0135;
const ENTRY_POINT_NOT_FOUND: u32 = 0xC000_0139;
const BAD_IMAGE: u32 = 0xC000_007B;
const DLL_INIT_FAILED: u32 = 0xC000_0142;
const ACCESS_VIOLATION: u32 = 0xC000_0005;
const STACK_OVERFLOW: u32 = 0xC000_00FD;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The DLL names (lower case) in a PE file's import and delay-import tables.
pub fn imports(bytes: &[u8]) -> Vec<String> {
    let parse = || -> Option<Vec<String>> {
        if u16_at(bytes, 0)? != 0x5A4D {
            return None;
        }
        let pe = u32_at(bytes, 0x3C)? as usize;
        if u32_at(bytes, pe)? != 0x4550 {
            return None;
        }
        let sections = u16_at(bytes, pe + 6)? as usize;
        let opt = pe + 24;
        let dirs = opt
            + if u16_at(bytes, opt)? == 0x20B {
                112
            } else {
                96
            };
        let table = opt + u16_at(bytes, pe + 20)? as usize;
        let offset = |rva: u32| -> Option<usize> {
            (0..sections).find_map(|i| {
                let s = table + 40 * i;
                let va = u32_at(bytes, s + 12)?;
                let size = u32_at(bytes, s + 8)?.max(u32_at(bytes, s + 16)?);
                if rva >= va && rva < va + size {
                    Some((rva - va + u32_at(bytes, s + 20)?) as usize)
                } else {
                    None
                }
            })
        };
        let mut names = Vec::new();
        // Imports: 20-byte entries, name at +12. Delay imports: 32 bytes, +4.
        for (index, entry, name_at) in [(1usize, 20usize, 12usize), (13, 32, 4)] {
            let rva = u32_at(bytes, dirs + 8 * index)?;
            if rva == 0 {
                continue;
            }
            let Some(mut at) = offset(rva) else { continue };
            while let Some(name_rva) = u32_at(bytes, at + name_at).filter(|&r| r != 0) {
                let start = offset(name_rva)?;
                let end = start + bytes.get(start..)?.iter().position(|&c| c == 0)?;
                let name = String::from_utf8_lossy(&bytes[start..end]).to_ascii_lowercase();
                if !names.contains(&name) {
                    names.push(name);
                }
                at += entry;
            }
        }
        Some(names)
    };
    parse().unwrap_or_default()
}

/// The folders Windows searches for a program's DLLs: its own folder, the
/// system folders, then PATH.
fn search_dirs(program: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = program
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    if let Some(root) = env::var_os("SystemRoot").map(PathBuf::from) {
        dirs.push(root.join("System32"));
        dirs.push(root);
    }
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    dirs
}

/// DLLs that `program`, or a DLL it loads from its own folder, imports but
/// that no searched folder has. API sets (api-ms-*, ext-ms-*) are Windows'.
pub fn missing_dlls(program: &Path) -> Vec<String> {
    missing_in(program, &search_dirs(program))
}

fn missing_in(program: &Path, dirs: &[PathBuf]) -> Vec<String> {
    let mut missing = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut queue = vec![program.to_path_buf()];
    while let Some(file) = queue.pop() {
        let Ok(bytes) = fs::read(&file) else { continue };
        for dll in imports(&bytes) {
            if dll.starts_with("api-ms-") || dll.starts_with("ext-ms-") || !seen.insert(dll.clone())
            {
                continue;
            }
            match dirs.iter().map(|d| d.join(&dll)).find(|p| p.is_file()) {
                // Only the program's own folder is ours to look inside.
                Some(found) if found.parent() == program.parent() => queue.push(found),
                Some(_) => {}
                None => {
                    missing.insert(dll);
                }
            }
        }
    }
    missing.into_iter().collect()
}

/// Why Windows refused to start a program at all.
pub fn spawn_reason(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        // ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION and its relatives.
        Some(4551) | Some(4550) | Some(4553) => {
            "Windows Smart App Control or an app control policy blocked it (it is not signed yet)"
                .into()
        }
        Some(1260) => "a Windows policy blocks this program".into(),
        Some(225) | Some(226) => "Windows Security blocked or removed it as a threat".into(),
        Some(2) | Some(3) => {
            format!(
                "its file is missing (an antivirus may have removed it); reinstall {}",
                crate::brand::name()
            )
        }
        Some(5) => "access was denied (an antivirus or a folder permission blocks it)".into(),
        Some(193) | Some(216) => "its file is damaged or built for another Windows".into(),
        _ => e.to_string(),
    }
}

/// What an exit code means, as the end of "X failed: ...".
pub fn exit_reason(code: Option<i32>, program: &Path) -> String {
    let Some(code) = code else {
        return "it was stopped".into();
    };
    match code as u32 {
        DLL_NOT_FOUND => {
            let missing = missing_dlls(program);
            if missing.is_empty() {
                "a required DLL was not found".into()
            } else {
                format!("missing runtime DLL {}", missing.join(", "))
            }
        }
        ENTRY_POINT_NOT_FOUND => "a DLL is the wrong version (entry point not found)".into(),
        BAD_IMAGE => "a DLL is damaged or built for another Windows".into(),
        DLL_INIT_FAILED => "it could not start (a DLL failed to initialise)".into(),
        ACCESS_VIOLATION | STACK_OVERFLOW => format!("it crashed (0x{:08X})", code as u32),
        c if c >= 0xC000_0000 => format!("Windows stopped it (0x{c:08X})"),
        _ => format!("exit code {code}"),
    }
}

/// The line of a log most likely to say what went wrong: the last that
/// reads like an error, else the last non-empty one.
pub fn log_hint(log: &Path) -> Option<String> {
    let text = fs::read(log).ok()?;
    let tail = &text[text.len().saturating_sub(16 * 1024)..];
    let text = String::from_utf8_lossy(tail);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let error = |l: &&&str| {
        let l = l.to_ascii_lowercase();
        ["error", "fatal", "panic", "could not", "cannot", "failed"]
            .iter()
            .any(|w| l.contains(w))
    };
    lines
        .iter()
        .rev()
        .find(error)
        .or(lines.last())
        .map(|l| l.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_own_program_carries_its_c_runtime() {
        let me = fs::read(env::current_exe().unwrap()).unwrap();
        let dlls = imports(&me);
        assert!(dlls.iter().any(|d| d == "kernel32.dll"), "{dlls:?}");
        assert!(
            !dlls
                .iter()
                .any(|d| d.starts_with("vcruntime") || d.starts_with("msvcp")),
            "linked against the Visual C++ runtime DLLs: {dlls:?}"
        );
        assert!(missing_dlls(&env::current_exe().unwrap()).is_empty());
    }

    #[test]
    fn a_dll_nobody_has_is_named() {
        // A copy of a system program in an empty folder, searched only there,
        // misses exactly what it imports (API sets aside).
        let dir = env::temp_dir().join(format!("aidrive-diagnose-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("probe.exe");
        fs::copy(env::current_exe().unwrap(), &exe).unwrap();
        let missing = missing_in(&exe, std::slice::from_ref(&dir));
        let _ = fs::remove_dir_all(&dir);
        assert!(missing.contains(&"kernel32.dll".to_string()), "{missing:?}");
        assert!(missing.iter().all(|d| !d.starts_with("api-ms-")));
    }

    #[test]
    fn exit_codes_read_as_reasons() {
        let me = env::current_exe().unwrap();
        assert_eq!(exit_reason(Some(1), &me), "exit code 1");
        assert_eq!(
            exit_reason(Some(0xC000_0135_u32 as i32), &me),
            "a required DLL was not found"
        );
        assert!(exit_reason(Some(0xC000_0005_u32 as i32), &me).starts_with("it crashed"));
        assert_eq!(exit_reason(None, &me), "it was stopped");
    }

    #[test]
    fn the_log_hint_is_the_last_error_line() {
        let log = env::temp_dir().join(format!("aidrive-hint-{}.log", std::process::id()));
        fs::write(
            &log,
            "The files belonging to this database system...\n\ninitdb: error: could not create directory \"x\": Permission denied\ninitdb: removing data directory\n",
        )
        .unwrap();
        let hint = log_hint(&log);
        let _ = fs::remove_file(&log);
        assert_eq!(
            hint.as_deref(),
            Some("initdb: error: could not create directory \"x\": Permission denied")
        );
    }
}

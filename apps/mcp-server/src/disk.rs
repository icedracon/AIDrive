// Disk cleanup on top of the file index (migration 0026). The client measures
// sizes and free space, finds build folders in bound folders, and writes the
// brief section that asks what may go. AIDrive never deletes: a passed review
// date or a full disk is a reason to ask, not permission.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const GIB: u64 = 1024 * 1024 * 1024;

/// Total bytes of a file or folder tree and its newest write, without
/// following links. Stops counting after `max_entries` entries (then the size
/// is a lower bound).
pub fn size_of(path: &Path, max_entries: usize) -> (u64, Option<SystemTime>, bool) {
    let mut total = 0u64;
    let mut newest: Option<SystemTime> = None;
    let mut seen = 0usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        seen += 1;
        if seen > max_entries {
            return (total, newest, true);
        }
        if let Ok(m) = meta.modified() {
            newest = Some(newest.map_or(m, |n| n.max(m)));
        }
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(&p) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else if meta.is_file() {
            total += meta.len();
        }
    }
    (total, newest, false)
}

/// Free and total bytes of the disk that holds `path`.
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            avail: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: a NUL-terminated wide string and three valid out pointers.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some((avail, total))
}

#[cfg(not(windows))]
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    let out = crate::console::command("df")
        .arg("-Pk")
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let cols: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let total = cols.get(1)?.parse::<u64>().ok()? * 1024;
    let avail = cols.get(3)?.parse::<u64>().ok()? * 1024;
    Some((avail, total))
}

/// The volume (mount point) that holds `path`, as a comparable key.
#[cfg(windows)]
pub fn volume_of(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(name: *const u16, out: *mut u16, len: u32) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut out = [0u16; 1024];
    // SAFETY: a NUL-terminated wide string and an out buffer of the stated length.
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
    let n = out.iter().position(|&c| c == 0)?;
    (ok != 0 && n > 0).then(|| String::from_utf16_lossy(&out[..n]).to_lowercase())
}

#[cfg(not(windows))]
pub fn volume_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| m.dev().to_string())
}

/// Items on the same volume as `place` (or whose volume is unknown): only
/// those free space where the warning was measured.
pub fn on_volume(items: Vec<Found>, place: &Path) -> Vec<Found> {
    match volume_of(place) {
        Some(want) => keep_volume(items, &want, |p| volume_of(Path::new(p))),
        None => items,
    }
}

pub fn keep_volume(
    items: Vec<Found>,
    want: &str,
    volume: impl Fn(&str) -> Option<String>,
) -> Vec<Found> {
    items
        .into_iter()
        .filter(|f| volume(&f.path).is_none_or(|v| v == want))
        .collect()
}

/// Low means under 10% free or under 20 GiB free.
pub fn is_low(free: u64, total: u64) -> bool {
    free < 20 * GIB || (total > 0 && free * 10 < total)
}

/// Critical means under 10 GiB or under 2% free: every prompt hears about it.
pub fn is_critical(free: u64, total: u64) -> bool {
    free < 10 * GIB || (total > 0 && free * 50 < total)
}

/// One folder the watcher's machine-wide scan measured.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Found {
    pub path: String,
    pub kind: String,
    pub purpose: String,
    pub size: u64,
}

pub const SCRATCH_PURPOSE: &str = "scratchpad of one Claude Code session (its temporary files)";

/// Claude Code session scratchpads (TEMP/claude/<project>/<session>/scratchpad).
/// Renders and probes land there, outside every bound folder.
pub fn scratch_dirs(temp: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for project in fs::read_dir(temp.join("claude"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for session in fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let p = session.path().join("scratchpad");
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Build and package folders under every root (a root inside another root is
/// walked once) and scratchpads of at least 256 MB, each measured. Local only.
pub fn scan(roots: &[PathBuf], scratch: &[PathBuf]) -> Vec<Found> {
    let text = |p: &Path| p.display().to_string();
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in roots {
        // Every root is walked (depth counts from it, so a deep nested root
        // is not cut off); a folder reached from two roots is measured once.
        for (p, kind, purpose) in find_build_dirs(root, 6) {
            if !seen.insert(text(&p).replace('/', "\\").to_lowercase()) {
                continue;
            }
            let size = size_of(&p, 3_000_000).0;
            items.push(Found {
                path: text(&p),
                kind: kind.into(),
                purpose: purpose.into(),
                size,
            });
        }
    }
    for p in scratch {
        let size = size_of(p, 3_000_000).0;
        if size >= 256 * 1024 * 1024 {
            items.push(Found {
                path: text(p),
                kind: "scratch".into(),
                purpose: SCRATCH_PURPOSE.into(),
                size,
            });
        }
    }
    items
}

/// Biggest first, without counting a folder twice (one inside another).
pub fn biggest(items: &[Found], top: usize) -> Vec<Found> {
    let mut sorted: Vec<&Found> = items.iter().filter(|f| f.size > 0).collect();
    sorted.sort_by_key(|f| std::cmp::Reverse(f.size));
    let mut out: Vec<Found> = Vec::new();
    for f in sorted {
        if out.len() == top {
            break;
        }
        let nested = out.iter().any(|o| {
            crate::capture::within(&f.path, &o.path) || crate::capture::within(&o.path, &f.path)
        });
        if !nested {
            out.push(f.clone());
        }
    }
    out
}

/// This computer's last scan, kept next to the chat inbox (never uploaded).
pub fn scan_path() -> PathBuf {
    crate::inbox::chats_dir().with_file_name("disk-scan.json")
}

pub fn save_scan(items: &[Found], now: u64) {
    let path = scan_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(
        path,
        serde_json::json!({"at": now, "items": items}).to_string(),
    );
}

/// (seconds since the scan, items that still exist).
pub fn load_scan(now: u64) -> Option<(u64, Vec<Found>)> {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(scan_path()).ok()?).ok()?;
    let items: Vec<Found> = serde_json::from_value(v["items"].clone()).ok()?;
    let at = v["at"].as_u64()?;
    let live = items
        .into_iter()
        .filter(|f| Path::new(&f.path).exists())
        .collect();
    Some((now.saturating_sub(at), live))
}

/// Low: once per session every 6 hours. Critical: every prompt.
pub fn should_warn(critical: bool, last: Option<u64>, now: u64) -> bool {
    critical || last.is_none_or(|t| now.saturating_sub(t) >= 6 * 3600)
}

fn ago(secs: u64) -> String {
    if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else {
        format!("{} h ago", secs / 3600)
    }
}

/// The hook's warning: (context for the assistant, line shown to the person).
pub fn warning_text(
    free: u64,
    total: u64,
    critical: bool,
    scan: Option<(u64, Vec<Found>)>,
) -> (String, String) {
    let level = if critical { "almost full" } else { "low" };
    let (list, short) = match &scan {
        Some((age, items)) if !items.is_empty() => {
            let top = biggest(items, 5);
            let list = top
                .iter()
                .map(|f| format!("- {} {} [{}] {}", human(f.size), f.path, f.kind, f.purpose))
                .collect::<Vec<_>>()
                .join("\n");
            let short = top
                .iter()
                .take(3)
                .map(|f| format!("{} {}", human(f.size), f.path))
                .collect::<Vec<_>>()
                .join("; ");
            (
                format!(
                    "Biggest folders on this disk (measured {}):\n{list}",
                    ago(*age)
                ),
                format!(" Biggest: {short}."),
            )
        }
        Some((age, _)) => (
            format!(
                "The last scan found no large build folders on this disk (measured {}).",
                ago(*age)
            ),
            String::new(),
        ),
        None => (
            "AIDrive has not measured folders on this disk yet (the watcher does it every hour)."
                .to_owned(),
            String::new(),
        ),
    };
    let stop = if critical {
        " Do not start large writes (renders, builds, downloads) until space is freed."
    } else {
        ""
    };
    (
        format!(
            "AIDrive disk warning: disk space is {level}, {} free of {} on this disk. Tell the owner in your next reply, before other work.{stop} {list}\nAsk the owner which to remove and say how much each frees; delete nothing without their yes, and check with the session that made a folder before deleting it. The brief (get_project_brief) has this space's registered items and review dates.",
            human(free),
            human(total)
        ),
        format!(
            "AIDrive: disk space is {level}, {} free of {}.{short} Nothing is deleted automatically.",
            human(free),
            human(total)
        ),
    )
}

/// What the prompt hook adds when the disk is low, at most as often as
/// should_warn allows for this session; records when it warned.
pub fn hook_warning(session: &str, cwd: &Path, now: u64) -> Option<(String, String)> {
    let (free, total) = free_space(cwd)?;
    if !is_low(free, total) {
        return None;
    }
    let critical = is_critical(free, total);
    let id: String = session
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(80)
        .collect();
    let mark = crate::inbox::chats_dir()
        .with_file_name("disk-warned")
        .join(id);
    let last = fs::read_to_string(&mark)
        .ok()
        .and_then(|s| s.trim().parse().ok());
    if !should_warn(critical, last, now) {
        return None;
    }
    if let Some(dir) = mark.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(&mark, now.to_string());
    let scan = load_scan(now).map(|(age, items)| (age, on_volume(items, cwd)));
    Some(warning_text(free, total, critical, scan))
}

/// What a folder is, if it is a known build or package folder.
pub fn build_kind(dir: &Path) -> Option<(&'static str, &'static str)> {
    let name = dir.file_name()?.to_string_lossy().to_lowercase();
    let parent = dir.parent()?;
    match name.as_str() {
        "target"
            if dir.join(".rustc_info.json").exists()
                || dir.join("CACHEDIR.TAG").exists()
                || parent.join("Cargo.toml").exists() =>
        {
            Some(("build", "Rust build output (rebuildable with cargo build)"))
        }
        "node_modules" if parent.join("package.json").exists() => {
            Some(("package", "npm packages (reinstall with npm ci)"))
        }
        ".next" if parent.join("package.json").exists() => Some((
            "build",
            "Next.js build output (rebuildable with npm run build)",
        )),
        _ => None,
    }
}

/// Build and package folders under `root` (depth-limited; never descends into
/// one it found, into .git, or through links).
pub fn find_build_dirs(
    root: &Path,
    max_depth: usize,
) -> Vec<(PathBuf, &'static str, &'static str)> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if let Some((kind, purpose)) = build_kind(&p) {
                found.push((p, kind, purpose));
            } else if depth < max_depth && e.file_name() != ".git" {
                stack.push((p, depth + 1));
            }
        }
    }
    found.sort();
    found
}

pub fn human(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MB", bytes / (1024 * 1024))
    }
}

fn git(dir: &Path, args: &[&str]) -> Option<(bool, String)> {
    let out = crate::console::command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    ))
}

/// Hints for "is it still in use?": recent writes, uncommitted work, whether
/// the branch is already in main. Hints only; the assistant and the owner decide.
pub fn in_use_hints(path: &Path, worktree: Option<&str>, newest: Option<SystemTime>) -> String {
    let mut hints = Vec::new();
    if let Some(age) = newest.and_then(|n| n.elapsed().ok()) {
        let hours = age.as_secs() / 3600;
        hints.push(if hours < 3 {
            "written in the last 3 hours (likely in use)".to_owned()
        } else if hours < 48 {
            format!("last written {hours} h ago")
        } else {
            format!("last written {} days ago", hours / 24)
        });
    }
    if let Some(w) = worktree.map(Path::new) {
        if !w.exists() {
            hints.push("its worktree is gone".into());
        } else {
            if let Some((_, s)) = git(w, &["status", "--porcelain", "--untracked-files=no"])
                && !s.is_empty()
            {
                hints.push("its worktree has uncommitted changes".into());
            }
            if let Some((merged, _)) = git(w, &["merge-base", "--is-ancestor", "HEAD", "main"]) {
                hints.push(
                    if merged {
                        "its branch is already in main"
                    } else {
                        "its branch is not in main yet"
                    }
                    .into(),
                );
            }
        }
    }
    if !path.exists() {
        hints.push("already gone".into());
    }
    hints.join("; ")
}

/// The brief section shown when the disk is low: the biggest open registered
/// items on this machine, what deleting them would free, and the question.
pub fn low_disk_section(
    free: u64,
    total: u64,
    open: &[serde_json::Value],
    scan: &[Found],
    top: usize,
) -> String {
    let mut items: Vec<&serde_json::Value> = open
        .iter()
        .filter(|a| a["size_bytes"].as_u64().is_some_and(|b| b > 0))
        .collect();
    items.sort_by_key(|a| std::cmp::Reverse(a["size_bytes"].as_u64().unwrap_or(0)));
    let mut out = format!(
        "Free space is low: {} free of {}. Registered items on this computer, biggest first. For each: if it is still used, extend it (resolve_file extend, keep_days) or keep it; if not, ask the owner before deleting anything that is not yours, delete it, then resolve_file removed. Nothing is deleted automatically.\n",
        human(free),
        human(total)
    );
    let mut sum = 0u64;
    for a in items.iter().take(top) {
        let size = a["size_bytes"].as_u64().unwrap_or(0);
        sum += size;
        let path = a["path"].as_str().unwrap_or("");
        let worktree = a["worktree"].as_str();
        let (_, newest, _) = size_of(Path::new(path), 1);
        out.push_str(&format!(
            "- {} {} [{}] {} (review {}; {}; id {})\n",
            human(size),
            path,
            a["kind"].as_str().unwrap_or("file"),
            a["purpose"].as_str().unwrap_or(""),
            a["keep_until"].as_str().unwrap_or("none"),
            in_use_hints(Path::new(path), worktree, newest),
            a["id"].as_str().unwrap_or("")
        ));
    }
    if items.is_empty() {
        out.push_str("- nothing with a known size is registered on this computer; large folders may be unregistered.\n");
    } else {
        out.push_str(&format!(
            "Removing all listed would free about {}.\n",
            human(sum)
        ));
    }
    let listed: Vec<&str> = items
        .iter()
        .take(top)
        .filter_map(|a| a["path"].as_str())
        .collect();
    let others: Vec<Found> = scan
        .iter()
        .filter(|f| !listed.iter().any(|l| crate::capture::within(&f.path, l)))
        .cloned()
        .collect();
    let others = biggest(&others, 5);
    if !others.is_empty() {
        out.push_str("Other large folders on this disk (not registered in this space; from the local scan):\n");
        for f in others {
            out.push_str(&format!(
                "- {} {} [{}] {}\n",
                human(f.size),
                f.path,
                f.kind,
                f.purpose
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_disk_threshold() {
        assert!(is_low(5 * GIB, 1000 * GIB));
        assert!(is_low(50 * GIB, 1000 * GIB), "under 10%");
        assert!(!is_low(150 * GIB, 1000 * GIB));
    }

    #[test]
    fn finds_build_folders_and_measures_them() {
        let root = std::env::temp_dir().join(format!("aidrive-disk-{}", std::process::id()));
        let crate_dir = root.join("proj");
        fs::create_dir_all(crate_dir.join("target/debug")).unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "[package]").unwrap();
        fs::write(crate_dir.join("target/debug/blob"), vec![0u8; 4096]).unwrap();
        fs::create_dir_all(root.join("web/node_modules/x")).unwrap();
        fs::write(root.join("web/package.json"), "{}").unwrap();
        fs::create_dir_all(root.join("other/target")).unwrap(); // not a Rust target: no Cargo.toml
        let found = find_build_dirs(&root, 4);
        let names: Vec<String> = found
            .iter()
            .map(|(p, k, _)| format!("{}:{k}", p.strip_prefix(&root).unwrap().display()))
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names.iter().any(|n| n.ends_with("target:build"))
                && names.iter().any(|n| n.ends_with("node_modules:package")),
            "{names:?}"
        );
        let (size, newest, capped) = size_of(&crate_dir.join("target"), 1000);
        assert_eq!((size, capped), (4096, false));
        assert!(newest.is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn low_disk_section_lists_biggest_first_with_total() {
        let open = vec![
            serde_json::json!({"id": "a", "path": "/nowhere/a", "kind": "build", "purpose": "Rust build output", "size_bytes": 2 * GIB, "keep_until": "2026-12-01T00:00:00Z"}),
            serde_json::json!({"id": "b", "path": "/nowhere/b", "kind": "package", "purpose": "npm packages", "size_bytes": 5 * GIB}),
        ];
        let scan = vec![
            found("/nowhere/b/inner", 4 * GIB),
            found("/elsewhere/target", 3 * GIB),
            found("/scratch/s1", GIB),
        ];
        let text = low_disk_section(3 * GIB, 900 * GIB, &open, &scan, 10);
        let (ib, ia) = (
            text.find("5.0 GB /nowhere/b").unwrap(),
            text.find("2.0 GB /nowhere/a").unwrap(),
        );
        assert!(ib < ia, "{text}");
        assert!(
            text.contains("about 7.0 GB")
                && text.contains("Nothing is deleted automatically")
                && text.contains("already gone"),
            "{text}"
        );
        let other = text
            .split_once("Other large folders on this disk (not registered in this space; from the local scan):\n")
            .map(|(_, rest)| rest)
            .expect("other folders listed");
        assert!(
            !other.contains("/nowhere/b/inner")
                && other.find("3.0 GB /elsewhere/target").unwrap()
                    < other.find("1.0 GB /scratch/s1").unwrap(),
            "{other}"
        );
        assert!(!low_disk_section(3 * GIB, 900 * GIB, &open, &[], 10).contains("Other large"));
    }

    fn found(path: &str, size: u64) -> Found {
        Found {
            path: path.into(),
            kind: "build".into(),
            purpose: "test".into(),
            size,
        }
    }

    #[test]
    fn critical_is_a_stricter_tier_of_low() {
        assert!(is_critical(9 * GIB, 100 * GIB));
        assert!(is_critical(15 * GIB, 1000 * GIB), "under 2%");
        assert!(!is_critical(15 * GIB, 100 * GIB) && is_low(15 * GIB, 100 * GIB));
    }

    #[test]
    fn low_warns_every_six_hours_critical_every_prompt() {
        let t = 1_000_000;
        assert!(should_warn(false, None, t), "first prompt of a session");
        assert!(!should_warn(false, Some(t), t + 60));
        assert!(!should_warn(false, Some(t), t + 6 * 3600 - 1));
        assert!(should_warn(false, Some(t), t + 6 * 3600));
        assert!(should_warn(true, Some(t), t + 1), "critical: every prompt");
        assert!(should_warn(true, None, t));
    }

    #[test]
    fn biggest_drops_nested_and_sorts_by_size() {
        let items = vec![
            found("C:/a/target", GIB),
            found("C:/a/target/debug", 2 * GIB),
            found("C:/b/node_modules", 3 * GIB),
            found("C:/c/.next", 0),
            found("C:/d/target", 512 * 1024 * 1024),
        ];
        let paths: Vec<String> = biggest(&items, 10).into_iter().map(|f| f.path).collect();
        assert_eq!(
            paths,
            ["C:/b/node_modules", "C:/a/target/debug", "C:/d/target"],
            "the parent of a bigger kept item is dropped, zero sizes skipped"
        );
        assert_eq!(biggest(&items, 1).len(), 1);
    }

    #[test]
    fn warning_text_tiers_and_missing_scan() {
        let scan = Some((7200, vec![found("C:/x/target", 4 * GIB)]));
        let (ctx, short) = warning_text(15 * GIB, 500 * GIB, false, scan.clone());
        assert!(
            ctx.contains("disk space is low, 15.0 GB free of 500.0 GB"),
            "{ctx}"
        );
        assert!(
            ctx.contains("measured 2 h ago") && ctx.contains("- 4.0 GB C:/x/target [build]"),
            "{ctx}"
        );
        assert!(!ctx.contains("Do not start large writes"), "{ctx}");
        assert!(
            short.contains("Biggest: 4.0 GB C:/x/target.")
                && short.contains("Nothing is deleted automatically"),
            "{short}"
        );
        let (ctx, short) = warning_text(GIB, 500 * GIB, true, scan);
        assert!(
            ctx.contains("almost full") && ctx.contains("Do not start large writes"),
            "{ctx}"
        );
        assert!(short.contains("almost full, 1.0 GB free"), "{short}");
        let (ctx, short) = warning_text(GIB, 500 * GIB, true, None);
        assert!(
            ctx.contains("has not measured folders on this disk yet"),
            "{ctx}"
        );
        assert!(!short.contains("Biggest"), "{short}");
        let (ctx, short) = warning_text(GIB, 500 * GIB, true, Some((7200, vec![])));
        assert!(
            ctx.contains(
                "The last scan found no large build folders on this disk (measured 2 h ago)"
            ) && !ctx.contains("has not measured"),
            "a scan with nothing left on this disk: {ctx}"
        );
        assert!(!short.contains("Biggest"), "{short}");
    }

    #[test]
    fn keep_volume_drops_other_volumes_and_keeps_unknown() {
        let items = vec![
            found("C:/a/target", GIB),
            found("D:/b/node_modules", GIB),
            found("Z:/gone/target", GIB),
        ];
        let volume = |p: &str| match &p[..1] {
            "C" => Some("c:\\".to_owned()),
            "D" => Some("d:\\".to_owned()),
            _ => None,
        };
        let kept: Vec<String> = keep_volume(items, "c:\\", volume)
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(kept, ["C:/a/target", "Z:/gone/target"]);
    }

    #[test]
    fn volume_of_this_disk_is_stable() {
        let temp = std::env::temp_dir();
        let v = volume_of(&temp).expect("volume of temp");
        assert_eq!(volume_of(&temp.join("..")), Some(v.clone()));
        assert_eq!(
            on_volume(vec![found(&temp.display().to_string(), 1)], &temp).len(),
            1
        );
    }

    #[test]
    fn scan_walks_a_deep_nested_root_too() {
        let root = std::env::temp_dir().join(format!("aidrive-deep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let proj = root.join("l1/l2/l3/l4/l5/l6/l7/proj");
        fs::create_dir_all(proj.join("target")).unwrap();
        fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
        fs::write(proj.join("target/blob"), vec![0u8; 10]).unwrap();
        assert!(
            scan(std::slice::from_ref(&root), &[]).is_empty(),
            "too deep for the outer root alone"
        );
        let items = scan(&[root.clone(), proj.clone(), proj.clone()], &[]);
        assert_eq!(
            items.len(),
            1,
            "found once below a deep nested root: {items:?}"
        );
        assert_eq!(items[0].size, 10);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scratch_dirs_finds_session_scratchpads() {
        let temp = std::env::temp_dir().join(format!("aidrive-scratch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        for d in [
            "claude/proj1/s1/scratchpad",
            "claude/proj1/s2",
            "claude/proj2/s3/scratchpad",
        ] {
            fs::create_dir_all(temp.join(d)).unwrap();
        }
        fs::write(temp.join("claude/proj2/s4"), "file, not a session").unwrap();
        assert_eq!(
            scratch_dirs(&temp),
            vec![
                temp.join("claude/proj1/s1/scratchpad"),
                temp.join("claude/proj2/s3/scratchpad")
            ]
        );
        assert!(scratch_dirs(&temp.join("missing")).is_empty());
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn scan_finds_build_dirs_once_and_big_scratch_only() {
        let root = std::env::temp_dir().join(format!("aidrive-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ws/proj/target")).unwrap();
        fs::write(root.join("ws/proj/Cargo.toml"), "[package]").unwrap();
        fs::write(root.join("ws/proj/target/blob"), vec![0u8; 100]).unwrap();
        fs::create_dir_all(root.join("small-scratch")).unwrap();
        let items = scan(
            &[root.join("ws"), root.join("ws/proj")],
            &[root.join("small-scratch")],
        );
        assert_eq!(
            items.len(),
            1,
            "nested root walked once, small scratch skipped: {items:?}"
        );
        assert_eq!((items[0].kind.as_str(), items[0].size), ("build", 100));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn free_space_reads_this_disk() {
        let (free, total) = free_space(&std::env::temp_dir()).expect("free space");
        assert!(total > 0 && free <= total);
    }
}

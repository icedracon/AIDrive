// Backfill: past Claude Code and Codex sessions on this computer, sent to the
// spaces their folders are bound to (a worktree counts as its repository), or
// to Unsorted when that is switched on. Newest first, in batches that resume
// where they stopped: the live capture's cursors record what each session
// already sent, so the two never send an event twice. Kept: what was said
// and tool notes cut short; tool output stays on this computer. A budget on
// the estimated database growth and a free-disk floor stop it early.
use crate::capture::{self, Route, Transcript};
use crate::connect::{load_bindings, load_consent, load_profile};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, Read},
    path::{Path, PathBuf},
    time::Duration,
};

/// Tool notes in a backfill: enough to say which tool ran on what.
const TOOL_NOTE: usize = 200;
/// A decompressed history file larger than this is skipped, not read.
const MAX_FILE: u64 = 1 << 30;
/// PostgreSQL keeps each event's text, a full-text index over it and row
/// overhead: about three times the text, plus a fixed cost per row.
const DB_FACTOR: u64 = 3;
const ROW_BYTES: u64 = 160;

#[derive(Debug)]
pub struct Options {
    pub clients: Vec<&'static str>,
    pub dry_run: bool,
    pub since: Option<String>,
    pub budget_mb: u64,
    pub batch: usize,
    pub min_free_gb: u64,
    pub project: Option<String>,
}

pub const USAGE: &str = "usage: aidrive-mcp-server backfill [--client claude|codex|all] [--dry-run] [--since YYYY-MM-DD] [--budget-mb N] [--batch N] [--min-free-gb N] [--project DIR]";

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        clients: vec!["claude", "codex"],
        dry_run: false,
        since: None,
        budget_mb: 1024,
        batch: 25,
        min_free_gb: 10,
        project: None,
    };
    let mut it = args.iter();
    let number = |v: Option<&String>| v.and_then(|v| v.parse::<u64>().ok()).ok_or(USAGE);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--client" => {
                o.clients = match it.next().map(String::as_str) {
                    Some("claude") => vec!["claude"],
                    Some("codex") => vec!["codex"],
                    Some("all") => vec!["claude", "codex"],
                    _ => return Err(USAGE.into()),
                }
            }
            "--dry-run" => o.dry_run = true,
            "--since" => o.since = Some(it.next().ok_or(USAGE)?.clone()),
            "--budget-mb" => o.budget_mb = number(it.next())?,
            "--batch" => o.batch = number(it.next())?.max(1) as usize,
            "--min-free-gb" => o.min_free_gb = number(it.next())?,
            "--project" => o.project = Some(it.next().ok_or(USAGE)?.clone()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(o)
}

fn dir_or_home(var: &str, home_dir: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| capture::home().join(home_dir))
}

/// Where each client keeps its history: Claude Code one file per session (and
/// per sub-agent), Codex one rollout per session, older ones zstd-compressed.
pub fn roots(client: &str) -> Vec<PathBuf> {
    match client {
        "claude" => vec![dir_or_home("CLAUDE_CONFIG_DIR", ".claude").join("projects")],
        _ => {
            let home = dir_or_home("CODEX_HOME", ".codex");
            vec![home.join("sessions"), home.join("archived_sessions")]
        }
    }
}

fn is_history(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name.ends_with(".jsonl") || name.ends_with(".jsonl.zst") || name.ends_with(".zst")
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => walk(&path, out, depth + 1),
            Ok(t) if t.is_file() && is_history(&path) => out.push(path),
            _ => {}
        }
    }
}

pub fn files(client: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots(client) {
        walk(&root, &mut out, 0);
    }
    out.sort();
    out
}

/// A history file as text; `.zst` files are decompressed (every frame).
pub fn read_history(path: &Path) -> Result<String, String> {
    let zst = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zst"));
    if !zst {
        return fs::read_to_string(path).map_err(|e| e.to_string());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut input = std::io::BufReader::new(file);
    let mut out = Vec::new();
    loop {
        if input.fill_buf().map_err(|e| e.to_string())?.is_empty() {
            break;
        }
        let decoder = ruzstd::decoding::StreamingDecoder::new(&mut input)
            .map_err(|e| format!("not a zstd file: {e}"))?;
        let mut frame = decoder.take(MAX_FILE + 1 - out.len() as u64);
        frame.read_to_end(&mut out).map_err(|e| e.to_string())?;
        if out.len() as u64 > MAX_FILE {
            return Err("larger than 1 GiB decompressed".into());
        }
    }
    String::from_utf8(out).map_err(|_| "not UTF-8 text".into())
}

/// Tool notes cut to TOOL_NOTE characters; what was said is kept whole.
pub fn compact(t: &mut Transcript) {
    for e in t.events.iter_mut().filter(|e| e.role == "tool") {
        e.text = capture::short(&e.text, TOOL_NOTE);
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub sessions: u64,
    pub messages: u64,
    pub tool_notes: u64,
    pub text_bytes: u64,
}

impl Size {
    pub fn of(t: &Transcript) -> Size {
        let mut s = Size {
            sessions: 1,
            ..Size::default()
        };
        for e in &t.events {
            if e.role == "tool" {
                s.tool_notes += 1;
            } else {
                s.messages += 1;
            }
            s.text_bytes += e.text.len() as u64;
        }
        s
    }
    fn add(&mut self, o: Size) {
        self.sessions += o.sessions;
        self.messages += o.messages;
        self.tool_notes += o.tool_notes;
        self.text_bytes += o.text_bytes;
    }
    /// Estimated growth of the database.
    pub fn db_bytes(&self) -> u64 {
        self.text_bytes * DB_FACTOR + (self.messages + self.tool_notes) * ROW_BYTES
    }
}

pub struct Planned {
    pub client: &'static str,
    pub profile: String,
    pub label: String,
    pub transcript: Transcript,
    pub done: usize,
}

/// What each kind of history file held and where its sessions go.
#[derive(Default, Debug, Clone, Copy)]
pub struct Source {
    pub files: u64,
    pub unreadable: u64,
    pub empty: u64,
    pub sessions: u64,
    pub subagents: u64,
    pub to_spaces: u64,
    pub already: u64,
    pub not_bound: u64,
    pub consent_off: u64,
}

fn source_of(client: &str, file: &Path) -> &'static str {
    let zst = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zst"));
    match (client, zst) {
        ("claude", _) => "Claude Code",
        (_, true) => "Codex (.zst)",
        _ => "Codex (.jsonl)",
    }
}

#[derive(Default)]
pub struct Plan {
    pub by_source: BTreeMap<&'static str, Source>,
    pub unreadable_why: Vec<String>,
    pub sessions: Vec<Planned>,
    pub by_space: BTreeMap<String, (Size, String, String)>,
    pub not_bound: Size,
    pub not_bound_folders: usize,
    pub consent_off: Size,
    pub already: u64,
    pub empty: u64,
    pub unreadable: u64,
    pub files: u64,
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Every session, deduplicated and routed, newest first. Reads only.
pub fn plan(o: &Options) -> Plan {
    let bindings = load_bindings();
    let consent = load_consent();
    let cursors = capture::load_cursors();
    let mut plan = Plan::default();
    let mut unbound = std::collections::BTreeSet::new();
    for &client in &o.clients {
        // One transcript per session id: the fullest copy wins.
        let mut sessions: BTreeMap<String, (Transcript, &'static str)> = BTreeMap::new();
        for file in files(client) {
            plan.files += 1;
            let source = source_of(client, &file);
            plan.by_source.entry(source).or_default().files += 1;
            let text = match read_history(&file) {
                Ok(text) => text,
                Err(why) => {
                    plan.unreadable += 1;
                    plan.by_source.entry(source).or_default().unreadable += 1;
                    if plan.unreadable_why.len() < 5 {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        plan.unreadable_why.push(format!("{name}: {why}"));
                    }
                    continue;
                }
            };
            let parsed = match client {
                "claude" => capture::parse_claude(&text),
                _ => capture::parse_codex(&text),
            };
            let Some((t, _)) = parsed else {
                plan.empty += 1;
                plan.by_source.entry(source).or_default().empty += 1;
                continue;
            };
            let keep = sessions
                .get(&t.external_id)
                .is_none_or(|(old, _)| t.events.len() > old.events.len());
            if keep {
                sessions.insert(t.external_id.clone(), (t, source));
            }
        }
        for (_, (mut t, source)) in sessions {
            let stats = plan.by_source.entry(source).or_default();
            if t.events.is_empty() {
                plan.empty += 1;
                stats.empty += 1;
                continue;
            }
            stats.sessions += 1;
            if t.external_id.contains("/agent-") {
                stats.subagents += 1;
            }
            if let Some(since) = &o.since
                && t.ended.as_deref().unwrap_or("") < since.as_str()
            {
                continue;
            }
            let cwd = capture::main_cwd(client, &t, &bindings).unwrap_or_else(|| t.cwd.clone());
            if let Some(project) = &o.project
                && !capture::within(&cwd, project)
            {
                continue;
            }
            compact(&mut t);
            let size = Size::of(&t);
            match capture::route(client, &cwd, &bindings, &consent, t.started.as_deref()) {
                Route::Space { profile, label } => {
                    let key = capture::cursor_key(&profile, &t);
                    let done = cursors.get(&key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if done >= t.events.len() {
                        plan.already += 1;
                        stats.already += 1;
                        continue;
                    }
                    stats.to_spaces += 1;
                    let space = load_profile(&profile)
                        .map(|p| p.workspace_name)
                        .unwrap_or_else(|_| format!("profile {profile} (missing)"));
                    let ended = t.ended.clone().unwrap_or_default();
                    let started = t.started.clone().unwrap_or_default();
                    let entry = plan.by_space.entry(space).or_insert((
                        Size::default(),
                        started.clone(),
                        ended.clone(),
                    ));
                    entry.0.add(size);
                    if !started.is_empty() && (entry.1.is_empty() || started < entry.1) {
                        entry.1 = started;
                    }
                    if ended > entry.2 {
                        entry.2 = ended;
                    }
                    plan.sessions.push(Planned {
                        client,
                        profile,
                        label,
                        transcript: t,
                        done,
                    });
                }
                Route::NotBound => {
                    stats.not_bound += 1;
                    plan.not_bound.add(size);
                    unbound.insert(capture::normalize(&cwd));
                }
                Route::ConsentOff(_) => {
                    stats.consent_off += 1;
                    plan.consent_off.add(size);
                }
            }
        }
    }
    plan.not_bound_folders = unbound.len();
    // Newest first, so a partial import already holds the recent work.
    plan.sessions
        .sort_by(|a, b| b.transcript.ended.cmp(&a.transcript.ended));
    plan
}

fn day(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

pub fn report(plan: &Plan, o: &Options) -> String {
    let mut out = String::new();
    let mut total = Size::default();
    out.push_str(&format!(
        "Read {} history file(s) ({} unreadable, {} without a session).\n\nTo import, by space:\n",
        plan.files, plan.unreadable, plan.empty
    ));
    for (space, (size, first, last)) in &plan.by_space {
        total.add(*size);
        out.push_str(&format!(
            "  {space}: {} session(s), {} message(s), {} tool note(s), {} of text, ~{} in the database, {} to {}\n",
            size.sessions,
            size.messages,
            size.tool_notes,
            mb(size.text_bytes),
            mb(size.db_bytes()),
            day(first),
            day(last)
        ));
    }
    if plan.by_space.is_empty() {
        out.push_str("  nothing\n");
    }
    out.push_str(&format!(
        "Total: {} session(s), {} of text, ~{} estimated database growth (budget {} MB).\n",
        total.sessions,
        mb(total.text_bytes),
        mb(total.db_bytes()),
        o.budget_mb
    ));
    out.push_str(&format!(
        "\nNot imported:\n  {} session(s) already captured\n  {} session(s) from {} folder(s) not bound to a space (~{}); `capture-unsorted on` would keep them in Unsorted\n  {} session(s) in folders where capture is switched off (~{})\n",
        plan.already,
        plan.not_bound.sessions,
        plan.not_bound_folders,
        mb(plan.not_bound.db_bytes()),
        plan.consent_off.sessions,
        mb(plan.consent_off.db_bytes()),
    ));
    out.push_str("\nBy source (one copy per session id):\n");
    for (name, s) in &plan.by_source {
        out.push_str(&format!(
            "  {name}: {} file(s) -> {} session(s) ({} sub-agent): {} to bound spaces, {} already captured, {} folder not bound, {} capture off; {} unreadable, {} without a session\n",
            s.files,
            s.sessions,
            s.subagents,
            s.to_spaces,
            s.already,
            s.not_bound,
            s.consent_off,
            s.unreadable,
            s.empty
        ));
    }
    for why in &plan.unreadable_why {
        out.push_str(&format!("  unreadable: {why}\n"));
    }
    if let Some((free, _)) = crate::disk::free_space(&capture::home()) {
        out.push_str(&format!(
            "\nFree disk: {:.1} GB (the import stops below {} GB).\n",
            free as f64 / 1e9,
            o.min_free_gb
        ));
    }
    out
}

pub async fn run(o: Options) -> Result<(), String> {
    let plan = plan(&o);
    print!("{}", report(&plan, &o));
    if o.dry_run {
        println!("Dry run: nothing was sent.");
        return Ok(());
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let budget = o.budget_mb * 1024 * 1024;
    let (mut spent, mut sent_sessions, mut sent_events, mut failed) = (0u64, 0u64, 0usize, 0u64);
    'batches: for (n, batch) in plan.sessions.chunks(o.batch).enumerate() {
        if let Some((free, _)) = crate::disk::free_space(&capture::home())
            && free < o.min_free_gb * 1_000_000_000
        {
            println!(
                "Stopped: free disk is below {} GB. Run again later to continue.",
                o.min_free_gb
            );
            break;
        }
        for s in batch {
            let cost = Size::of(&s.transcript).db_bytes();
            if spent + cost > budget {
                println!(
                    "Stopped at the budget ({} MB). Run again with a larger --budget-mb to continue.",
                    o.budget_mb
                );
                break 'batches;
            }
            let profile = load_profile(&s.profile)?;
            match capture::upload_from(
                &http,
                &profile,
                s.client,
                "import",
                &s.label,
                &s.transcript,
                s.done,
            )
            .await
            {
                Ok(_) => {
                    // Saved per session, so a stop resumes after the last one sent.
                    let mut cursors = capture::load_cursors();
                    cursors.insert(
                        capture::cursor_key(&s.profile, &s.transcript),
                        serde_json::Value::from(s.transcript.events.len()),
                    );
                    capture::save_cursors(&cursors);
                    spent += cost;
                    sent_sessions += 1;
                    sent_events += s.transcript.events.len() - s.done;
                }
                Err(e) if e.code == "transport" => return Err(e.reason),
                Err(e) => {
                    failed += 1;
                    eprintln!(
                        "skipped {} session {}: {}",
                        s.client, s.transcript.external_id, e.reason
                    );
                }
            }
        }
        println!(
            "Batch {}: {sent_sessions} session(s), {sent_events} event(s) sent so far, ~{} added.",
            n + 1,
            mb(spent)
        );
    }
    println!(
        "Backfill done: {sent_sessions} session(s) and {sent_events} event(s) sent, {failed} skipped after an error."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Event;

    fn transcript(events: Vec<(&'static str, &str)>) -> Transcript {
        Transcript {
            external_id: "s1".into(),
            cwd: "c:/work/app".into(),
            started: Some("2026-12-01T10:00:00Z".into()),
            ended: Some("2026-12-01T11:00:00Z".into()),
            events: events
                .into_iter()
                .enumerate()
                .map(|(i, (role, text))| Event {
                    key: format!("k{i}"),
                    role,
                    at: None,
                    text: text.into(),
                })
                .collect(),
            cwds: vec![("c:/work/app".into(), 1)],
        }
    }

    #[test]
    fn tool_notes_are_cut_and_dialogue_kept() {
        let long = "x".repeat(5000);
        let mut t = transcript(vec![("user", &long), ("tool", &long), ("assistant", "ok")]);
        compact(&mut t);
        assert_eq!(t.events[0].text.len(), 5000);
        assert_eq!(t.events[1].text.chars().count(), TOOL_NOTE);
        let size = Size::of(&t);
        assert_eq!((size.messages, size.tool_notes), (2, 1));
        assert!(size.db_bytes() >= size.text_bytes * DB_FACTOR);
    }

    #[test]
    fn options_have_safe_defaults() {
        let o = parse(&[]).unwrap();
        assert_eq!((o.budget_mb, o.batch, o.min_free_gb), (1024, 25, 10));
        assert!(!o.dry_run);
        let o = parse(&["--client".into(), "codex".into(), "--dry-run".into()]).unwrap();
        assert_eq!(o.clients, vec!["codex"]);
        assert!(o.dry_run);
        assert!(parse(&["--budget-mb".into(), "lots".into()]).is_err());
    }

    #[test]
    fn zstd_histories_are_read_like_plain_ones() {
        // A real zstd frame (raw block) holding two JSON lines.
        let text = "{\"a\":1}\n{\"b\":2}\n";
        let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, text.len() as u8];
        let header = ((text.len() as u32) << 3) | 1; // last block, raw
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.extend_from_slice(text.as_bytes());
        let dir = std::env::temp_dir().join(format!("aidrive-backfill-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rollout.jsonl.zst");
        fs::write(&file, [frame.clone(), frame].concat()).unwrap();
        let read = read_history(&file);
        fs::write(dir.join("bad.zst"), b"not zstd").unwrap();
        let bad = read_history(&dir.join("bad.zst"));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(read.unwrap(), format!("{text}{text}"), "both frames");
        assert!(bad.is_err());
    }

    #[test]
    fn history_files_include_compressed_rollouts() {
        assert!(is_history(Path::new("rollout-1.jsonl")));
        assert!(is_history(Path::new("rollout-1.jsonl.zst")));
        assert!(!is_history(Path::new("notes.md")));
    }
}

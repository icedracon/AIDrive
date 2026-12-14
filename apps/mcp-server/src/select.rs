// `import --session "<title or id>"`: brings chosen past sessions into
// AIDrive, nothing else. A session matches by its title (Claude Code's
// session title, Codex's thread name, else its first prompt) or by its id
// (Claude Code session id, Codex thread id). The matches are listed with date,
// folder and destination first; they are sent only after a yes. Sent like
// live capture (same tool notes, same cursors), so the hooks never send them
// again.
use crate::backfill::{files, read_history};
use crate::capture::{self, Route, Transcript};
use crate::connect::{load_bindings, load_consent, load_profile};
use std::{collections::BTreeMap, fs, io::BufRead, time::Duration};

pub const USAGE: &str = "usage: aidrive-mcp-server import --session \"<title or id>\" [--session ...] [--client claude|codex|all] [--yes]";

#[derive(Debug)]
pub struct Options {
    pub queries: Vec<String>,
    pub clients: Vec<&'static str>,
    pub yes: bool,
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        queries: Vec::new(),
        clients: vec!["claude", "codex"],
        yes: false,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--session" => {
                let q = it.next().ok_or(USAGE)?.trim().to_owned();
                if q.chars().count() < 3 {
                    return Err(
                        "each --session needs at least 3 characters of a title or id".into(),
                    );
                }
                o.queries.push(q);
            }
            "--client" => {
                o.clients = match it.next().map(String::as_str) {
                    Some("claude") => vec!["claude"],
                    Some("codex") => vec!["codex"],
                    Some("all") => vec!["claude", "codex"],
                    _ => return Err(USAGE.into()),
                }
            }
            "--yes" => o.yes = true,
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if o.queries.is_empty() {
        return Err(USAGE.into());
    }
    Ok(o)
}

/// Claude Code's title for a session: the last `custom-title` line.
pub fn claude_title(content: &str) -> Option<String> {
    content
        .lines()
        .rev()
        .filter(|l| l.contains("\"custom-title\""))
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["type"] == "custom-title")
        .filter_map(|v| v["customTitle"].as_str().map(str::to_owned))
        .find(|t| !t.trim().is_empty())
}

/// Codex thread names by thread id, from session_index.jsonl (latest wins).
pub fn codex_titles(index: &str) -> BTreeMap<String, String> {
    index
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| {
            Some((
                v["id"].as_str()?.to_owned(),
                v["thread_name"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn first_prompt(t: &Transcript) -> String {
    t.events
        .iter()
        .find(|e| e.role == "user")
        .map(|e| e.text.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// A query matches a session id from its start (at least 8 characters), or
/// any part of its title, ignoring case.
pub fn matches(query: &str, id: &str, title: &str) -> bool {
    let q = query.to_lowercase();
    let id = id.to_lowercase();
    id == q || (q.len() >= 8 && id.starts_with(&q)) || title.to_lowercase().contains(&q)
}

pub struct Found {
    pub client: &'static str,
    pub title: String,
    pub transcript: Transcript,
}

/// Every session that matches one of the queries, one copy per session id.
pub fn find(o: &Options) -> Vec<Found> {
    let mut by_id: BTreeMap<(String, String), Found> = BTreeMap::new();
    for &client in &o.clients {
        let codex_names = if client == "codex" {
            crate::backfill::roots("codex")
                .first()
                .and_then(|sessions| sessions.parent())
                .and_then(|home| fs::read_to_string(home.join("session_index.jsonl")).ok())
                .map(|text| codex_titles(&text))
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        for file in files(client) {
            let Ok(text) = read_history(&file) else {
                continue;
            };
            let parsed = match client {
                "claude" => capture::parse_claude(&text),
                _ => capture::parse_codex(&text),
            };
            let Some((t, _)) = parsed else { continue };
            if t.events.is_empty() {
                continue;
            }
            let base_id = t
                .external_id
                .split('/')
                .next()
                .unwrap_or_default()
                .to_owned();
            let title = match client {
                "claude" => claude_title(&text),
                _ => codex_names.get(&base_id).cloned(),
            }
            .unwrap_or_else(|| capture::short(&first_prompt(&t), 80));
            if !o.queries.iter().any(|q| matches(q, &t.external_id, &title)) {
                continue;
            }
            let key = (client.to_owned(), t.external_id.clone());
            let fuller = by_id
                .get(&key)
                .is_none_or(|old| t.events.len() > old.transcript.events.len());
            if fuller {
                by_id.insert(
                    key,
                    Found {
                        client,
                        title,
                        transcript: t,
                    },
                );
            }
        }
    }
    let mut found: Vec<Found> = by_id.into_values().collect();
    found.sort_by(|a, b| b.transcript.ended.cmp(&a.transcript.ended));
    found
}

pub async fn run(o: Options) -> Result<(), String> {
    let found = find(&o);
    if found.is_empty() {
        println!(
            "No session matches {}. Nothing was imported.",
            o.queries.join(", ")
        );
        return Ok(());
    }
    let bindings = load_bindings();
    let consent = load_consent();
    let mut ready = Vec::new();
    println!("Matching sessions ({}):", found.len());
    for (n, f) in found.iter().enumerate() {
        let t = &f.transcript;
        let cwd = capture::main_cwd(f.client, t, &bindings).unwrap_or_else(|| t.cwd.clone());
        let day = t.ended.as_deref().and_then(|d| d.get(..10)).unwrap_or("?");
        let target = match capture::route(f.client, &cwd, &bindings, &consent, t.started.as_deref())
        {
            Route::Space { profile, label } => {
                let space = load_profile(&profile)
                    .map(|p| p.workspace_name)
                    .unwrap_or_else(|_| format!("profile {profile} (missing)"));
                ready.push((f, profile, label));
                format!("-> {space}")
            }
            Route::NotBound => "not imported: its folder is not bound to a space".into(),
            Route::ConsentOff(_) => "not imported: capture is switched off for its folder".into(),
        };
        println!(
            "  {}. {day} {} \"{}\" ({} events) in {cwd} {target}",
            n + 1,
            if f.client == "claude" {
                "Claude Code"
            } else {
                "Codex"
            },
            f.title,
            t.events.len()
        );
    }
    if ready.is_empty() {
        println!("Nothing to import. Bind the folder (aidrive-mcp-server connect) first.");
        return Ok(());
    }
    if !o.yes {
        print!("Import {} session(s)? [y/N] ", ready.len());
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().lock().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            println!("Nothing was imported.");
            return Ok(());
        }
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let mut cursors = capture::load_cursors();
    let mut sent = 0;
    for (f, profile, label) in ready {
        let t = &f.transcript;
        let key = capture::cursor_key(&profile, t);
        let done = cursors.get(&key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if done >= t.events.len() {
            println!("  \"{}\": already in AIDrive", f.title);
            continue;
        }
        let p = load_profile(&profile)?;
        let stored = capture::upload_from(&http, &p, f.client, "import", &label, t, done).await?;
        cursors.insert(key, serde_json::Value::from(t.events.len()));
        capture::save_cursors(&cursors);
        sent += 1;
        println!(
            "  \"{}\": imported into {} ({stored} new events)",
            f.title, p.workspace_name
        );
    }
    println!("Imported {sent} session(s).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_from_claude_code_and_codex() {
        let claude = concat!(
            "{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n",
            "{\"type\":\"custom-title\",\"customTitle\":\"Draft pricing\",\"sessionId\":\"s\"}\n",
            "{\"type\":\"custom-title\",\"customTitle\":\"Pricing page copy\",\"sessionId\":\"s\"}\n"
        );
        assert_eq!(
            claude_title(claude).as_deref(),
            Some("Pricing page copy"),
            "the last title wins"
        );
        assert_eq!(claude_title("{\"type\":\"user\"}\n"), None);
        let index = "{\"id\":\"019e-a\",\"thread_name\":\"Find version\",\"updated_at\":\"x\"}\n{\"id\":\"019e-b\",\"thread_name\":\"Fix login\"}\n";
        let names = codex_titles(index);
        assert_eq!(names.get("019e-b").map(String::as_str), Some("Fix login"));
    }

    #[test]
    fn queries_match_titles_and_ids_not_fragments_of_ids() {
        let id = "c0b5cba4-5250-4b8d-b656-bede45b1c5bf";
        assert!(
            matches("pricing", id, "Pricing page copy"),
            "title, any case"
        );
        assert!(matches("c0b5cba4", id, "x"), "id prefix of 8+");
        assert!(matches(id, id, "x"), "whole id");
        assert!(
            !matches("c0b5", id, "x"),
            "a short id fragment is not enough"
        );
        assert!(!matches("invoice", id, "Pricing page copy"));
    }

    #[test]
    fn options_require_a_session_query() {
        assert!(parse(&[]).is_err());
        assert!(
            parse(&["--session".into(), "ab".into()]).is_err(),
            "too short to be meant"
        );
        let o = parse(&[
            "--session".into(),
            "pricing".into(),
            "--session".into(),
            "c0b5cba4".into(),
        ])
        .unwrap();
        assert_eq!(o.queries.len(), 2);
        assert!(!o.yes, "confirmation is asked unless --yes");
    }
}

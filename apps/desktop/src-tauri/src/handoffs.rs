// Handoffs waiting for the owner, as Windows notifications: "Codex handed off
// brief.md · v2" with Approve and Review. Approve is offered only while every
// source the handoff pinned is still the current version; otherwise the
// notification offers Review only, which opens the desk with the change. The
// API's decide_handoff checks the sources again, so a race cannot slip through.
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Source {
    pub name: String,
    #[serde(default)]
    pub revision: Option<i64>,
    pub stale: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Handoff {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: String,
    #[serde(default)]
    pub agent_name: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub next_step: String,
    pub created_at: String,
    pub stale: bool,
    #[serde(default)]
    pub sources: Vec<Source>,
}

impl Handoff {
    /// Approve straight from a notification only when nothing it pinned has
    /// changed since it was handed off.
    pub fn approvable(&self) -> bool {
        !self.stale && self.sources.iter().all(|s| !s.stale)
    }

    /// "Codex handed off brief.md · v2", or "… brief.md · v2 and 2 more".
    pub fn headline(&self) -> String {
        let who = self
            .agent_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("An assistant");
        match self.sources.split_first() {
            None => format!("{who} handed off work"),
            Some((first, rest)) => {
                let file = match first.revision {
                    Some(r) => format!("{} · v{r}", first.name),
                    None => first.name.clone(),
                };
                match rest.len() {
                    0 => format!("{who} handed off {file}"),
                    n => format!("{who} handed off {file} and {n} more"),
                }
            }
        }
    }
}

/// What a handoff notification's button asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Approve(String),
    Review(String),
}

pub fn parse_action(arguments: &str) -> Option<Action> {
    let (verb, id) = arguments.split_once(':')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return None;
    }
    match verb {
        "handoff-approve" => Some(Action::Approve(id.into())),
        "handoff-review" => Some(Action::Review(id.into())),
        _ => None,
    }
}

/// An Approve for a handoff this app no longer lists is decided nowhere; one
/// whose sources changed meanwhile becomes a Review.
pub fn from_toast(action: Action, handoff: Option<&Handoff>) -> Option<Action> {
    let handoff = handoff?;
    match action {
        Action::Approve(id) if !handoff.approvable() => Some(Action::Review(id)),
        other => Some(other),
    }
}

/// The tray line for everything waiting on the owner, or None.
pub fn waiting(handoffs: usize, requests: usize) -> Option<String> {
    let h = match handoffs {
        0 => None,
        1 => Some("1 handoff".to_owned()),
        n => Some(format!("{n} handoffs")),
    };
    match (h, requests) {
        (None, r) => crate::roles::waiting(r),
        (Some(h), 0) => Some(format!("{h} to approve")),
        (Some(h), 1) => Some(format!("{h} and 1 request waiting")),
        (Some(h), r) => Some(format!("{h} and {r} requests waiting")),
    }
}

/// The notification. Clicking its body opens the review; the buttons
/// activate in the foreground so the running app receives them.
pub fn toast_xml(handoff: &Handoff, icon: Option<&str>) -> String {
    use crate::roles::{clip, escape};
    let logo = icon
        .map(|path| {
            format!(
                r#"<image placement="appLogoOverride" src="{}"/>"#,
                escape(path)
            )
        })
        .unwrap_or_default();
    let approve = if handoff.approvable() {
        format!(
            r#"<action content="Approve" arguments="handoff-approve:{}" activationType="foreground"/>"#,
            escape(&handoff.id)
        )
    } else {
        String::new()
    };
    let detail = if handoff.approvable() {
        clip(&handoff.summary, 200)
    } else {
        "A source changed since this handoff. Review it before it continues.".to_owned()
    };
    format!(
        concat!(
            r#"<toast launch="handoff-review:{id}" activationType="foreground" scenario="reminder">"#,
            r#"<visual><binding template="ToastGeneric">{logo}"#,
            r#"<text hint-maxLines="2">{headline}</text>"#,
            r#"<text>{detail}</text>"#,
            r#"<text placement="attribution">{space}</text>"#,
            r#"</binding></visual><actions>{approve}"#,
            r#"<action content="Review" arguments="handoff-review:{id}" activationType="foreground"/>"#,
            r#"</actions></toast>"#
        ),
        id = escape(&handoff.id),
        logo = logo,
        headline = escape(&clip(&handoff.headline(), 120)),
        detail = escape(&detail),
        space = escape(&clip(&handoff.workspace_name, 80)),
        approve = approve,
    )
}

/// Where Review lands: the console's desk for that project.
pub fn review_fragment(handoff: &Handoff) -> String {
    format!("overview?project={}", handoff.workspace_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handoff(stale_source: bool) -> Handoff {
        Handoff {
            id: "11111111-2222-3333-4444-555555555555".into(),
            workspace_id: "66666666-7777-8888-9999-000000000000".into(),
            workspace_name: "Personal".into(),
            agent_name: Some("Codex".into()),
            summary: "Drafted the launch plan.".into(),
            next_step: "Approve the prices.".into(),
            created_at: "2026-12-11T18:00:00Z".into(),
            stale: stale_source,
            sources: vec![Source {
                name: "brief.md".into(),
                revision: Some(2),
                stale: stale_source,
            }],
        }
    }

    #[test]
    fn the_headline_names_the_sender_the_file_and_its_version() {
        assert_eq!(handoff(false).headline(), "Codex handed off brief.md · v2");
        let mut h = handoff(false);
        h.sources.push(Source {
            name: "budget.xlsx".into(),
            revision: Some(1),
            stale: false,
        });
        h.sources.push(Source {
            name: "plan.pdf".into(),
            revision: None,
            stale: false,
        });
        assert_eq!(h.headline(), "Codex handed off brief.md · v2 and 2 more");
        h.agent_name = None;
        h.sources.clear();
        assert_eq!(h.headline(), "An assistant handed off work");
    }

    #[test]
    fn approve_is_offered_only_while_the_sources_are_unchanged() {
        let fresh = toast_xml(&handoff(false), None);
        assert!(
            fresh.contains(r#"arguments="handoff-approve:11111111-2222-3333-4444-555555555555""#)
        );
        assert!(fresh.contains(r#"arguments="handoff-review:"#));
        let changed = toast_xml(&handoff(true), None);
        assert!(!changed.contains("handoff-approve"), "{changed}");
        assert!(changed.contains("A source changed since this handoff"));
    }

    #[test]
    fn an_approve_for_a_changed_or_unknown_handoff_never_approves() {
        let id = "11111111-2222-3333-4444-555555555555".to_owned();
        assert_eq!(
            from_toast(Action::Approve(id.clone()), Some(&handoff(true))),
            Some(Action::Review(id.clone()))
        );
        assert_eq!(from_toast(Action::Approve(id.clone()), None), None);
        assert_eq!(
            from_toast(Action::Approve(id.clone()), Some(&handoff(false))),
            Some(Action::Approve(id))
        );
    }

    #[test]
    fn toast_arguments_are_parsed_strictly() {
        assert!(parse_action("handoff-approve:abc-123").is_some());
        assert!(parse_action("handoff-approve:").is_none());
        assert!(parse_action("handoff-approve:x\"y").is_none());
        assert!(
            parse_action("approve:abc").is_none(),
            "role-request verbs are not handoff verbs"
        );
    }

    #[test]
    fn toast_text_cannot_break_out_of_the_xml() {
        let mut h = handoff(false);
        h.agent_name = Some("<evil> & \"quoted\"".into());
        h.summary = "</text><action content=\"x\"/>".into();
        let xml = toast_xml(&h, None);
        assert!(
            !xml.contains("<evil>") && !xml.contains("</text><action content=\"x\""),
            "{xml}"
        );
    }

    #[test]
    fn the_tray_line_counts_handoffs_and_requests() {
        assert_eq!(waiting(0, 0), None);
        assert_eq!(waiting(1, 0).as_deref(), Some("1 handoff to approve"));
        assert_eq!(waiting(3, 0).as_deref(), Some("3 handoffs to approve"));
        assert_eq!(
            waiting(2, 1).as_deref(),
            Some("2 handoffs and 1 request waiting")
        );
        assert_eq!(waiting(0, 2).as_deref(), Some("2 requests waiting"));
    }

    #[test]
    fn review_opens_that_projects_desk() {
        assert_eq!(
            review_fragment(&handoff(false)),
            "overview?project=66666666-7777-8888-9999-000000000000"
        );
    }
}

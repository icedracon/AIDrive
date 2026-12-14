// Role requests: an assistant's chat asks the owner for medium or grand
// (`request_role` in aidrive-mcp-server). This app asks the local API for
// the waiting ones with its owner device token, shows each new one as a
// Windows notification under the app's own name and icon, counts them in the
// tray, and opens the confirm window. A notification approves medium for one
// hour at most; grand is approved only in the confirm window, so a stray
// click never grants it. What is approved goes to that one chat only.
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Request {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub agent_name: String,
    #[serde(default)]
    pub client: Option<String>,
    pub chat_id: String,
    #[serde(default)]
    pub chat_label: Option<String>,
    #[serde(default)]
    pub chat_cwd: Option<String>,
    pub role: String,
    pub reason: String,
    #[serde(default)]
    pub minutes: Option<i32>,
    pub created_at: String,
    pub expires_at: String,
}

impl Request {
    pub fn grand(&self) -> bool {
        self.role == "grand"
    }

    /// "Claude Code in Sample project asks for grand".
    pub fn headline(&self) -> String {
        let role = if self.grand() { "grand" } else { "medium" };
        format!(
            "{} in {} asks for {role}",
            self.agent_name, self.workspace_name
        )
    }

    /// Which session asks: its title and folder, as the chat registry knows them.
    pub fn session(&self) -> String {
        self.chat_label
            .as_deref()
            .or(self.chat_cwd.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("a chat")
            .to_owned()
    }
}

/// What a toast button or the tray asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Approve(String),
    Deny(String),
    Review(String),
}

pub fn parse_action(arguments: &str) -> Option<Action> {
    let (verb, id) = arguments.split_once(':')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return None;
    }
    match verb {
        "approve" => Some(Action::Approve(id.into())),
        "deny" => Some(Action::Deny(id.into())),
        "review" => Some(Action::Review(id.into())),
        _ => None,
    }
}

/// The durations the API accepts; None approves until the owner revokes.
pub fn duration_minutes(choice: &str) -> Result<Option<i32>, String> {
    match choice {
        "1h" => Ok(Some(60)),
        "8h" => Ok(Some(480)),
        "24h" => Ok(Some(1440)),
        "revoke" => Ok(None),
        _ => Err("unknown duration".into()),
    }
}

/// From a toast: medium for one hour; an Approve on anything grand opens the
/// review instead. A request this app no longer lists is decided nowhere.
pub fn from_toast(action: Action, request: Option<&Request>) -> Option<Action> {
    let request = request?;
    match action {
        Action::Approve(id) if request.grand() => Some(Action::Review(id)),
        other => Some(other),
    }
}

/// The tray line, or None when nothing waits.
pub fn waiting(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 request waiting".into()),
        n => Some(format!("{n} requests waiting")),
    }
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// The notification: headline, reason, the session; Approve (medium) or
/// Review… (grand), and Deny. Buttons activate in the foreground so the
/// running app receives them. As a reminder the toast stays on screen until
/// the owner acts: a click in Action Center, after a plain toast has timed
/// out, does not reach an app installed without a COM activator.
pub fn toast_xml(request: &Request, icon: Option<&str>) -> String {
    let (label, verb) = if request.grand() {
        ("Review…", "review")
    } else {
        ("Approve", "approve")
    };
    let logo = icon
        .map(|path| {
            format!(
                r#"<image placement="appLogoOverride" src="{}"/>"#,
                escape(path)
            )
        })
        .unwrap_or_default();
    format!(
        concat!(
            r#"<toast launch="review:{id}" activationType="foreground" scenario="reminder">"#,
            r#"<visual><binding template="ToastGeneric">{logo}"#,
            r#"<text hint-maxLines="2">{headline}</text>"#,
            r#"<text>{reason}</text>"#,
            r#"<text placement="attribution">{session}</text>"#,
            r#"</binding></visual><actions>"#,
            r#"<action content="{label}" arguments="{verb}:{id}" activationType="foreground"/>"#,
            r#"<action content="Deny" arguments="deny:{id}" activationType="foreground"/>"#,
            r#"</actions></toast>"#
        ),
        id = escape(&request.id),
        logo = logo,
        headline = escape(&clip(&request.headline(), 120)),
        reason = escape(&clip(&request.reason, 200)),
        session = escape(&clip(&format!("\"{}\"", request.session()), 120)),
        label = label,
        verb = verb,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(role: &str) -> Request {
        Request {
            id: "0b6f1c2e-1111-4222-8333-444455556666".into(),
            workspace_id: "w".into(),
            workspace_name: "Sample project".into(),
            agent_name: "Claude Code".into(),
            client: Some("claude-code".into()),
            chat_id: "c".into(),
            chat_label: Some("Fix the import gate · aidrive (worktree brave-otter)".into()),
            chat_cwd: None,
            role: role.into(),
            reason: "Run the migration".into(),
            minutes: None,
            created_at: "t".into(),
            expires_at: "t".into(),
        }
    }

    #[test]
    fn medium_toasts_offer_approve_and_grand_toasts_offer_review() {
        let medium = toast_xml(&request("medium"), None);
        assert!(medium.contains(r#"<action content="Approve" arguments="approve:"#));
        assert!(!medium.contains("Review…"));
        let grand = toast_xml(&request("grand"), None);
        assert!(grand.contains(r#"<action content="Review…" arguments="review:"#));
        assert!(!grand.contains("approve:"), "a grand toast has no Approve");
        for xml in [&medium, &grand] {
            assert_eq!(xml.matches("<action ").count(), 2);
            assert!(
                xml.contains(r#"scenario="reminder""#),
                "stays until acted on"
            );
            assert!(xml.contains(r#"<action content="Deny" arguments="deny:"#));
            assert!(xml.contains("Claude Code in Sample project asks for"));
            assert!(xml.contains("Fix the import gate · aidrive (worktree brave-otter)"));
        }
    }

    #[test]
    fn toast_text_cannot_break_out_of_the_xml() {
        let mut r = request("medium");
        r.reason = r#"</text><action content="Approve" arguments="approve:x"/>"#.into();
        r.chat_label = Some("a & b \u{7} <c>".into());
        let xml = toast_xml(&r, Some(r"C:\icons\a&b\icon.png"));
        assert_eq!(xml.matches("<action ").count(), 2);
        assert!(xml.contains("&lt;/text&gt;"));
        assert!(xml.contains("a &amp; b   &lt;c&gt;"));
        assert!(xml.contains(r#"src="C:\icons\a&amp;b\icon.png""#));
    }

    #[test]
    fn a_toast_click_never_approves_grand() {
        let grand = request("grand");
        let id = grand.id.clone();
        assert_eq!(
            from_toast(Action::Approve(id.clone()), Some(&grand)),
            Some(Action::Review(id.clone()))
        );
        let medium = request("medium");
        assert_eq!(
            from_toast(Action::Approve(id.clone()), Some(&medium)),
            Some(Action::Approve(id.clone()))
        );
        assert_eq!(from_toast(Action::Deny(id), None), None);
    }

    #[test]
    fn toast_arguments_are_parsed_strictly() {
        assert_eq!(
            parse_action("approve:0b6f-1c"),
            Some(Action::Approve("0b6f-1c".into()))
        );
        assert_eq!(parse_action("deny:ab"), Some(Action::Deny("ab".into())));
        assert_eq!(parse_action("review:ab"), Some(Action::Review("ab".into())));
        for bad in [
            "",
            "approve",
            "approve:",
            "grant:ab",
            "deny:ab/../x",
            "deny:a b",
        ] {
            assert_eq!(parse_action(bad), None, "{bad}");
        }
    }

    #[test]
    fn durations_are_the_apis_choices() {
        assert_eq!(duration_minutes("1h"), Ok(Some(60)));
        assert_eq!(duration_minutes("8h"), Ok(Some(480)));
        assert_eq!(duration_minutes("24h"), Ok(Some(1440)));
        assert_eq!(duration_minutes("revoke"), Ok(None));
        assert!(duration_minutes("2h").is_err());
    }

    #[test]
    fn the_tray_counts_waiting_requests() {
        assert_eq!(waiting(0), None);
        assert_eq!(waiting(1).as_deref(), Some("1 request waiting"));
        assert_eq!(waiting(3).as_deref(), Some("3 requests waiting"));
    }

    #[test]
    fn the_session_line_falls_back_to_the_folder() {
        let mut r = request("medium");
        r.chat_label = None;
        r.chat_cwd = Some(r"C:\work\aidrive".into());
        assert_eq!(r.session(), r"C:\work\aidrive");
        r.chat_cwd = Some("  ".into());
        assert_eq!(r.session(), "a chat");
    }

    // The confirm window: Approve is never the default, Enter never approves,
    // and one hour is chosen until the owner picks another duration.
    #[test]
    fn the_confirm_window_does_not_approve_by_default() {
        let html = include_str!("../../splash/role.html");
        let approve = html
            .lines()
            .find(|l| l.contains(r#"id="approve""#))
            .expect("approve button");
        assert!(approve.contains(r#"type="button""#));
        assert!(!approve.contains("autofocus"));
        let deny = html.lines().find(|l| l.contains(r#"id="deny""#)).unwrap();
        assert!(deny.contains("autofocus"));
        assert!(!html.contains("<form"), "no form, so Enter submits nothing");
        let checked: Vec<_> = html.lines().filter(|l| l.contains(" checked")).collect();
        assert_eq!(checked.len(), 1);
        assert!(checked[0].contains(r#"value="1h""#));
    }
}

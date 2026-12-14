// Role requests from this process (API migration 0038). The claim secret
// and, once the owner approves, the child token live only in this process's
// memory, per chat, and are never written anywhere. Other chats of the same
// key, here or in another process, keep the key's own role.
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};

struct Pending {
    request_id: String,
    secret: String,
    role: String,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);
static RAISED: LazyLock<Mutex<HashMap<String, (String, String)>>> = LazyLock::new(Default::default);
static NOTES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// A fresh claim secret and its SHA-256, both hex.
pub fn secret() -> Option<(String, String)> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).ok()?;
    let secret: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let hash = format!("{:x}", Sha256::digest(secret.as_bytes()));
    Some((secret, hash))
}

/// "1h", "8h", "24h" or "until revoked" (or nothing: the owner chooses).
pub fn minutes(duration: Option<&str>) -> Result<Option<i32>, String> {
    match duration.map(|d| d.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(None),
        Some("1h" | "1 hour") => Ok(Some(60)),
        Some("8h" | "8 hours") => Ok(Some(480)),
        Some("24h" | "24 hours") => Ok(Some(1440)),
        Some("until revoked" | "until_revoked") => Ok(None),
        Some(other) => Err(format!(
            "duration must be 1h, 8h, 24h or until revoked, not {other:?}"
        )),
    }
}

pub fn remember(chat: &str, request_id: &str, secret: String, role: &str) {
    PENDING.lock().unwrap().insert(
        chat.to_owned(),
        Pending {
            request_id: request_id.to_owned(),
            secret,
            role: role.to_owned(),
        },
    );
}

pub fn waiting(chat: &str) -> bool {
    PENDING.lock().unwrap().contains_key(chat)
}

/// The role and token this chat was raised to, if any.
pub fn raised(chat: &str) -> Option<(String, String)> {
    RAISED.lock().unwrap().get(chat).cloned()
}

/// The child token stopped working (expired, revoked, or its key went).
pub fn ended(chat: &str) {
    if let Some((role, _)) = RAISED.lock().unwrap().remove(chat) {
        note(
            chat,
            format!("This session's {role} role has ended; it is back to its key's own role."),
        );
    }
}

fn note(chat: &str, text: String) {
    NOTES.lock().unwrap().insert(chat.to_owned(), text);
}

/// Said once, after the tool call that noticed it.
pub fn take_note(chat: &str) -> Option<String> {
    NOTES.lock().unwrap().remove(chat)
}

// Checks a waiting request and, once it is approved, claims the child token
// with the secret. Cheap while nothing waits: no request is made.
pub async fn refresh(base: &str, parent_token: &str, workspace: &str, chat: &str) {
    let Some((request_id, secret, role)) = PENDING
        .lock()
        .unwrap()
        .get(chat)
        .map(|p| (p.request_id.clone(), p.secret.clone(), p.role.clone()))
    else {
        return;
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let url = format!("{base}/agent/workspaces/{workspace}/role-requests/{request_id}");
    let Ok(response) = http.get(&url).bearer_auth(parent_token).send().await else {
        return;
    };
    let Ok(status) = response.json::<serde_json::Value>().await else {
        return;
    };
    match status["status"].as_str() {
        Some("approved") => {
            let claim = http
                .post(format!("{url}/claim"))
                .bearer_auth(parent_token)
                .json(&serde_json::json!({ "claim_secret": secret }))
                .send()
                .await;
            let Ok(claim) = claim else { return };
            let ok = claim.status().is_success();
            let Ok(body) = claim.json::<serde_json::Value>().await else {
                return;
            };
            PENDING.lock().unwrap().remove(chat);
            match (ok, body["token"].as_str()) {
                (true, Some(token)) => {
                    let until = match body["expires_at"].as_str() {
                        Some(at) => format!("until {}", at.get(..16).unwrap_or(at)),
                        None => "until the owner revokes it".into(),
                    };
                    RAISED
                        .lock()
                        .unwrap()
                        .insert(chat.to_owned(), (role.clone(), token.to_owned()));
                    note(
                        chat,
                        format!(
                            "The owner approved {role} for this session ({until} UTC). This session's AIDrive calls now use it; other sessions keep their own role."
                        ),
                    );
                }
                _ => note(
                    chat,
                    format!(
                        "The owner approved {role}, but the approval could not be taken up: {body}"
                    ),
                ),
            }
        }
        Some("denied") => {
            PENDING.lock().unwrap().remove(chat);
            note(
                chat,
                format!("The owner denied {role} for this session. Its role is unchanged."),
            );
        }
        Some("expired") => {
            PENDING.lock().unwrap().remove(chat);
            note(
                chat,
                format!("The request for {role} expired unanswered. Its role is unchanged."),
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_the_owners_choices() {
        assert_eq!(minutes(None), Ok(None));
        assert_eq!(minutes(Some("8h")), Ok(Some(480)));
        assert_eq!(minutes(Some("24 hours")), Ok(Some(1440)));
        assert_eq!(minutes(Some("until revoked")), Ok(None));
        assert!(minutes(Some("forever")).is_err());
    }

    #[test]
    fn a_raised_chat_is_one_chat() {
        RAISED
            .lock()
            .unwrap()
            .insert("chat-a".into(), ("grand".into(), "token-a".into()));
        assert_eq!(raised("chat-a").map(|r| r.0), Some("grand".into()));
        assert_eq!(raised("chat-b"), None, "another chat keeps the key's role");
        ended("chat-a");
        assert_eq!(raised("chat-a"), None);
        assert!(take_note("chat-a").is_some_and(|n| n.contains("ended")));
        assert_eq!(take_note("chat-a"), None, "said once");
    }

    #[test]
    fn secrets_are_fresh_and_hashed() {
        let (a, ha) = secret().unwrap();
        let (b, _) = secret().unwrap();
        assert_ne!(a, b);
        assert_eq!((a.len(), ha.len()), (64, 64));
        assert_eq!(ha, format!("{:x}", Sha256::digest(a.as_bytes())));
    }
}

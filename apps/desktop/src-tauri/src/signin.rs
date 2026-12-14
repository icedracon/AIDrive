// Opens the dashboard already signed in as the owner, with no password: the
// app claims an owner device with the key the API writes to its data folder
// (only a program that can read that folder can), then asks for a one-time
// login link. The same local-trust flow `aidrive open` uses.
use crate::{probe, stack::Paths, win};
use sha2::{Digest, Sha256};
use std::fs;

const LABEL: &str = "AIDrive Desktop";

fn device_path(paths: &Paths) -> std::path::PathBuf {
    paths.data.join("device.token")
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn claim(paths: &Paths, port: u16) -> Result<String, String> {
    let key = fs::read_to_string(paths.api_data().join("local.key"))
        .map_err(|_| "the API has not written its local key yet".to_owned())?;
    let token = format!("aidrive_device_{}", win::random_hex(32)?);
    let body =
        serde_json::json!({ "token_sha256": sha256_hex(&token), "label": LABEL }).to_string();
    match probe::http(
        port,
        "POST",
        "/agent/local/claim",
        &[("x-aidrive-local-key", key.trim())],
        Some(&body),
    ) {
        Some((201, _)) => {
            fs::write(device_path(paths), &token).map_err(|e| e.to_string())?;
            Ok(token)
        }
        Some((status, _)) => Err(format!(
            "the API refused this computer's device claim (HTTP {status})"
        )),
        None => Err("the AIDrive API is not answering".into()),
    }
}

fn link(port: u16, token: &str) -> Result<Option<String>, String> {
    let auth = format!("Bearer {token}");
    match probe::http(
        port,
        "POST",
        "/agent/local/login",
        &[("authorization", auth.as_str())],
        Some("{}"),
    ) {
        Some((200, body)) => serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["url"].as_str().map(str::to_owned))
            .map(Some)
            .ok_or_else(|| "unexpected answer from the AIDrive API".into()),
        Some((401, _)) => Ok(None),
        Some((status, _)) => Err(format!("the API refused a sign-in link (HTTP {status})")),
        None => Err("the AIDrive API is not answering".into()),
    }
}

// The owner device token for the app's own API calls (role requests): the
// stored one, or a newly claimed one when there is none or `fresh` asks.
pub fn device_token(paths: &Paths, port: u16, fresh: bool) -> Result<String, String> {
    if !fresh
        && let Ok(token) = fs::read_to_string(device_path(paths))
        && !token.trim().is_empty()
    {
        return Ok(token.trim().to_owned());
    }
    claim(paths, port)
}

// A one-time sign-in URL on the dashboard's origin. A stored device token
// that the API no longer knows (new database) is replaced once.
pub fn login_url(paths: &Paths, port: u16) -> Result<String, String> {
    if let Ok(token) = fs::read_to_string(device_path(paths))
        && let Some(url) = link(port, token.trim())?
    {
        return Ok(url);
    }
    let token = claim(paths, port)?;
    link(port, &token)?.ok_or_else(|| "the API did not accept the new device".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_matches_the_known_vector() {
        assert_eq!(
            super::sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

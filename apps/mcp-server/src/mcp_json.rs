// `connect --client NAME --mcp-json FILE`: any MCP client that reads the
// common `{"mcpServers": {name: {command, args, env}}}` JSON config. Only the
// `NAME` entry changes; every other entry, comment and the order stay as they
// were (the file is edited as text), and the old file is backed up first.
use crate::{connect::Outside, opencode};
use std::{fs, path::Path};

pub fn entry(launch: &Outside, profile: &str) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "command": launch.exe.display().to_string(),
        "args": ["serve", "--profile", profile],
    });
    if let Some(appdata) = &launch.appdata {
        entry["env"] = serde_json::json!({ "APPDATA": appdata.display().to_string() });
    }
    entry
}

pub fn merge(text: &str, name: &str, value: &serde_json::Value) -> Result<String, String> {
    let mut text = if text.trim().is_empty() {
        "{\n}\n".to_owned()
    } else {
        text.to_owned()
    };
    opencode::parse_jsonc(&text)?;
    if opencode::lookup(&text, &["mcpServers"])?.is_none() {
        text = opencode::set_member(
            &text,
            opencode::root(&text)?,
            "mcpServers",
            &serde_json::json!({}),
        )?;
    }
    let servers = opencode::lookup(&text, &["mcpServers"])?.ok_or("mcpServers is not an object")?;
    text = opencode::set_member(&text, servers, name, value)?;
    if &opencode::parse_jsonc(&text)?["mcpServers"][name] != value {
        return Err("the merged config did not come out as expected; not changed".into());
    }
    Ok(text)
}

pub fn register(
    path: &Path,
    name: &str,
    profile: &str,
    launch: &Outside,
) -> Result<String, String> {
    let original = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let merged = merge(&original, name, &entry(launch, profile))
        .map_err(|e| format!("{}: {e}; not changed", path.display()))?;
    let note = launch.note().map(|n| format!(" ({n})")).unwrap_or_default();
    if merged == original {
        return Ok(format!(
            "{} already has mcpServers.{name}{note}",
            path.display()
        ));
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    if !original.is_empty() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = path.with_extension(format!(
            "{}.aidrive-{stamp}.bak",
            path.extension().and_then(|e| e.to_str()).unwrap_or("json")
        ));
        fs::copy(path, &backup).map_err(|e| format!("cannot back up {}: {e}", path.display()))?;
    }
    let tmp = path.with_extension("aidrive.tmp");
    fs::write(&tmp, &merged).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(format!(
        "wrote mcpServers.{name} into {} (previous file backed up beside it){note}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn launch() -> Outside {
        Outside {
            exe: PathBuf::from(r"C:\bin\aidrive-mcp-server.exe"),
            appdata: None,
        }
    }

    const CONFIG: &str = r#"{
  // the user's own servers come first and stay first
  "mcpServers": {
    "github": { "command": "gh-mcp", "args": [] },
    "zed-ai": { "command": "old.exe", "args": ["serve"] },
    "files": { "command": "fs-mcp" }
  },
  "theme": "dark"
}
"#;

    #[test]
    fn the_entry_is_replaced_in_place_and_nothing_else_moves() {
        let out = merge(CONFIG, "zed-ai", &entry(&launch(), "zed-ai")).unwrap();
        let v = opencode::parse_jsonc(&out).unwrap();
        assert_eq!(
            v["mcpServers"]["zed-ai"]["args"],
            serde_json::json!(["serve", "--profile", "zed-ai"])
        );
        assert_eq!(v["mcpServers"]["github"]["command"], "gh-mcp");
        assert_eq!(v["theme"], "dark");
        assert!(out.contains("// the user's own servers come first and stay first"));
        let order: Vec<usize> = ["\"github\"", "\"zed-ai\"", "\"files\""]
            .iter()
            .map(|k| out.find(k).unwrap())
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{out}");
        assert!(!out.contains("old.exe"));
        assert_eq!(
            merge(&out, "zed-ai", &entry(&launch(), "zed-ai")).unwrap(),
            out,
            "idempotent"
        );
    }

    #[test]
    fn a_new_client_is_added_at_the_end_and_files_are_created() {
        let out = merge(CONFIG, "my-tool", &entry(&launch(), "my-tool")).unwrap();
        assert!(out.find("\"files\"").unwrap() < out.find("\"my-tool\"").unwrap());
        let fresh = merge("", "my-tool", &entry(&launch(), "my-tool")).unwrap();
        assert_eq!(
            opencode::parse_jsonc(&fresh).unwrap()["mcpServers"]["my-tool"]["command"],
            r"C:\bin\aidrive-mcp-server.exe"
        );
        let no_servers = merge(
            r#"{"theme": "dark"}"#,
            "my-tool",
            &entry(&launch(), "my-tool"),
        )
        .unwrap();
        assert_eq!(opencode::parse_jsonc(&no_servers).unwrap()["theme"], "dark");
        assert!(merge("{ broken", "my-tool", &entry(&launch(), "my-tool")).is_err());
        assert!(
            merge(
                r#"{"mcpServers": 3}"#,
                "my-tool",
                &entry(&launch(), "my-tool")
            )
            .is_err()
        );
    }

    #[test]
    fn a_packaged_launch_gets_the_real_path_and_appdata() {
        let packaged = Outside {
            exe: PathBuf::from(
                r"C:\L\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\AIDrive\bin\a.exe",
            ),
            appdata: Some(PathBuf::from(
                r"C:\L\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming",
            )),
        };
        let v = entry(&packaged, "my-tool-space");
        assert_eq!(
            v["env"]["APPDATA"],
            r"C:\L\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming"
        );
        assert_eq!(
            v["command"],
            r"C:\L\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\AIDrive\bin\a.exe"
        );
        assert!(entry(&launch(), "x").get("env").is_none());
    }

    #[test]
    fn register_backs_the_old_file_up() {
        let dir = std::env::temp_dir().join(format!("aidrive-mcpjson-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.json");
        fs::write(&path, CONFIG).unwrap();
        register(&path, "zed-ai", "zed-ai", &launch()).unwrap();
        let backups = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".aidrive-"))
            .count();
        assert_eq!(backups, 1);
        assert!(
            register(&path, "zed-ai", "zed-ai", &launch())
                .unwrap()
                .contains("already has")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

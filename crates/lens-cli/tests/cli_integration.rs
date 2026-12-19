use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_context-lens")
}

#[test]
fn cli_help_list_watch_hud_agy_and_setup() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let claude_cfg = home.join(".claude");
    let lens_home = tmp.path().join("lens-home");
    fs::create_dir_all(claude_cfg.join("projects/demo")).expect("claude projects");
    fs::create_dir_all(&lens_home).expect("lens home");

    // Seed a Claude JSONL session
    let session_file = claude_cfg.join("projects/demo/sess-cli-1.jsonl");
    let line = json!({
        "type": "assistant",
        "sessionId": "sess-cli-1",
        "cwd": "/tmp/cli-demo",
        "timestamp": "2026-10-01T12:00:00.000Z",
        "message": {
            "id": "msg_cli_1",
            "model": "claude-sonnet-4-6",
            "usage": {
                "input_tokens": 500,
                "output_tokens": 120,
                "cache_read_input_tokens": 200,
                "cache_creation_input_tokens": 50
            },
            "content": [{"type": "text", "text": "hello"}]
        }
    });
    fs::write(&session_file, format!("{line}\n")).expect("write jsonl");

    // 1. --help & --version
    let help = Command::new(bin()).arg("--help").output().expect("help");
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("context-lens serve"));
    assert!(help_out.contains("context-lens hud"));

    let version = Command::new(bin())
        .arg("--version")
        .output()
        .expect("version");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        format!("context-lens {}", env!("CARGO_PKG_VERSION"))
    );
    let short_version = Command::new(bin())
        .arg("-V")
        .output()
        .expect("short version");
    assert!(short_version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&short_version.stdout).trim(),
        format!("context-lens {}", env!("CARGO_PKG_VERSION"))
    );

    // 2. list --client claude --json
    let list = Command::new(bin())
        .args(["list", "--client", "claude", "--json"])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .env("CONTEXT_LENS_HOME", &lens_home)
        .output()
        .expect("list");
    assert!(list.status.success());
    let sessions: Value = serde_json::from_slice(&list.stdout).expect("list json");
    let arr = sessions.as_array().expect("array");
    assert!(arr.iter().any(|s| s["key"] == "claude:sess-cli-1"));

    // 3. watch --session claude:sess-cli-1 --once --json
    let watch = Command::new(bin())
        .args([
            "watch",
            "--session",
            "claude:sess-cli-1",
            "--once",
            "--json",
        ])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .env("CONTEXT_LENS_HOME", &lens_home)
        .output()
        .expect("watch");
    assert!(watch.status.success());
    let snap: Value = serde_json::from_slice(&watch.stdout).expect("watch json");
    assert_eq!(snap["session"]["id"], "sess-cli-1");
    assert_eq!(snap["totals"]["main"]["input"], 750);

    // 4. agy-statusline stdin capture
    let agy_id = "12345678-1234-1234-1234-1234567890ab";
    let mut agy_child = Command::new(bin())
        .arg("agy-statusline")
        .env("HOME", &home)
        .env("CONTEXT_LENS_HOME", &lens_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("agy-statusline");
    {
        let mut stdin = agy_child.stdin.take().expect("stdin");
        let payload = json!({
            "product": "antigravity",
            "conversation_id": agy_id,
            "model": { "id": "gemini-3-pro", "effort": "high" },
            "context_window": { "context_window_size": 1000000, "used_percentage": 12.5 }
        });
        stdin
            .write_all(payload.to_string().as_bytes())
            .expect("write agy stdin");
    }
    let agy_status = agy_child.wait().expect("agy wait");
    assert!(agy_status.success());
    assert!(
        lens_home
            .join(format!("live/agy-cli-{agy_id}.json"))
            .exists()
    );

    // 5. hud doctor
    let doc = Command::new(bin())
        .args(["hud", "doctor"])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .env("CONTEXT_LENS_HOME", &lens_home)
        .output()
        .expect("hud doctor");
    assert!(doc.status.success());
    assert!(!doc.stdout.is_empty());

    // 6. setup inspect & setup install
    let inspect = Command::new(bin())
        .args(["setup", "inspect", "--shell", "posix", "--lens"])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .output()
        .expect("setup inspect");
    assert!(inspect.status.success());
    let inspect_json: Value = serde_json::from_slice(&inspect.stdout).expect("inspect json");
    assert_eq!(inspect_json["existing"], "none");
    assert!(
        inspect_json["command"]
            .as_str()
            .unwrap_or("")
            .contains("hud --statusline")
    );

    let install = Command::new(bin())
        .args(["setup", "install", "--shell", "posix", "--lens"])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .output()
        .expect("setup install");
    assert!(install.status.success());
    let settings_raw = fs::read_to_string(claude_cfg.join("settings.json")).expect("settings");
    assert!(settings_raw.contains("hud --statusline"));

    // 7. hud --statusline stdin render (showTerminal is now true from setup install --lens)
    let mut hud_child = Command::new(bin())
        .args(["hud", "--statusline"])
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .env("CONTEXT_LENS_HOME", &lens_home)
        .env("COLUMNS", "100")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("hud");
    {
        let mut stdin = hud_child.stdin.take().expect("hud stdin");
        let payload = json!({
            "session_id": "sess-cli-1",
            "transcript_path": session_file.display().to_string(),
            "cwd": "/tmp/cli-demo",
            "model": { "id": "claude-sonnet-4-6", "display_name": "Sonnet 4.6" },
            "context_window": {
                "context_window_size": 200000,
                "used_percentage": 20
            }
        });
        stdin
            .write_all(payload.to_string().as_bytes())
            .expect("write hud stdin");
    }
    let hud_out = hud_child.wait_with_output().expect("hud wait");
    assert!(hud_out.status.success());
    let hud_str = String::from_utf8_lossy(&hud_out.stdout);
    assert!(hud_str.contains("Sonnet 4.6"));
}

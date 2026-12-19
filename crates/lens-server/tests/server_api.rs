use lens_core::snapshot::{CollectorRoots, SessionCollector};
use lens_server::{ServerOptions, start_server};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

fn make_isolated_server_options(tmp: &TempDir) -> ServerOptions {
    let claude_dir = tmp.path().join("claude_projects");
    let codex_dir = tmp.path().join("codex_sessions");
    let home_dir = tmp.path().join("lens_home");
    fs::create_dir_all(&claude_dir).expect("claude dir");
    fs::create_dir_all(&codex_dir).expect("codex dir");
    fs::create_dir_all(&home_dir).expect("home dir");

    // Seed one minimal Claude JSONL session
    let proj = claude_dir.join("proj-a");
    fs::create_dir_all(&proj).expect("proj dir");
    let session_file = proj.join("sess-server-1.jsonl");
    let line = json!({
        "type": "assistant",
        "sessionId": "sess-server-1",
        "cwd": "/tmp/demo",
        "timestamp": "2026-10-01T12:00:00.000Z",
        "message": {
            "id": "msg_srv_1",
            "model": "claude-sonnet-4-6",
            "usage": {
                "input_tokens": 1200,
                "output_tokens": 300,
                "cache_read_input_tokens": 500,
                "cache_creation_input_tokens": 100
            },
            "content": [{"type": "text", "text": "ok"}]
        }
    });
    fs::write(&session_file, format!("{line}\n")).expect("write session");

    let collector = SessionCollector::new(Some(CollectorRoots {
        claude: Some(claude_dir),
        codex: Some(codex_dir),
        agy: Some(lens_core::agy::AgyRoots {
            cli: Some(PathBuf::from("/__no_agy_cli__")),
            desktop: Some(PathBuf::from("/__no_agy_desktop__")),
        }),
    }));

    ServerOptions {
        port: 0,
        orca_root: Some(tmp.path().join("no_orca")),
        collector: Some(collector),
        pricing_refresh: false,
        cost_history: None,
        config_home: Some(home_dir),
    }
}

#[tokio::test]
async fn server_routes_security_and_wasm_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let srv = start_server(make_isolated_server_options(&tmp))
        .await
        .expect("start server");
    let client = reqwest::Client::new();

    // 1. Health & security headers + WASM CSP
    let resp = client
        .get(format!("{}/api/health", srv.url))
        .send()
        .await
        .expect("health");
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        resp.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let csp = resp
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("'wasm-unsafe-eval'"), "CSP must allow wasm");
    let health: Value = resp.json().await.expect("health json");
    assert_eq!(health, json!({ "app": "context-lens", "protocol": 1 }));

    // 2. Host / Origin / Sec-Fetch-Site 403 guard
    let bad_origin = client
        .get(format!("{}/api/health", srv.url))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .expect("bad origin");
    assert_eq!(bad_origin.status(), 403);

    let cross_site = client
        .get(format!("{}/api/health", srv.url))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .expect("cross site");
    assert_eq!(cross_site.status(), 403);

    let bad_host = client
        .get(format!("{}/api/health", srv.url))
        .header("Host", "evil.example:47831")
        .send()
        .await
        .expect("bad host");
    assert_eq!(bad_host.status(), 403);

    // 3. Embedded static assets including WASM MIME type
    let idx = client
        .get(format!("{}/", srv.url))
        .send()
        .await
        .expect("index");
    assert_eq!(idx.status(), 200);
    let idx_text = idx.text().await.expect("index text");
    assert!(idx_text.contains("/boot.js"));

    let wasm = client
        .get(format!("{}/lens-web_bg.wasm", srv.url))
        .send()
        .await
        .expect("wasm");
    assert_eq!(wasm.status(), 200);
    assert_eq!(
        wasm.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/wasm")
    );
    let wasm_bytes = wasm.bytes().await.expect("wasm bytes");
    assert!(wasm_bytes.starts_with(b"\0asm"), "valid wasm magic header");

    // 4. Sessions, snapshot, details, active
    let sessions: Value = client
        .get(format!("{}/api/sessions", srv.url))
        .send()
        .await
        .expect("sessions")
        .json()
        .await
        .expect("sessions json");
    assert_eq!(sessions.as_array().map(Vec::len), Some(1));
    let key = sessions[0]["key"].as_str().expect("key").to_owned();
    assert_eq!(key, "claude:sess-server-1");

    let snap_resp = client
        .get(format!("{}/api/snapshot?session={key}&git=0", srv.url))
        .send()
        .await
        .expect("snapshot");
    assert_eq!(snap_resp.status(), 200);
    let snap: Value = snap_resp.json().await.expect("snapshot json");
    assert_eq!(snap["session"]["id"], "sess-server-1");
    assert_eq!(snap["totals"]["main"]["input"], 1800);

    let det_resp = client
        .get(format!(
            "{}/api/details?session={key}&section=requests&scope=all",
            srv.url
        ))
        .send()
        .await
        .expect("details");
    assert_eq!(det_resp.status(), 200);
    let det: Value = det_resp.json().await.expect("details json");
    assert_eq!(det["total"], 1);

    let bad_active = client
        .get(format!("{}/api/active?pid=1", srv.url))
        .send()
        .await
        .expect("bad active");
    assert_eq!(bad_active.status(), 400);

    // 5. Config GET/PUT validation (415, 413, 400, 200)
    let cfg_wrong_ct = client
        .put(format!("{}/api/config", srv.url))
        .header("Content-Type", "text/plain")
        .body("{}")
        .send()
        .await
        .expect("wrong ct");
    assert_eq!(cfg_wrong_ct.status(), 415);

    let cfg_too_big = client
        .put(format!("{}/api/config", srv.url))
        .header("Content-Type", "application/json")
        .body(vec![b' '; 65 * 1024])
        .send()
        .await
        .expect("too big");
    assert_eq!(cfg_too_big.status(), 413);

    let cfg_invalid = client
        .put(format!("{}/api/config", srv.url))
        .header("Content-Type", "application/json")
        .body(r#"{"currency":"usd","prices":{}}"#)
        .send()
        .await
        .expect("invalid");
    assert_eq!(cfg_invalid.status(), 400);

    let cfg_ok = client
        .put(format!("{}/api/config", srv.url))
        .header("Content-Type", "application/json")
        .json(&json!({
            "currency": "USD",
            "prices": {
                "claude-sonnet-4-6": { "input": 3.0, "output": 15.0 }
            }
        }))
        .send()
        .await
        .expect("put ok");
    assert_eq!(cfg_ok.status(), 200);

    let cfg_get: Value = client
        .get(format!("{}/api/config", srv.url))
        .send()
        .await
        .expect("get cfg")
        .json()
        .await
        .expect("cfg json");
    assert_eq!(cfg_get["prices"]["claude-sonnet-4-6"]["input"], 3.0);

    // 6. Costs, import, pricing, updates
    let import_ok = client
        .post(format!("{}/api/costs/import", srv.url))
        .header("Content-Type", "application/json")
        .json(&json!({
            "version": 1,
            "sessions": [{
                "tool": "opencode",
                "toolName": "OpenCode",
                "id": "oc-srv-1",
                "complete": true,
                "requests": [{
                    "id": "oc-r1",
                    "at": "2026-10-01T12:00:00.000Z",
                    "model": "claude-sonnet-4-6",
                    "complete": true,
                    "input": 2000,
                    "output": 400,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "cacheWrite5m": 0,
                    "cacheWrite1h": 0,
                    "reasoning": 0
                }]
            }]
        }))
        .send()
        .await
        .expect("import");
    assert_eq!(import_ok.status(), 200);
    let import_body: Value = import_ok.json().await.expect("import json");
    assert_eq!(import_body["requests"], 1);

    let costs_resp: Value = client
        .get(format!(
            "{}/api/costs?period=custom&start=2026-10-01&end=2026-10-01&timeZone=UTC",
            srv.url
        ))
        .send()
        .await
        .expect("costs")
        .json()
        .await
        .expect("costs json");
    assert!(
        costs_resp["totals"]["period"]["requests"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );
    assert!(costs_resp["sessionCount"].as_u64().unwrap_or(0) >= 1);

    let pricing_resp: Value = client
        .get(format!("{}/api/pricing", srv.url))
        .send()
        .await
        .expect("pricing")
        .json()
        .await
        .expect("pricing json");
    assert_eq!(pricing_resp["currency"], "USD");
    assert!(pricing_resp["prices"].is_object());

    let updates_resp: Value = client
        .get(format!("{}/api/updates", srv.url))
        .send()
        .await
        .expect("updates")
        .json()
        .await
        .expect("updates json");
    assert_eq!(updates_resp["state"], "idle");

    // 7. Unknown route: 404 for GET, 405 for POST
    let nf = client
        .get(format!("{}/api/unknown", srv.url))
        .send()
        .await
        .expect("404");
    assert_eq!(nf.status(), 404);
    let ma = client
        .post(format!("{}/api/unknown", srv.url))
        .send()
        .await
        .expect("405");
    assert_eq!(ma.status(), 405);

    srv.shutdown().await;
}

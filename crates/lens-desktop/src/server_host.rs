use anyhow::Result;
use lens_server::{RunningServer, ServerOptions, start_server};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

pub struct DesktopBackend {
    pub origin: String,
    pub port: u16,
    rt: tokio::runtime::Runtime,
    server: Option<RunningServer>,
}

impl DesktopBackend {
    pub fn start(
        port: u16,
        config_home: Option<PathBuf>,
        orca_root: Option<PathBuf>,
    ) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;

        // If a non-zero port already hosts a healthy context-lens server, attach to it.
        if port > 0 {
            let candidate = format!("http://127.0.0.1:{port}");
            if rt.block_on(check_healthy(&candidate)) {
                return Ok(Self {
                    origin: candidate,
                    port,
                    rt,
                    server: None,
                });
            }
        }

        let running = rt.block_on(async move {
            let opts = ServerOptions {
                port,
                orca_root,
                config_home,
                ..Default::default()
            };
            match start_server(opts).await {
                Ok(srv) => Ok(srv),
                Err(_) if port != 0 => {
                    // Fallback to an ephemeral port if the default port is held by another service.
                    start_server(ServerOptions {
                        port: 0,
                        ..Default::default()
                    })
                    .await
                }
                Err(e) => Err(e),
            }
        })?;

        let origin = running.url.clone();
        let bound_port = running.port;
        Ok(Self {
            origin,
            port: bound_port,
            rt,
            server: Some(running),
        })
    }

    pub fn fetch_json(&self, path_and_query: &str, timeout: Duration) -> Result<Value> {
        let url = format!("{}{}", self.origin, path_and_query);
        self.rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(timeout)
                .no_proxy()
                .build()?;
            let resp = client.get(&url).send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("HTTP {}", resp.status().as_u16());
            }
            Ok(resp.json::<Value>().await?)
        })
    }

    pub fn change_seq(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU64>> {
        self.server.as_ref().map(RunningServer::change_seq)
    }

    pub fn shutdown(mut self) {
        if let Some(srv) = self.server.take() {
            self.rt.block_on(srv.shutdown());
        }
    }
}

async fn check_healthy(origin: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .no_proxy()
        .build()
    else {
        return false;
    };
    let Ok(resp) = client.get(format!("{origin}/api/health")).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(val) = resp.json::<Value>().await else {
        return false;
    };
    val.get("app").and_then(Value::as_str) == Some("context-lens")
        && val.get("protocol").and_then(Value::as_u64) == Some(1)
}

mod config;
mod convert;
mod handler;
mod types;

use anyhow::{bail, Result};
use axum::Router;
use clap::Parser;
use std::sync::Arc;
use tokio::process::{Child, Command};
use tokio::time::{sleep, Duration};

const AGENT_API_BASE: &str = "http://127.0.0.1:4040/api";
const POLL_INTERVAL_MS: u64 = 250;
const STARTUP_TIMEOUT_SECS: u64 = 15;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = config::Cli::parse();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let bind_addr = format!("0.0.0.0:{}", cli.port);

    let (mut ngrok_child, ngrok_url) = spawn_ngrok(cli.port).await?;

    let state = Arc::new(handler::AppState {
        endpoint: cli.endpoint.clone(),
        verbose: cli.verbose,
        no_thinking: cli.no_thinking,
        last_reasoning: tokio::sync::Mutex::new(None),
    });

    let app = Router::new()
        .fallback(handler::proxy_handler)
        .with_state(state);

    eprintln!();
    eprintln!("  cursor-deepseek v{}", env!("CARGO_PKG_VERSION"));
    eprintln!("  ============================");
    eprintln!("  DeepSeek endpoint: {}", cli.endpoint);
    eprintln!("  Public URL:         {ngrok_url}/v1");
    eprintln!("  (local:             http://{bind_addr}/v1)");
    eprintln!();

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    let shutdown_url = ngrok_url.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown_url))
        .await?;

    let _ = ngrok_child.kill().await;

    Ok(())
}

async fn spawn_ngrok(port: u16) -> Result<(Child, String)> {
    let target = format!("http://127.0.0.1:{port}");

    let mut child = Command::new("ngrok")
        .arg("http")
        .arg(&target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("ngrok not found. Install it from https://ngrok.com/download")
            } else {
                anyhow::anyhow!("failed to start ngrok: {e}")
            }
        })?;

    let public_url = wait_for_public_url(&mut child).await?;

    Ok((child, public_url))
}

async fn wait_for_public_url(child: &mut Child) -> Result<String> {
    let client = reqwest::Client::new();
    let api_urls = [
        format!("{AGENT_API_BASE}/endpoints"),
        format!("{AGENT_API_BASE}/tunnels"),
    ];

    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(STARTUP_TIMEOUT_SECS);

    loop {
        if let Some(status) = child.try_wait()? {
            let mut stderr_out = String::new();
            if let Some(ref mut s) = child.stderr {
                use tokio::io::AsyncReadExt;
                s.read_to_string(&mut stderr_out).await.ok();
            }
            bail!("ngrok exited with {status}\n{stderr_out}");
        }

        for api_url in &api_urls {
            if let Ok(resp) = client
                .get(api_url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if let Ok(payload) = resp.json::<serde_json::Value>().await {
                    if let Some(url) = extract_public_url(&payload) {
                        return Ok(url);
                    }
                }
            }
        }

        if tokio::time::Instant::now() >= deadline {
            bail!(
                "timed out waiting for ngrok tunnel ({}s)",
                STARTUP_TIMEOUT_SECS
            );
        }

        sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
    }
}

fn extract_public_url(payload: &serde_json::Value) -> Option<String> {
    let records = payload
        .get("endpoints")
        .and_then(|v| v.as_array())
        .or_else(|| payload.get("tunnels").and_then(|v| v.as_array()))?;

    let urls: Vec<&str> = records
        .iter()
        .filter_map(|r| {
            r.get("url")
                .or_else(|| r.get("public_url"))
                .and_then(|v| v.as_str())
        })
        .collect();

    urls.iter()
        .find(|u| u.starts_with("https://"))
        .or_else(|| urls.first())
        .map(|u| u.to_string())
}

async fn shutdown_signal(ngrok_url: String) {
    tokio::signal::ctrl_c().await.ok();
    eprintln!();
    eprintln!("  Tunnel closed:  {ngrok_url}");
    eprintln!("  Server stopped.");
}

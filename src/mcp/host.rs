use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::OnceCell;
use tokio::time::timeout;

use super::wire;

// The adapter socket and extension live in the launcher's private config dir,
// never in a directory mounted by the guest. Only Rust can send adapter RPCs.
pub(super) struct Host {
    omp: PathBuf,
    dir: PathBuf,
    servers: String,
    child: OnceCell<Option<Child>>,
}

impl Host {
    pub(super) fn new(omp: &Path, dir: &Path, servers: String) -> Self {
        Self {
            omp: omp.into(),
            dir: dir.into(),
            servers,
            child: OnceCell::new(),
        }
    }

    async fn start(&self, socket: &Path) -> Result<Child> {
        let adapter = self.dir.join("mcp-host.mjs");
        fs::write(&adapter, include_str!("host.mjs"))?;
        let config = self.dir.join("mcp-host.yml");
        fs::write(&config, r#"{"mcp":{"enableProjectConfig":false}}"#)?;
        let mut child = Command::new(&self.omp)
            .current_dir("/")
            .args([
                "--mode",
                "rpc",
                "--no-ui",
                "--no-session",
                "--no-title",
                "--no-extensions",
                "--no-skills",
                "--no-context-files",
                "--only-mcp",
            ])
            .arg(&self.servers)
            .arg("--config")
            .arg(config)
            .arg("-e")
            .arg(adapter)
            .env("OMP_SANDBOX_HOST_SOCKET", socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        // The RPC stdin is never connected to the guest. Keep it open to keep
        // the host session alive and discard all unrelated session events.
        let mut reader = BufReader::new(child.stdout.take().context("missing RPC output")?);
        let mut line = String::new();
        loop {
            line.clear();
            ensure!(
                reader.read_line(&mut line).await? != 0,
                "MCP adapter exited"
            );
            if line.trim_end() == "omp-sandbox:mcp-ready" {
                break;
            }
        }
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
        });
        Ok(child)
    }

    pub(super) async fn request(&self, packet: &Value) -> Result<Value> {
        let socket = self.dir.join("mcp.sock");
        let child = self
            .child
            .get_or_init(|| async {
                timeout(Duration::from_secs(25), self.start(&socket))
                    .await
                    .ok()?
                    .ok()
            })
            .await;
        ensure!(child.is_some(), "MCP adapter unavailable");
        let mut stream = UnixStream::connect(socket).await?;
        wire::write(&mut stream, packet).await?;
        let mut response = wire::read(&mut BufReader::new(stream))
            .await?
            .context("MCP adapter closed")?;
        response
            .get_mut("result")
            .map(Value::take)
            .context("MCP request failed")
    }
}

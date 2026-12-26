//! Run inside the container: relay the local OMP HTTP client to a Unix socket.

use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

use anyhow::Context;
use serde_json::{Map, Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UnixStream},
    process::Command,
};

const RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(330);
const BUFFER_SIZE: usize = 65536;
const AGENT_DIR_VAR: &str = "PI_CODING_AGENT_DIR";
const LOCAL_NO_PROXY: &str = "127.0.0.1,localhost";
const MAX_TOKENS: u32 = 16384;
const MODELS: [(&str, u32); 2] = [("astra", 500_000), ("flash", 128_000)];
const FLASH_ROLES: [&str; 3] = ["scout", "task", "sonic"];

pub(crate) async fn run(
    socket: Option<PathBuf>,
    mcp: Option<PathBuf>,
    args: impl Iterator<Item = OsString>,
) -> anyhow::Result<ExitStatus> {
    let directory = tempfile::tempdir().context("create guest agent directory")?;
    let mut command = Command::new(crate::OMP);
    if let Some(path) = mcp {
        std::fs::copy(path, directory.path().join("mcp.json"))
            .context("install MCP relay configuration")?;
        // Containers share a home, not a mount namespace. A daemon in another
        // sandbox cannot open this launch's relay or its private socket paths.
        command.env("OMP_DAEMON_DIR", directory.path().join("run"));
    }
    let server = if let Some(socket) = socket {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("bind guest relay")?;
        write_agent_config(directory.path(), listener.local_addr()?.port())
            .context("write guest agent config")?;
        command
            .env("NO_PROXY", LOCAL_NO_PROXY)
            .env("no_proxy", LOCAL_NO_PROXY);
        Some(tokio::spawn(serve_relay(
            listener,
            socket,
            RELAY_IDLE_TIMEOUT,
        )))
    } else {
        None
    };
    let result = command
        .args(args)
        .env(AGENT_DIR_VAR, directory.path())
        .status()
        .await;
    if let Some(server) = server {
        server.abort();
    }
    result.with_context(|| format!("run {}", crate::OMP))
}

async fn serve_relay(listener: TcpListener, socket: PathBuf, idle: Duration) {
    while let Ok((client, _)) = listener.accept().await {
        let socket = socket.clone();
        tokio::spawn(async move {
            if let Ok(upstream) = UnixStream::connect(socket).await {
                let _ = relay_pair(client, upstream, idle).await;
            }
        });
    }
}

async fn relay_pair(
    mut client: TcpStream,
    mut upstream: UnixStream,
    idle: Duration,
) -> io::Result<()> {
    let mut client_buffer = [0u8; BUFFER_SIZE];
    let mut upstream_buffer = [0u8; BUFFER_SIZE];
    loop {
        tokio::select! {
            () = tokio::time::sleep(idle) => return Ok(()),
            read = client.read(&mut client_buffer) => {
                let count = read?;
                if count == 0 {
                    return Ok(());
                }
                upstream.write_all(&client_buffer[..count]).await?;
            }
            read = upstream.read(&mut upstream_buffer) => {
                let count = read?;
                if count == 0 {
                    return Ok(());
                }
                client.write_all(&upstream_buffer[..count]).await?;
            }
        }
    }
}

fn models_config(port: u16) -> Value {
    let models = MODELS
        .iter()
        .map(|(key, context_window)| {
            json!({
                "id": key,
                "name": key,
                "reasoning": *key == "astra",
                "contextWindow": context_window,
                "maxTokens": MAX_TOKENS,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "providers": {
            "bridge": {
                "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                "api": "openai-completions",
                "apiKey": "local-placeholder",
                "models": models,
            }
        }
    })
}

fn agent_config() -> Value {
    let overrides = FLASH_ROLES
        .into_iter()
        .map(|role| (role.to_owned(), Value::String("bridge/flash".into())))
        .collect::<Map<String, Value>>();
    // Each launch gets a fresh agent directory, but the bridge is already configured.
    json!({
        "startup": {"setupWizard": false, "quiet": true},
        "modelRoles": {"default": "bridge/astra:medium"},
        "task": {"agentModelOverrides": overrides},
    })
}

fn write_agent_config(directory: &Path, port: u16) -> io::Result<()> {
    let models = serde_json::to_vec(&models_config(port)).map_err(io::Error::other)?;
    let config = serde_json::to_vec(&agent_config()).map_err(io::Error::other)?;
    std::fs::write(directory.join("models.yml"), models)?;
    std::fs::write(directory.join("config.yml"), config)
}

#[cfg(test)]
mod tests {
    use tokio::net::UnixListener;
    use tokio::sync::oneshot;

    use super::*;

    #[tokio::test]
    async fn relay_roundtrip() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let socket_path = directory.path().join("bridge.sock");
        let unix_listener = UnixListener::bind(&socket_path)?;
        let (release, released) = oneshot::channel::<()>();
        let echo = tokio::spawn(async move {
            let (mut stream, _) = unix_listener.accept().await?;
            let mut request = [0u8; 4];
            stream.read_exact(&mut request).await?;
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").await?;
            let _ = released.await;
            Ok::<(), std::io::Error>(())
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(serve_relay(listener, socket_path, Duration::from_secs(5)));
        let mut client = TcpStream::connect(address).await?;
        client.write_all(b"ping").await?;
        let mut reply = [0u8; 4];
        client.read_exact(&mut reply).await?;
        assert_eq!(&reply, b"pong");
        let _ = release.send(());
        server.abort();
        echo.await??;
        Ok(())
    }

    #[test]
    fn writes_agent_config() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        write_agent_config(directory.path(), 43210)?;

        let models: Value = serde_json::from_str(&std::fs::read_to_string(
            directory.path().join("models.yml"),
        )?)?;
        let provider = &models["providers"]["bridge"];
        assert_eq!(provider["baseUrl"], "http://127.0.0.1:43210/v1");
        assert_eq!(provider["api"], "openai-completions");
        assert_eq!(provider["apiKey"], "local-placeholder");
        assert_eq!(provider["models"][0]["id"], "astra");
        assert_eq!(provider["models"][0]["name"], "astra");
        assert_eq!(provider["models"][0]["reasoning"], true);
        assert_eq!(provider["models"][0]["contextWindow"], 500_000);
        assert_eq!(provider["models"][0]["maxTokens"], 16384);
        assert_eq!(provider["models"][1]["id"], "flash");
        assert_eq!(provider["models"][1]["name"], "flash");
        assert_eq!(provider["models"][1]["reasoning"], false);
        assert_eq!(provider["models"][1]["contextWindow"], 128_000);
        assert_eq!(provider["models"][1]["maxTokens"], 16384);

        let config: Value = serde_json::from_str(&std::fs::read_to_string(
            directory.path().join("config.yml"),
        )?)?;
        assert_eq!(config["modelRoles"]["default"], "bridge/astra:medium");
        let overrides = config["task"]["agentModelOverrides"]
            .as_object()
            .context("agentModelOverrides must be an object")?;
        assert_eq!(overrides.len(), 3);
        for role in ["scout", "task", "sonic"] {
            assert_eq!(overrides.get(role), Some(&Value::from("bridge/flash")));
        }
        Ok(())
    }
}

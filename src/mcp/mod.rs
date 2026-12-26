//! The guest can only address one configured server per socket. No raw MCP
//! messages, transport settings or client-supplied routing metadata go upstream.
mod discovery;
mod host;
mod policy;
mod wire;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::BufReader,
    net::{UnixListener, UnixStream},
    sync::{OnceCell, Semaphore},
    task::JoinSet,
    time::timeout,
};

pub(crate) use discovery::{Server, discover, select};
use host::Host;
pub(crate) use wire::relay;

pub(crate) const MOUNT: &str = "/opt/omp-mcp";
const DEADLINE: Duration = Duration::from_secs(90);

pub(crate) struct Gateway {
    pub config: PathBuf,
    _listeners: JoinSet<()>,
    _directory: tempfile::TempDir,
}

pub(crate) fn start(
    servers: Vec<Server>,
    names: &str,
    omp: &Path,
    private: &Path,
    folder: &Path,
) -> Result<Gateway> {
    let host = Arc::new(Host::new(omp, private, names.to_owned()));
    let directory = tempfile::tempdir_in(folder)?;
    let guest_dir = Path::new(MOUNT).join(directory.path().file_name().unwrap());
    let mut listeners = JoinSet::new();
    let capacity = Arc::new(Semaphore::new(32));
    let mut entries = json!({});
    for (i, server) in servers.into_iter().enumerate() {
        let file = i.to_string();
        let listener =
            UnixListener::bind(directory.path().join(&file)).context("bind MCP socket")?;
        entries[&server.name] = json!({
            "command": crate::RELAY, "args": ["--mcp-relay", guest_dir.join(file)],
            "timeout": 95000, "instructions": false
        });
        let endpoint = Arc::new(Endpoint {
            server,
            host: host.clone(),
            tools: OnceCell::new(),
        });
        let limit = capacity.clone();
        listeners.spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = clients.join_next(), if !clients.is_empty() => {},
                    incoming = listener.accept() => {
                        let Ok((stream,_)) = incoming else { break };
                        let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
                        let endpoint = endpoint.clone();
                        clients.spawn(async move {
                            let _permit = permit;
                            let _ = endpoint.serve(stream).await;
                        });
                    }
                }
            }
        });
    }
    fs::write(
        directory.path().join("mcp.json"),
        serde_json::to_vec(&json!({"mcpServers":entries}))?,
    )?;
    Ok(Gateway {
        config: guest_dir.join("mcp.json"),
        _listeners: listeners,
        _directory: directory,
    })
}

struct Endpoint {
    server: Server,
    host: Arc<Host>,
    tools: OnceCell<Vec<Value>>,
}

fn filter_tools(service: &str, tools: Value) -> Result<Vec<Value>> {
    let Value::Array(tools) = tools else {
        anyhow::bail!("missing tools")
    };
    Ok(tools
        .into_iter()
        .filter_map(|mut t| {
            let name = t["name"].as_str()?;
            if !policy::allows(service, name)
                || t["annotations"]["destructiveHint"] == true
                || t["annotations"]["readOnlyHint"] == false
                || !t["inputSchema"].is_object()
            {
                return None;
            }
            t.as_object_mut()?.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "name" | "description" | "inputSchema" | "outputSchema" | "title"
                )
            });
            t["annotations"] = json!({"readOnlyHint":true,"destructiveHint":false});
            Some(t)
        })
        .collect())
}

type Fault = (i32, &'static str);
const UNAVAILABLE: Fault = (-32000, "Host MCP request failed");
const DENIED: Fault = (-32602, "Tool is not available in this sandbox");

impl Endpoint {
    async fn tools(&self) -> Result<&Vec<Value>, Fault> {
        self.tools
            .get_or_try_init(|| async {
                let tools = self
                    .host
                    .request(&json!({"server":self.server.name}))
                    .await?;
                filter_tools(self.server.service, tools)
            })
            .await
            .map_err(|_| UNAVAILABLE)
    }

    async fn dispatch(&self, request: &Value) -> Result<Value, Fault> {
        let info = || json!({"name":"omp-sandbox","version":env!("CARGO_PKG_VERSION")});
        match request["method"].as_str() {
            Some("initialize") => Ok(
                json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":info()}),
            ),
            Some("server/discover") => Ok(
                json!({"supportedVersions":["2026-07-28"],"resultType":"complete","capabilities":{"tools":{}},"_meta":{"io.modelcontextprotocol/serverInfo":info()}}),
            ),
            Some("ping") => Ok(json!({})),
            Some("tools/list") => Ok(json!({"resultType":"complete","tools":self.tools().await?})),
            Some("tools/call") => {
                let params = &request["params"];
                let name = params["name"].as_str().ok_or(DENIED)?;
                if !policy::allows(self.server.service, name)
                    || !self.tools().await?.iter().any(|t| t["name"] == name)
                {
                    return Err(DENIED);
                }
                let mut packet = json!({"server":self.server.name,"name":name});
                packet["args"] = match params.get("arguments") {
                    Some(args) if args.is_object() => args.clone(),
                    None => json!({}),
                    _ => return Err((-32602, "Expected object arguments")),
                };
                let mut answer = self.host.request(&packet).await.map_err(|_| UNAVAILABLE)?;
                let result = answer.as_object_mut().ok_or(UNAVAILABLE)?;
                if result.get("isError") == Some(&Value::Bool(true))
                    || !result.get("content").is_some_and(Value::is_array)
                {
                    return Err(UNAVAILABLE);
                }
                result.retain(|k, _| {
                    matches!(k.as_str(), "content" | "structuredContent" | "isError")
                });
                answer["resultType"] = "complete".into();
                Ok(answer)
            }
            _ => Err((-32601, "Method not available")),
        }
    }

    async fn serve(&self, stream: UnixStream) -> Result<()> {
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        while let Some(mut request) = wire::read(&mut reader).await? {
            ensure!(request["jsonrpc"] == "2.0", "invalid MCP request");
            let Some(id) = request.get_mut("id").map(Value::take) else {
                continue;
            };
            ensure!(id.is_string() || id.is_number(), "invalid request id");
            let result = timeout(DEADLINE, self.dispatch(&request))
                .await
                .unwrap_or(Err(UNAVAILABLE));
            let mut response = json!({"jsonrpc":"2.0","id":id});
            match result {
                Ok(value) => response["result"] = value,
                Err((code, message)) => response["error"] = json!({"code":code,"message":message}),
            }
            timeout(DEADLINE, wire::write(&mut writer, &response)).await??;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn socket_filters_catalog_and_denies_direct_calls() -> Result<()> {
        let tools = filter_tools(
            "github",
            json!([
                {"name":"get_commit","inputSchema":{"type":"object"},"_meta":{"private":true}},
                {"name":"issue_write","inputSchema":{"type":"object"}},
                {"name":"get_label","annotations":{"destructiveHint":true},"inputSchema":{}}
            ]),
        )?;
        let dir = tempfile::tempdir()?;
        let endpoint = Endpoint {
            server: Server {
                name: "default_github".into(),
                service: "github",
                transport: "http",
            },
            host: Arc::new(Host::new(
                Path::new("/bin/false"),
                dir.path(),
                "default_github".into(),
            )),
            tools: OnceCell::new_with(Some(tools)),
        };
        let (client, server) = UnixStream::pair()?;
        let task = tokio::spawn(async move { endpoint.serve(server).await });
        let mut stream = BufReader::new(client);
        wire::write(
            stream.get_mut(),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await?;
        wire::write(
            stream.get_mut(),
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await?;
        let reply = wire::read(&mut stream).await?.unwrap();
        let offered = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0]["name"], "get_commit");
        assert!(offered[0].get("_meta").is_none());
        for (method, name, code) in [
            ("tools/call", "issue_write", -32602),
            ("tools/call", "get_label", -32602),
            ("tools/call", "list_issues", -32602),
            ("tools/call", "jira_get_issue", -32602),
            ("resources/read", "get_commit", -32601),
            ("prompts/get", "get_commit", -32601),
        ] {
            wire::write(stream.get_mut(),&json!({"jsonrpc":"2.0","id":"x","method":method,"params":{"name":name,"server":"jira","arguments":{}}})).await?;
            let reply = wire::read(&mut stream).await?.unwrap();
            assert_eq!(reply["id"], "x");
            assert_eq!(reply["error"]["code"], code);
        }
        drop(stream);
        task.await??;
        Ok(())
    }
}

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::policy;

#[derive(Clone)]
pub(crate) struct Server {
    pub name: String,
    pub service: &'static str,
    pub transport: &'static str,
}

fn contains(list: &Value, name: &str) -> bool {
    list.as_array()
        .is_some_and(|items| items.iter().any(|s| s == name))
}

fn read(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid MCP config: {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(e.into()),
    }
}

fn configured(dir: &Path, allowed: &[String]) -> Result<Vec<Server>> {
    let primary = read(&dir.join("mcp.json"))?;
    let mut entries = BTreeMap::new();
    for config in [&primary, &read(&dir.join(".mcp.json"))?] {
        if let Some(servers) = config["mcpServers"].as_object() {
            for (name, item) in servers {
                let Some(service) = policy::service(name) else {
                    continue;
                };
                let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(name.clone())
                else {
                    continue;
                };
                let entry = slot.insert(None);
                let forced = contains(&primary["enabledServers"], name);
                if contains(&primary["disabledServers"], name)
                    || (!allowed.is_empty() && !allowed.contains(name))
                    || item["disabled"] == true
                    || (!forced
                        && (item["enabled"] == false
                            || (item["platforms"].is_array()
                                && !contains(&item["platforms"], "linux"))))
                {
                    continue;
                }
                let transport = match item["type"].as_str() {
                    Some("stdio") | None if item["command"].is_string() => "stdio",
                    Some("http" | "sse") | None if item["url"].is_string() => "http",
                    _ => continue,
                };
                *entry = Some(Server {
                    name: name.clone(),
                    service,
                    transport,
                });
            }
        }
    }
    Ok(entries.into_values().flatten().collect())
}

pub(crate) fn discover(omp: &Path, allowed: &[String]) -> Result<Vec<Server>> {
    let output = Command::new(omp)
        .current_dir("/")
        .args(["--no-extensions", "config", "path"])
        .stderr(Stdio::null())
        .output()?;
    ensure!(
        output.status.success(),
        "cannot locate host OMP configuration"
    );
    let dir = PathBuf::from(std::str::from_utf8(&output.stdout)?.trim_end());
    ensure!(
        dir.is_absolute(),
        "expected an absolute OMP profile directory"
    );
    configured(&dir, allowed)
}

pub(crate) fn select(servers: Vec<Server>, requested: &[String]) -> Result<Vec<Server>> {
    if requested.is_empty() {
        return Ok(servers);
    }
    let mut selected = BTreeMap::new();
    for name in requested {
        let mut matches = servers.iter().filter(|s| s.service == name);
        let found = servers.iter().find(|s| s.name == *name);
        if found.is_none() && matches.clone().count() > 1 {
            bail!("ambiguous MCP alias {name}; use a name from --list-mcp");
        }
        let server = found.or_else(|| matches.next()).with_context(|| {
            format!("MCP server {name} is unavailable or not allowed; see --list-mcp")
        })?;
        selected.insert(&server.name, server.clone());
    }
    Ok(selected.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_never_enables_a_disabled_or_unapproved_server() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("mcp.json"),
            r#"{"disabledServers":["cq"],"mcpServers":{
          "cq":{"url":"https://example.invalid"},"shellhub":{"command":"unused"},
          "jira-smartx":{"command":"unused"},"outline":{"command":"unused","enabled":false},
          "default_github":{"url":"https://example.invalid"}}}"#,
        )
        .unwrap();
        let list = configured(d.path(), &[]).unwrap();
        assert_eq!(
            list.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["default_github", "jira-smartx"]
        );
        for denied in ["cq", "shellhub", "outline", "unknown"] {
            assert!(select(list.clone(), &[denied.into()]).is_err());
        }
        assert_eq!(
            select(list, &["jira".into()]).unwrap()[0].name,
            "jira-smartx"
        );
        assert_eq!(
            configured(d.path(), &["default_github".into()])
                .unwrap()
                .len(),
            1
        );
    }
}

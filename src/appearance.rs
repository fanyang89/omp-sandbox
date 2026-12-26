use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

// Only presentation settings with scalar values may cross the host boundary.
// In particular, do not forward entire sections, provider settings or paths.
const SETTINGS: &[&str] = &[
    "theme.dark",
    "theme.light",
    "colorBlindMode",
    "statusLine.preset",
    "statusLine.separator",
    "statusLine.contextLine",
    "statusLine.sessionAccent",
    "statusLine.transparent",
    "statusLine.compactThinkingLevel",
    "display.toolActivity",
    "display.shimmer",
    "display.smoothStreaming",
    "tui.colorfulMarkdown",
    "tui.codeFrame",
    "tui.motion",
    "tui.scrollbar",
];

fn select(settings: &Value) -> Value {
    let mut overlay = json!({});
    for &key in SETTINGS {
        let value = &settings[key]["value"];
        match value {
            Value::Bool(_) => {}
            Value::String(s) if !s.is_empty() && !s.contains(['/', '\\']) => {}
            _ => continue,
        }
        if let Some((section, field)) = key.split_once('.') {
            overlay[section][field] = value.clone();
        } else {
            overlay[key] = value.clone();
        }
    }
    overlay
}

#[derive(Default)]
pub(crate) struct Preferences {
    pub appearance: Value,
    pub allowed_servers: Vec<String>,
}

pub(crate) fn load(omp: &Path) -> Result<Preferences> {
    // Let OMP resolve its own profile and config format, outside the project.
    let output = Command::new(omp)
        .current_dir("/")
        .args([
            "--no-extensions",
            "config",
            "list",
            "--scope",
            "global",
            "--json",
        ])
        .stderr(Stdio::null())
        .output()?;
    ensure!(output.status.success(), "OMP config query failed");
    let settings: Value = serde_json::from_slice(&output.stdout)?;
    ensure!(settings.is_object(), "unexpected OMP config format");
    let allowed_servers = match settings["mcp.allowedServers"].get("value") {
        Some(value) => serde_json::from_value(value.clone())?,
        None => Vec::new(),
    };
    Ok(Preferences {
        appearance: select(&settings),
        allowed_servers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_appearance_values_cross_the_boundary() {
        let settings = json!({
            "theme.dark": {"value": "dark", "description": "not a setting"},
            "theme.light": {"value": "/host/theme.json"},
            "colorBlindMode": {"value": false},
            "statusLine.transparent": {"value": true},
            "statusLine.contextLine": {"value": "percentage"},
            "statusLine.segmentOptions": {"value": {"custom": "private"}},
            "display.toolActivity": {"value": "concise"},
            "display.shimmer": {"value": {"nested": "private"}},
            "modelRoles.default": {"value": "other/provider"},
            "startup.setupWizard": {"value": true},
            "tools.approvalMode": {"value": "always-ask"},
            "apiKey": {"value": "private"}
        });
        assert_eq!(
            select(&settings),
            json!({
                "theme": {"dark": "dark"},
                "colorBlindMode": false,
                "statusLine": {"transparent": true, "contextLine": "percentage"},
                "display": {"toolActivity": "concise"}
            })
        );
        assert_eq!(select(&json!({})), json!({}));
    }
}

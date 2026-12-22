//! Cursor (docs/v2/ARCHITECTURE.md §8.2, E5-06).
//!
//! Checked on 2026-12-11 (cursor.com/docs now redirects to docs.grok.com/build/agents-window/,
//! where the product is called Grok Build but the paths stay `.cursor/`):
//! - MCP (`…/mcp`): `.cursor/mcp.json` (project) and `~/.cursor/mcp.json` (user), `mcpServers.<name>
//!   = {type: "stdio", command, args, env}`; `${workspaceFolder}` expands in `command`/`args`.
//! - Hooks (`…/hooks`): `.cursor/hooks.json` (runs from the project root) and `~/.cursor/hooks.json`,
//!   `{"version": 1, "hooks": {"beforeShellExecution": [{"command"}]}}`. Codec:
//!   `aipk-guard::hook::cursor`.
//! - Instructions: Cursor reads `AGENTS.md`; the shared block is enough. No skill file.

use crate::edit::{self, Change, Format};
use crate::{json_mcp, json_mcp_present, Adapter, Install, TwinRef, UserDirs};
use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

/// Events the codec judges: shell commands and MCP tools. `beforeReadFile` is not used: it sends the
/// whole file on every read and cannot ask.
const EVENTS: [&str; 2] = ["beforeShellExecution", "beforeMCPExecution"];

pub struct Cursor;

impl Cursor {
    fn entry(twin: &TwinRef, user: bool) -> Value {
        let pkg = if user {
            twin.pkg.clone()
        } else {
            format!("${{workspaceFolder}}/{}", twin.pkg)
        };
        json!({ "type": "stdio", "command": twin.bin, "args": ["mcp", pkg] })
    }

    fn hook_command(twin: &TwinRef) -> String {
        format!("{} hook cursor --pkg \"{}\"", twin.bin_word(), twin.pkg)
    }

    fn hooks(twin: &TwinRef, path: &Path, install: bool) -> Result<Change> {
        let owns = |v: &Value| {
            v.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| twin.owns_command(c))
        };
        edit::plan(path, Format::Json, |b| {
            edit::json_edit(b, |m| {
                if install {
                    if !m.contains_key("version") {
                        m.insert("version".into(), json!(1));
                    }
                    for event in EVENTS {
                        edit::json_array_upsert(
                            m,
                            &["hooks", event],
                            owns,
                            json!({ "command": Self::hook_command(twin) }),
                        );
                    }
                } else {
                    for event in EVENTS {
                        edit::json_array_remove(m, &["hooks", event], owns);
                    }
                    // the version line we added alone is not worth keeping
                    if !m.contains_key("hooks")
                        && m.len() == 1
                        && m.get("version") == Some(&json!(1))
                    {
                        m.clear();
                    }
                }
            })
        })
    }

    fn plan(twin: &TwinRef, dir: &Path, install: bool, user: bool) -> Result<Vec<Change>> {
        Ok(vec![
            json_mcp(
                twin,
                &dir.join("mcp.json"),
                "mcpServers",
                Self::entry(twin, user),
                install,
            )?,
            Self::hooks(twin, &dir.join("hooks.json"), install)?,
        ])
    }

    fn hooks_present(twin: &TwinRef, path: &Path) -> bool {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| {
                v.get("hooks")?
                    .get("beforeShellExecution")?
                    .as_array()
                    .cloned()
            })
            .is_some_and(|a| {
                a.iter().any(|h| {
                    h.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|c| twin.owns_command(c))
                })
            })
    }
}

impl Adapter for Cursor {
    fn id(&self) -> &'static str {
        "cursor"
    }

    fn detect_project(&self, root: &Path) -> bool {
        [".cursor", ".cursorrules"]
            .iter()
            .any(|p| root.join(p).exists())
    }

    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan(twin, &root.join(".cursor"), true, false)
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan(twin, &root.join(".cursor"), false, false)
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("cursor").or_else(|| d.which("cursor-agent"));
        (d.cursor.is_dir() || bin.is_some()).then(|| Install {
            config_dir: d.cursor.clone(),
            bin,
        })
    }

    fn user_install(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan(twin, &d.cursor, true, true)
    }

    fn user_uninstall(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan(twin, &d.cursor, false, true)
    }

    fn user_state(&self, twin: &TwinRef, d: &UserDirs) -> (bool, bool) {
        (
            json_mcp_present(twin, &d.cursor.join("mcp.json"), "mcpServers"),
            Self::hooks_present(twin, &d.cursor.join("hooks.json")),
        )
    }
}

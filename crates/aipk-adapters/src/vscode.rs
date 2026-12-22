//! VS Code / GitHub Copilot (docs/v2/ARCHITECTURE.md §8.2, E5-09).
//!
//! Checked on 2026-12-11 against code.visualstudio.com/docs/agents/reference/mcp-configuration:
//! the workspace file `.vscode/mcp.json` (`servers.<name> = {type: "stdio", command, args}`,
//! `${workspaceFolder}` expands) — the page calls it the editor-managed file of the deprecated
//! Local harness, and recommends the native destinations: the workspace-root `.mcp.json`
//! (`mcpServers`, the same file the Claude Code adapter writes) and the user file
//! `$COPILOT_HOME/mcp-config.json` (`~/.copilot/mcp-config.json`, `mcpServers`). We write
//! `.vscode/mcp.json` for the project (works in both) and `mcp-config.json` for the user.
//!
//! **No hooks**: Copilot hooks (`.github/hooks/*.json`, `preToolUse`) are documented as not
//! guaranteed to be compatible with Claude Code payloads (agent-customization/hooks), so the
//! guard works softly here, through `check_command` in the skill and the `AGENTS.md` memo, which
//! Copilot reads.

use crate::edit::Change;
use crate::{json_mcp, json_mcp_present, Adapter, Install, TwinRef, UserDirs};
use anyhow::Result;
use serde_json::json;
use std::path::Path;

pub struct VsCode;

impl Adapter for VsCode {
    fn id(&self) -> &'static str {
        "vscode"
    }

    fn detect_project(&self, root: &Path) -> bool {
        root.join(".vscode").is_dir()
    }

    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        let entry = json!({
            "type": "stdio",
            "command": twin.bin,
            "args": ["mcp", format!("${{workspaceFolder}}/{}", twin.pkg)],
        });
        Ok(vec![json_mcp(
            twin,
            &root.join(".vscode/mcp.json"),
            "servers",
            entry,
            true,
        )?])
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Ok(vec![json_mcp(
            twin,
            &root.join(".vscode/mcp.json"),
            "servers",
            json!(null),
            false,
        )?])
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("code");
        (d.copilot.is_dir() || bin.is_some()).then(|| Install {
            config_dir: d.copilot.clone(),
            bin,
        })
    }

    fn user_install(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        let entry = json!({ "type": "stdio", "command": twin.bin, "args": ["mcp", twin.pkg] });
        Ok(vec![json_mcp(
            twin,
            &d.copilot.join("mcp-config.json"),
            "mcpServers",
            entry,
            true,
        )?])
    }

    fn user_uninstall(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Ok(vec![json_mcp(
            twin,
            &d.copilot.join("mcp-config.json"),
            "mcpServers",
            json!(null),
            false,
        )?])
    }

    fn user_state(&self, twin: &TwinRef, d: &UserDirs) -> (bool, bool) {
        (
            json_mcp_present(twin, &d.copilot.join("mcp-config.json"), "mcpServers"),
            false,
        )
    }
}

//! Gemini CLI (docs/v2/ARCHITECTURE.md §8.2, E5-07).
//!
//! Checked on 2026-12-11 against geminicli.com/docs (hooks, hooks/reference, reference/tools):
//! settings in `.gemini/settings.json` (project) and `~/.gemini/settings.json` (user):
//! `mcpServers.<name> = {command, args, cwd}`, `hooks.BeforeTool[] = {matcher, hooks: [{type:
//! "command", command, name}]}` (codec `aipk-guard::hook::gemini`). Instructions: `GEMINI.md`
//! (project root, `~/.gemini/GEMINI.md`) — our block goes there. The site says Gemini CLI was
//! replaced by Antigravity CLI for unpaid and Google One users on 2026-06-18; Antigravity is not
//! covered yet.
//!
//! Paths are relative in a project (`aipk mcp` and `aipk hook` look for the package upwards from
//! the cwd), absolute for the user.

use crate::edit::{self, Change};
use crate::{json_mcp, json_mcp_present, Adapter, Install, TwinRef, UserDirs};
use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

/// Gemini CLI tools the codec judges.
pub const MATCHER: &str = "run_shell_command|read_file|write_file|replace|mcp_.*";

pub struct Gemini;

impl Gemini {
    fn hook_command(twin: &TwinRef) -> String {
        format!("{} hook gemini --pkg \"{}\"", twin.bin_word(), twin.pkg)
    }

    fn owns_group(twin: &TwinRef, v: &Value) -> bool {
        v.get("hooks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|h| h.get("command").and_then(Value::as_str))
            .any(|c| twin.owns_command(c))
    }

    fn settings(twin: &TwinRef, path: &Path, install: bool) -> Result<Vec<Change>> {
        let entry = json!({ "command": twin.bin, "args": ["mcp", twin.pkg] });
        let mcp = json_mcp(twin, path, "mcpServers", entry, install)?;
        // the hooks edit applies on top of the MCP edit of the same file
        let after_mcp = if mcp.is_noop() {
            mcp.before.clone()
        } else {
            mcp.after.clone()
        };
        let hooks = edit::json_edit(after_mcp.as_deref(), |m| {
            let owns = |v: &Value| Self::owns_group(twin, v);
            if install {
                edit::json_array_upsert(
                    m,
                    &["hooks", "BeforeTool"],
                    owns,
                    json!({
                        "matcher": MATCHER,
                        "hooks": [{ "type": "command", "command": Self::hook_command(twin), "name": format!("aipk-{}", twin.id) }]
                    }),
                );
            } else {
                edit::json_array_remove(m, &["hooks", "BeforeTool"], owns);
            }
        })?;
        Ok(vec![Change {
            path: path.to_path_buf(),
            before: mcp.before,
            after: hooks,
        }])
    }

    fn plan(twin: &TwinRef, dir: &Path, memo: &Path, install: bool) -> Result<Vec<Change>> {
        let mut out = Self::settings(twin, &dir.join("settings.json"), install)?;
        out.push(crate::memo_block(twin, memo, install)?);
        Ok(out)
    }
}

impl Adapter for Gemini {
    fn id(&self) -> &'static str {
        "gemini"
    }

    fn detect_project(&self, root: &Path) -> bool {
        [".gemini", "GEMINI.md"]
            .iter()
            .any(|p| root.join(p).exists())
    }

    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan(twin, &root.join(".gemini"), &root.join("GEMINI.md"), true)
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan(twin, &root.join(".gemini"), &root.join("GEMINI.md"), false)
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("gemini");
        (d.gemini.is_dir() || bin.is_some()).then(|| Install {
            config_dir: d.gemini.clone(),
            bin,
        })
    }

    fn user_install(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan(twin, &d.gemini, &d.gemini.join("GEMINI.md"), true)
    }

    fn user_uninstall(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan(twin, &d.gemini, &d.gemini.join("GEMINI.md"), false)
    }

    fn user_state(&self, twin: &TwinRef, d: &UserDirs) -> (bool, bool) {
        let path = d.gemini.join("settings.json");
        let hooks = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("hooks")?.get("BeforeTool")?.as_array().cloned())
            .is_some_and(|a| a.iter().any(|g| Self::owns_group(twin, g)));
        (json_mcp_present(twin, &path, "mcpServers"), hooks)
    }
}

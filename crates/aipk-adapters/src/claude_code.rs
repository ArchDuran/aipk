//! Claude Code (docs/v2/ARCHITECTURE.md §8.2, E5-04).
//!
//! Checked against the official documentation on 2026-12-11:
//! - MCP: <https://code.claude.com/docs/en/mcp> — project `.mcp.json`, `mcpServers.<name>` with
//!   `command`/`args`; no `type` = stdio; `${VAR:-default}` expands in `command`/`args`, and
//!   `${CLAUDE_PROJECT_DIR}` needs a default there. Project servers are approved by the user on
//!   first use (interactive sessions).
//! - Skills: <https://code.claude.com/docs/en/skills> — `.claude/skills/<name>/SKILL.md`, `/<name>`.
//! - Hooks: <https://code.claude.com/docs/en/hooks> — `.claude/settings.json`,
//!   `hooks.<Event>[] = {matcher?, hooks: [{type: "command", command}]}`; `$CLAUDE_PROJECT_DIR`
//!   is set for hook commands.
//! - Instructions: <https://code.claude.com/docs/en/memory> — since v2.1.277 Claude Code reads
//!   `AGENTS.md` itself, but only when there is no `CLAUDE.md`/`.claude/CLAUDE.md`/`CLAUDE.local.md`.
//!   So we do not create `CLAUDE.md`; when one exists and does not import `@AGENTS.md`, our block
//!   goes into it too.
//! - User level (`aipk connect`, same pages): user-scope MCP servers live in `~/.claude.json`
//!   (top-level `mcpServers`, what `claude mcp add --scope user` writes), skills in
//!   `~/.claude/skills/`, hooks in `~/.claude/settings.json`, memo in `~/.claude/CLAUDE.md`;
//!   `$CLAUDE_CONFIG_DIR` moves `~/.claude` (and `.claude.json` into it). Paths are absolute.

use crate::edit::{self, Change, Format};
use crate::{Adapter, Install, TwinRef, UserDirs};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::Path;

/// Tools the guard judges (`aipk-guard::hook::claude_code::decode`).
pub const PRE_TOOL_MATCHER: &str = "Bash|Read|Write|Edit|MultiEdit|NotebookEdit";

pub struct ClaudeCode;

impl ClaudeCode {
    /// `user`: the package path is absolute (connect), not relative to the project (attach).
    fn mcp_entry(twin: &TwinRef, user: bool) -> Value {
        let pkg = if user {
            twin.pkg.clone()
        } else {
            format!("${{CLAUDE_PROJECT_DIR:-.}}/{}", twin.pkg)
        };
        json!({ "command": twin.bin, "args": ["mcp", pkg] })
    }

    fn hook_command(twin: &TwinRef, user: bool) -> String {
        if user {
            format!(
                "{} hook claude-code --pkg \"{}\"",
                twin.bin_word(),
                twin.pkg
            )
        } else {
            format!(
                "{} hook claude-code --pkg \"$CLAUDE_PROJECT_DIR/{}\"",
                twin.bin_word(),
                twin.pkg
            )
        }
    }

    fn hook_group(twin: &TwinRef, matcher: Option<&str>, user: bool) -> Value {
        let mut g =
            json!({ "hooks": [{ "type": "command", "command": Self::hook_command(twin, user) }] });
        if let Some(m) = matcher {
            g = json!({ "matcher": m, "hooks": g["hooks"].clone() });
        }
        g
    }

    /// An MCP entry is ours when its command line runs aipk with this twin (D-019).
    fn owns_server(twin: &TwinRef, v: &Value) -> bool {
        let mut line = v
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        for a in v
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            line.push(' ');
            line.push_str(a.as_str().unwrap_or_default());
        }
        twin.owns_command(&line)
    }

    /// A hook group is ours when one of its commands is ours.
    fn owns_group(twin: &TwinRef, v: &Value) -> bool {
        v.get("hooks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|h| h.get("command").and_then(Value::as_str))
            .any(|c| twin.owns_command(c))
    }

    fn settings(twin: &TwinRef, path: &Path, install: bool, user: bool) -> Result<Change> {
        edit::plan(path, Format::Json, |b| {
            edit::json_edit(b, |m| {
                let owns = |v: &Value| Self::owns_group(twin, v);
                for (event, matcher) in [
                    ("PreToolUse", Some(PRE_TOOL_MATCHER)),
                    ("PreToolUse", Some(crate::MCP_MATCHER)),
                    ("SessionStart", None),
                    ("UserPromptSubmit", None),
                ] {
                    if install {
                        edit::json_array_upsert(
                            m,
                            &["hooks", event],
                            |v| {
                                owns(v)
                                    && crate::is_mcp_group(v)
                                        == (matcher == Some(crate::MCP_MATCHER))
                            },
                            Self::hook_group(twin, matcher, user),
                        );
                    } else {
                        edit::json_array_remove(m, &["hooks", event], owns);
                    }
                }
            })
        })
    }

    fn mcp(twin: &TwinRef, path: &Path, install: bool, user: bool) -> Result<Change> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        edit::plan(path, Format::Json, |b| {
            let mut conflict = None;
            let out = edit::json_edit(b, |m| {
                let owns = |v: &Value| Self::owns_server(twin, v);
                let existing = m.get("mcpServers").and_then(|s| s.get(&twin.id)).cloned();
                if install {
                    match existing {
                        Some(v) if !owns(&v) => conflict = Some(v),
                        _ => edit::json_set(
                            m,
                            &["mcpServers"],
                            &twin.id,
                            Self::mcp_entry(twin, user),
                        ),
                    }
                } else {
                    edit::json_remove(m, &["mcpServers"], &twin.id, owns);
                }
            })?;
            if let Some(v) = conflict {
                bail!(
                    "`{name}` already has a server `{}` that is not aipk's ({v}); rename it or remove it first",
                    twin.id
                );
            }
            Ok(out)
        })
    }

    /// The memo for repositories that have their own `CLAUDE.md` (which hides `AGENTS.md`).
    fn claude_md(twin: &TwinRef, root: &Path, install: bool) -> Result<Option<Change>> {
        let Some(path) = ["CLAUDE.md", ".claude/CLAUDE.md"]
            .iter()
            .map(|p| root.join(p))
            .find(|p| p.exists())
        else {
            return Ok(None);
        };
        let (start, end) = &twin.agents_markers;
        let change = edit::plan(&path, Format::Text, |b| {
            let text = b.unwrap_or("");
            let imports_agents = text.lines().any(|l| l.trim() == "@AGENTS.md");
            if install && !imports_agents {
                edit::block_upsert(b, start, end, &twin.agents_block)
            } else {
                edit::block_remove(b, start, end)
            }
        })?;
        Ok(Some(change))
    }

    fn plan_all(twin: &TwinRef, root: &Path, install: bool) -> Result<Vec<Change>> {
        let mut out = vec![
            Self::mcp(twin, &root.join(".mcp.json"), install, false)?,
            crate::skill(twin, &root.join(".claude/skills"), install)?,
            Self::settings(twin, &root.join(".claude/settings.json"), install, false)?,
        ];
        out.extend(Self::claude_md(twin, root, install)?);
        Ok(out)
    }

    fn plan_user(twin: &TwinRef, d: &UserDirs, install: bool) -> Result<Vec<Change>> {
        Ok(vec![
            Self::mcp(twin, &d.claude_json, install, true)?,
            crate::skill(twin, &d.claude.join("skills"), install)?,
            Self::settings(twin, &d.claude.join("settings.json"), install, true)?,
            crate::memo_block(twin, &d.claude.join("CLAUDE.md"), install)?,
        ])
    }

    fn read_json(p: &Path) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
    }
}

impl Adapter for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn detect_project(&self, root: &Path) -> bool {
        [".claude", "CLAUDE.md", ".mcp.json"]
            .iter()
            .any(|p| root.join(p).exists())
    }

    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan_all(twin, root, true)
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan_all(twin, root, false)
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("claude");
        (d.claude.is_dir() || d.claude_json.is_file() || bin.is_some()).then(|| Install {
            config_dir: d.claude.clone(),
            bin,
        })
    }

    fn user_install(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan_user(twin, d, true)
    }

    fn user_uninstall(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Self::plan_user(twin, d, false)
    }

    fn user_state(&self, twin: &TwinRef, d: &UserDirs) -> (bool, bool) {
        let mcp = Self::read_json(&d.claude_json)
            .and_then(|v| v.get("mcpServers")?.get(&twin.id).cloned())
            .is_some_and(|v| Self::owns_server(twin, &v));
        let hooks = Self::read_json(&d.claude.join("settings.json"))
            .and_then(|v| v.get("hooks")?.get("PreToolUse")?.as_array().cloned())
            .is_some_and(|a| a.iter().any(|g| Self::owns_group(twin, g)));
        (mcp, hooks)
    }
}

#[cfg(test)]
mod tests;

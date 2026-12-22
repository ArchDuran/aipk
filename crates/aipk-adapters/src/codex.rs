//! Codex (docs/v2/ARCHITECTURE.md §8.2, E5-05).
//!
//! Checked against the official documentation on 2026-12-11 (developers.openai.com/codex now
//! redirects to learn.chatgpt.com):
//! - MCP: <https://learn.chatgpt.com/docs/extend/mcp?surface=cli> — `[mcp_servers.<name>]` with
//!   `command`, `args`, `env`, `cwd`; project scope in `.codex/config.toml`, **trusted projects only**.
//! - Skills: <https://learn.chatgpt.com/docs/build-skills> — `.agents/skills/<name>/SKILL.md` from
//!   the cwd up to the repository root; `name` + `description` frontmatter; explicit `$<name>`.
//! - Hooks: <https://learn.chatgpt.com/docs/hooks> — on by default; project `.codex/hooks.json`
//!   (trusted project layers only; each hook is reviewed in `/hooks` and trusted by hash), shape
//!   `{"hooks": {"PreToolUse": [{"matcher", "hooks": [{"type": "command", "command"}]}]}}`;
//!   commands run in the session cwd (no project-dir variable). Codec: `aipk-guard::hook::codex`.
//! - Instructions: Codex reads `AGENTS.md` itself; the shared block is enough.
//!
//! - User level (`aipk connect`): `$CODEX_HOME/config.toml` (`~/.codex` by default), hooks in
//!   `$CODEX_HOME/hooks.json`, skills in `$HOME/.agents/skills`, global memo
//!   `$CODEX_HOME/AGENTS.md`; the package path is absolute there.
//!
//! Paths are relative (`.aipk/<id>.aipk`): `aipk mcp` and `aipk hook` look for a relative package
//! in the cwd and its parents.

use crate::edit::{self, Change, Format};
use crate::{Adapter, Install, TwinRef, UserDirs};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::Path;

/// Tools the Codex codec judges: shell and file edits (`apply_patch`; `Edit`/`Write` are matcher
/// aliases for it).
pub const PRE_TOOL_MATCHER: &str = "Bash|apply_patch|Edit|Write";

pub struct Codex;

impl Codex {
    fn hook_command(twin: &TwinRef) -> String {
        if twin.pkg.contains(char::is_whitespace) {
            format!("{} hook codex --pkg \"{}\"", twin.bin_word(), twin.pkg)
        } else {
            format!("{} hook codex --pkg {}", twin.bin_word(), twin.pkg)
        }
    }

    fn owns_group(twin: &TwinRef, v: &Value) -> bool {
        v.get("hooks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|h| h.get("command").and_then(Value::as_str))
            .any(|c| twin.owns_command(c))
    }

    fn owns_table(twin: &TwinRef, t: &toml_edit::Table) -> bool {
        let mut line = t
            .get("command")
            .and_then(|c| c.as_str())
            .unwrap_or_default()
            .to_string();
        if let Some(a) = t.get("args").and_then(|a| a.as_array()) {
            for x in a.iter().filter_map(|x| x.as_str()) {
                line.push(' ');
                line.push_str(x);
            }
        }
        twin.owns_command(&line)
    }

    fn config(twin: &TwinRef, path: &Path, install: bool) -> Result<Change> {
        edit::plan(path, Format::Toml, |b| {
            edit::toml_edit(b, |doc| {
                let existing = doc
                    .get("mcp_servers")
                    .and_then(|s| s.get(&twin.id))
                    .and_then(|t| t.as_table());
                if install {
                    if let Some(t) = existing {
                        if !Self::owns_table(twin, t) {
                            bail!(
                                "`{}` already has `[mcp_servers.{}]` that is not aipk's; rename it or remove it first",
                                path.display(),
                                twin.id
                            );
                        }
                    }
                    let mut t = toml_edit::Table::new();
                    t["command"] = toml_edit::value(twin.bin.as_str());
                    let mut args = toml_edit::Array::new();
                    args.push("mcp");
                    args.push(twin.pkg.as_str());
                    t["args"] = toml_edit::value(args);
                    edit::toml_set_table(
                        doc,
                        &["mcp_servers", &twin.id],
                        t,
                        &format!("aipk:{}", twin.id),
                    );
                } else {
                    edit::toml_remove_table(doc, &["mcp_servers", &twin.id], |t| {
                        Self::owns_table(twin, t)
                    });
                }
                Ok(())
            })
        })
    }

    fn hooks(twin: &TwinRef, path: &Path, install: bool) -> Result<Change> {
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
                        let mut g = json!({ "hooks": [{ "type": "command", "command": Self::hook_command(twin) }] });
                        if let Some(mt) = matcher {
                            g = json!({ "matcher": mt, "hooks": g["hooks"].clone() });
                        }
                        edit::json_array_upsert(
                            m,
                            &["hooks", event],
                            |v| {
                                owns(v)
                                    && crate::is_mcp_group(v)
                                        == (matcher == Some(crate::MCP_MATCHER))
                            },
                            g,
                        );
                    } else {
                        edit::json_array_remove(m, &["hooks", event], owns);
                    }
                }
            })
        })
    }

    fn plan_all(twin: &TwinRef, root: &Path, install: bool) -> Result<Vec<Change>> {
        Ok(vec![
            Self::config(twin, &root.join(".codex/config.toml"), install)?,
            crate::skill(twin, &root.join(".agents/skills"), install)?,
            Self::hooks(twin, &root.join(".codex/hooks.json"), install)?,
        ])
    }

    fn plan_user(twin: &TwinRef, d: &UserDirs, install: bool) -> Result<Vec<Change>> {
        Ok(vec![
            Self::config(twin, &d.codex.join("config.toml"), install)?,
            crate::skill(twin, &d.home.join(".agents/skills"), install)?,
            Self::hooks(twin, &d.codex.join("hooks.json"), install)?,
            crate::memo_block(twin, &d.codex.join("AGENTS.md"), install)?,
        ])
    }
}

impl Adapter for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn detect_project(&self, root: &Path) -> bool {
        [".codex", ".agents"].iter().any(|p| root.join(p).exists())
    }

    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan_all(twin, root, true)
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Self::plan_all(twin, root, false)
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("codex");
        (d.codex.is_dir() || bin.is_some()).then(|| Install {
            config_dir: d.codex.clone(),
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
        let mcp = std::fs::read_to_string(d.codex.join("config.toml"))
            .ok()
            .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok())
            .and_then(|doc| {
                doc.get("mcp_servers")?
                    .get(&twin.id)?
                    .as_table()
                    .map(|t| Self::owns_table(twin, t))
            })
            .unwrap_or(false);
        let hooks = std::fs::read_to_string(d.codex.join("hooks.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("hooks")?.get("PreToolUse")?.as_array().cloned())
            .is_some_and(|a| a.iter().any(|g| Self::owns_group(twin, g)));
        (mcp, hooks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{apply, tests::Tmp};
    use crate::tests::ivan_ref;

    const CONFIG: &str =
        "# team codex config\nmodel = \"gpt-x\"\n\n[mcp_servers.github]\ncommand = \"gh-mcp\"\n";

    #[test]
    fn codex_gets_mcp_skill_and_hooks_and_loses_them_cleanly() {
        let t = Tmp::new("codex");
        std::fs::create_dir_all(t.path(".git")).unwrap();
        t.write(".codex/config.toml", CONFIG);
        let twin = ivan_ref();
        let plan = Codex.project_files(&twin, &t.0).unwrap();
        apply(&t.0, &plan).unwrap();

        let cfg = t.read(".codex/config.toml").unwrap();
        assert!(cfg.starts_with(CONFIG), "{cfg}");
        let parsed: toml::Table = cfg.parse().unwrap();
        assert_eq!(
            parsed["mcp_servers"]["ivan"]["command"].as_str(),
            Some("aipk")
        );
        assert_eq!(
            parsed["mcp_servers"]["ivan"]["args"],
            toml::Value::Array(vec!["mcp".into(), ".aipk/ivan.aipk".into()])
        );
        let hooks: Value = serde_json::from_str(&t.read(".codex/hooks.json").unwrap()).unwrap();
        assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], PRE_TOOL_MATCHER);
        assert_eq!(
            hooks["hooks"]["PreToolUse"][1]["matcher"],
            crate::MCP_MATCHER
        );
        assert_eq!(
            hooks["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "aipk hook codex --pkg .aipk/ivan.aipk"
        );
        for event in ["SessionStart", "UserPromptSubmit"] {
            assert_eq!(
                hooks["hooks"][event][0]["hooks"][0]["command"],
                "aipk hook codex --pkg .aipk/ivan.aipk"
            );
        }
        assert!(t
            .read(".agents/skills/ivan/SKILL.md")
            .unwrap()
            .starts_with("---\nname: ivan\n"));

        assert!(Codex
            .project_files(&twin, &t.0)
            .unwrap()
            .iter()
            .all(Change::is_noop));

        apply(&t.0, &Codex.project_uninstall(&twin, &t.0).unwrap()).unwrap();
        assert_eq!(t.read(".codex/config.toml").unwrap(), CONFIG);
        assert!(!t.path(".codex/hooks.json").exists());
        assert!(!t.path(".agents").exists());
    }

    #[test]
    fn a_foreign_server_with_our_name_stops_the_install() {
        let t = Tmp::new("codex-conflict");
        t.write(
            ".codex/config.toml",
            "[mcp_servers.ivan]\ncommand = \"ivan-server\"\n",
        );
        let err = Codex.project_files(&ivan_ref(), &t.0).unwrap_err();
        assert!(format!("{err:#}").contains("not aipk's"), "{err:#}");
        // uninstall leaves it alone
        let plan = Codex.project_uninstall(&ivan_ref(), &t.0).unwrap();
        assert!(plan.iter().all(Change::is_noop));
    }
}

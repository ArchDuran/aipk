//! Hermes Agent (docs/v2/ARCHITECTURE.md §8.2, E5-08).
//!
//! Checked on 2026-12-11 against hermesagent.com/docs (formerly hermes-agent.nousresearch.com):
//! - MCP (`user-guide/features/mcp`): only the user file `~/.hermes/config.yaml` (`$HERMES_HOME`),
//!   `mcp_servers.<name> = {command, args, env}`; tools are named `mcp_<server>_<tool>`.
//! - Hooks (`user-guide/features/hooks`, Shell Hooks): `hooks.pre_tool_call: [{matcher, command,
//!   timeout}]` in the same file; each `(event, command)` pair is approved on first use (or
//!   `--accept-hooks`). Codec: `aipk-guard::hook::hermes`.
//! - Skills (`user-guide/features/skills`): `~/.hermes/skills/<name>/SKILL.md`; in a git checkout
//!   also `.hermes/skills/` and `.agents/skills/`, loaded after `hermes skills trust`.
//! - Instructions (`user-guide/features/context-files`): `AGENTS.md` (after `.hermes.md` and
//!   `AGENTS.override.md`); the shared block is enough.
//!
//! So a repository gets only the skill (`attach`); the MCP server and the guard need `connect`.
//! `config.yaml` is the user's file with comments: we insert our lines between marker comments
//! and never re-serialize it; the result is checked with a YAML parser.

use crate::edit::{self, Change, Format};
use crate::{Adapter, Install, TwinRef, UserDirs};
use anyhow::{bail, Result};
use std::path::Path;

/// Hermes tools the codec judges.
pub const MATCHER: &str = "terminal|read_file|write_file|patch|mcp_.*";

pub struct Hermes;

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn markers(twin: &TwinRef, what: &str) -> (String, String) {
    (
        format!("# aipk:{}:{what}:start", twin.id),
        format!("# aipk:{}:{what}:end", twin.id),
    )
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_content(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && !t.starts_with('#')
}

/// The line index of `key:` with the given indentation inside `lines[from..to]`.
fn find_key(lines: &[&str], from: usize, to: usize, key: &str, indent: usize) -> Option<usize> {
    (from..to).find(|&i| {
        let l = lines[i];
        indent_of(l) == indent && l.trim_start().starts_with(&format!("{key}:"))
    })
}

/// End (exclusive) of the block under the key at line `i`: the next content line indented no
/// deeper than the key.
fn block_end(lines: &[&str], i: usize) -> usize {
    let ind = indent_of(lines[i]);
    (i + 1..lines.len())
        .find(|&j| {
            is_content(lines[j])
                && indent_of(lines[j]) <= ind
                && !lines[j].trim_start().starts_with('-')
        })
        .unwrap_or(lines.len())
}

/// The value after `key:` on its own line must be empty (a block follows), not `{}`/`[]`/scalar.
fn check_block_key(line: &str, key: &str) -> Result<()> {
    let rest = line.trim_start()[key.len() + 1..].trim();
    if !(rest.is_empty() || rest.starts_with('#')) {
        bail!("`{key}: {rest}` in config.yaml is written inline; aipk adds itself only to a block `{key}:`");
    }
    Ok(())
}

/// The indentation children of the key at line `i` use (2 when it has none yet).
fn child_indent(lines: &[&str], i: usize) -> usize {
    (i + 1..lines.len())
        .find(|&j| is_content(lines[j]))
        .map(|j| indent_of(lines[j]))
        .filter(|&n| n > indent_of(lines[i]))
        .unwrap_or(indent_of(lines[i]) + 2)
}

fn pad(n: usize, s: &str) -> String {
    format!("{}{s}", " ".repeat(n))
}

/// Removes every line from a start marker to its end marker (inclusive).
fn remove_block(text: &str, start: &str, end: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t == start {
            inside = true;
            continue;
        }
        if inside {
            if t == end {
                inside = false;
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

impl Hermes {
    fn mcp_lines(twin: &TwinRef, ind: usize) -> Vec<String> {
        vec![
            pad(ind, &format!("{}:", twin.id)),
            pad(ind + 2, &format!("command: {}", q(&twin.bin))),
            pad(ind + 2, &format!("args: [\"mcp\", {}]", q(&twin.pkg))),
        ]
    }

    fn hook_command(twin: &TwinRef) -> String {
        format!("{} hook hermes --pkg \"{}\"", twin.bin_word(), twin.pkg)
    }

    fn hook_lines(twin: &TwinRef, ind: usize) -> Vec<String> {
        vec![
            pad(ind, &format!("- matcher: {}", q(MATCHER))),
            pad(
                ind + 2,
                &format!("command: {}", q(&Self::hook_command(twin))),
            ),
            pad(ind + 2, "timeout: 30"),
        ]
    }

    /// Inserts our MCP server and our pre_tool_call hook into `config.yaml` text.
    fn insert(twin: &TwinRef, text: &str) -> Result<String> {
        let (ms, me) = markers(twin, "mcp");
        let (hs, he) = markers(twin, "hook");
        let mut text = remove_block(&remove_block(text, &ms, &me), &hs, &he);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        // MCP server
        {
            let lines: Vec<&str> = text.lines().collect();
            let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
            match find_key(&lines, 0, lines.len(), "mcp_servers", 0) {
                Some(i) => {
                    check_block_key(lines[i], "mcp_servers")?;
                    let ind = child_indent(&lines, i);
                    let mut block = vec![pad(ind, &ms)];
                    block.extend(Self::mcp_lines(twin, ind));
                    block.push(pad(ind, &me));
                    out.splice(i + 1..i + 1, block);
                }
                None => {
                    out.push(ms.clone());
                    out.push("mcp_servers:".into());
                    out.extend(Self::mcp_lines(twin, 2));
                    out.push(me.clone());
                }
            }
            text = out.join("\n") + "\n";
        }
        // hook
        {
            let lines: Vec<&str> = text.lines().collect();
            let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
            match find_key(&lines, 0, lines.len(), "hooks", 0) {
                Some(h) => {
                    check_block_key(lines[h], "hooks")?;
                    let end = block_end(&lines, h);
                    let ci = child_indent(&lines, h);
                    match find_key(&lines, h + 1, end, "pre_tool_call", ci) {
                        Some(p) => {
                            check_block_key(lines[p], "pre_tool_call")?;
                            let li = (p + 1..lines.len())
                                .find(|&j| is_content(lines[j]))
                                .filter(|&j| lines[j].trim_start().starts_with('-'))
                                .map(|j| indent_of(lines[j]))
                                .unwrap_or(ci + 2);
                            let mut block = vec![pad(li, &hs)];
                            block.extend(Self::hook_lines(twin, li));
                            block.push(pad(li, &he));
                            out.splice(p + 1..p + 1, block);
                        }
                        None => {
                            let mut block = vec![pad(ci, &hs), pad(ci, "pre_tool_call:")];
                            block.extend(Self::hook_lines(twin, ci + 2));
                            block.push(pad(ci, &he));
                            out.splice(h + 1..h + 1, block);
                        }
                    }
                }
                None => {
                    out.push(hs.clone());
                    out.push("hooks:".into());
                    out.push("  pre_tool_call:".into());
                    out.extend(Self::hook_lines(twin, 4));
                    out.push(he.clone());
                }
            }
            text = out.join("\n") + "\n";
        }
        Self::check(twin, &text, true)?;
        Ok(text)
    }

    /// Our entries are where Hermes will look for them (or gone, after removal).
    fn check(twin: &TwinRef, text: &str, present: bool) -> Result<()> {
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| {
            anyhow::anyhow!("config.yaml would not parse after the edit ({e}); not changing it")
        })?;
        let (mcp, hook) = Self::state_of(twin, &v);
        if mcp != present || hook != present {
            bail!(
                "could not {} aipk's entries in config.yaml automatically; add by hand:\n{}",
                if present { "add" } else { "remove" },
                Self::snippet(twin)
            );
        }
        Ok(())
    }

    fn state_of(twin: &TwinRef, v: &serde_yaml_ng::Value) -> (bool, bool) {
        let mcp = v
            .get("mcp_servers")
            .and_then(|m| m.get(twin.id.as_str()))
            .and_then(|s| s.get("command"))
            .is_some();
        let hook = v
            .get("hooks")
            .and_then(|h| h.get("pre_tool_call"))
            .and_then(|p| p.as_sequence())
            .is_some_and(|s| {
                s.iter().any(|e| {
                    e.get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(|c| twin.owns_command(c))
                })
            });
        (mcp, hook)
    }

    /// What to paste into `~/.hermes/config.yaml` by hand.
    pub fn snippet(twin: &TwinRef) -> String {
        let mut s = vec!["mcp_servers:".to_string()];
        s.extend(Self::mcp_lines(twin, 2));
        s.push("hooks:".into());
        s.push("  pre_tool_call:".into());
        s.extend(Self::hook_lines(twin, 4));
        s.join("\n") + "\n"
    }

    fn config(twin: &TwinRef, path: &Path, install: bool) -> Result<Change> {
        edit::plan(path, Format::Text, |b| {
            if install {
                return Ok(Some(Self::insert(twin, b.unwrap_or(""))?));
            }
            let Some(text) = b else { return Ok(None) };
            let (ms, me) = markers(twin, "mcp");
            let (hs, he) = markers(twin, "hook");
            let out = remove_block(&remove_block(text, &ms, &me), &hs, &he);
            if out.trim().is_empty() {
                return Ok(None);
            }
            Ok(Some(out))
        })
    }
}

impl Adapter for Hermes {
    fn id(&self) -> &'static str {
        "hermes"
    }

    fn detect_project(&self, root: &Path) -> bool {
        [".hermes", ".hermes.md", "HERMES.md"]
            .iter()
            .any(|p| root.join(p).exists())
    }

    /// Hermes has no project MCP config: a repository gets the skill only.
    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Ok(vec![crate::skill(
            twin,
            &root.join(".hermes/skills"),
            true,
        )?])
    }

    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>> {
        Ok(vec![crate::skill(
            twin,
            &root.join(".hermes/skills"),
            false,
        )?])
    }

    fn detect_user(&self, d: &UserDirs) -> Option<Install> {
        let bin = d.which("hermes");
        (d.hermes.is_dir() || bin.is_some()).then(|| Install {
            config_dir: d.hermes.clone(),
            bin,
        })
    }

    fn user_install(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Ok(vec![
            Self::config(twin, &d.hermes.join("config.yaml"), true)?,
            crate::skill(twin, &d.hermes.join("skills"), true)?,
        ])
    }

    fn user_uninstall(&self, twin: &TwinRef, d: &UserDirs) -> Result<Vec<Change>> {
        Ok(vec![
            Self::config(twin, &d.hermes.join("config.yaml"), false)?,
            crate::skill(twin, &d.hermes.join("skills"), false)?,
        ])
    }

    fn user_state(&self, twin: &TwinRef, d: &UserDirs) -> (bool, bool) {
        std::fs::read_to_string(d.hermes.join("config.yaml"))
            .ok()
            .and_then(|t| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&t).ok())
            .map(|v| Self::state_of(twin, &v))
            .unwrap_or((false, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::ivan_ref;

    fn twin() -> TwinRef {
        let mut t = ivan_ref();
        t.pkg = "/home/u/.aipk/twins/ivan.aipk".into();
        t
    }

    #[test]
    fn inserts_into_existing_blocks_and_removes_byte_for_byte() {
        let original = "# my hermes\nmodel: x\nmcp_servers:\n    fs:\n        command: npx\nhooks:\n  post_tool_call:\n    - command: log.sh\n  pre_tool_call:\n  - matcher: terminal\n    command: mine.sh\napprovals:\n  mode: smart\n";
        let t = twin();
        let after = Hermes::insert(&t, original).unwrap();
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&after).unwrap();
        assert_eq!(Hermes::state_of(&t, &v), (true, true));
        assert_eq!(v["mcp_servers"]["fs"]["command"].as_str(), Some("npx"));
        assert_eq!(v["hooks"]["pre_tool_call"].as_sequence().unwrap().len(), 2);
        assert_eq!(v["approvals"]["mode"].as_str(), Some("smart"));
        assert_eq!(Hermes::insert(&t, &after).unwrap(), after, "idempotent");
        let (ms, me) = markers(&t, "mcp");
        let (hs, he) = markers(&t, "hook");
        assert_eq!(
            remove_block(&remove_block(&after, &ms, &me), &hs, &he),
            original
        );
    }

    #[test]
    fn creates_blocks_in_an_empty_or_missing_file() {
        let t = twin();
        for start in ["", "model: x\n"] {
            let after = Hermes::insert(&t, start).unwrap();
            let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&after).unwrap();
            assert_eq!(Hermes::state_of(&t, &v), (true, true), "{after}");
            let (ms, me) = markers(&t, "mcp");
            let (hs, he) = markers(&t, "hook");
            assert_eq!(
                remove_block(&remove_block(&after, &ms, &me), &hs, &he),
                start
            );
        }
    }

    #[test]
    fn inline_values_are_refused() {
        assert!(Hermes::insert(&twin(), "mcp_servers: {}\n").is_err());
    }
}

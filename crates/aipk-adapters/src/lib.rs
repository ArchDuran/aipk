//! AIPK v2 harness adapters: Claude Code, Codex, Cursor, Gemini CLI, Hermes, Claude Desktop, VS Code, generic
//! (docs/v2/ARCHITECTURE.md §8).
//!
//! An adapter only *plans* file changes ([`edit::Change`]); the caller shows them (`--dry-run`)
//! or applies them with [`edit::apply`]. Each adapter module names the harness documentation it
//! was checked against and the date (§8.1).

pub mod claude_code;
pub mod codex;
pub mod cursor;
pub mod edit;
pub mod gemini;
pub mod hermes;
pub mod vscode;

use aipk_core::instructions;
use aipk_core::runtime::Twin;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub use edit::{Change, Format};

/// A path as harness configs should name it. On Windows hooks run through bash as well as
/// PowerShell, and bash eats backslashes: write `C:/…` and drop the `\\?\` of canonical paths.
pub fn config_path(p: &Path) -> String {
    let s = p.display().to_string();
    if cfg!(windows) {
        windows_config_path(&s)
    } else {
        s
    }
}

fn windows_config_path(s: &str) -> String {
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(s).to_string(),
    };
    s.replace('\\', "/")
}

/// What an adapter needs to know about the twin being connected.
#[derive(Debug, Clone)]
pub struct TwinRef {
    pub id: String,
    pub display_name: String,
    /// The package as the harness config should name it: relative to the project root for
    /// `attach` (`.aipk/ivan.aipk`), absolute for user-level `connect`.
    pub pkg: String,
    /// How the harness runs aipk: `aipk` from PATH in M0, the launcher `.aipk/bin/aipk` in M1.
    pub bin: String,
    /// `SKILL.md` text and the directory name it must live in.
    pub skill_name: String,
    pub skill_md: String,
    /// The `AGENTS.md` block and its markers.
    pub agents_block: String,
    pub agents_markers: (String, String),
}

impl TwinRef {
    pub fn new(twin: &Twin, pkg: impl Into<String>, bin: impl Into<String>) -> TwinRef {
        TwinRef {
            id: twin.id().to_string(),
            display_name: twin.meta.twin.display_name.clone(),
            pkg: pkg.into(),
            bin: bin.into(),
            skill_name: instructions::skill_name(twin.id()),
            skill_md: instructions::skill_md(twin),
            agents_block: instructions::agents_block(twin),
            agents_markers: instructions::agents_markers(twin.id()),
        }
    }

    /// Just enough to find and remove our entries when the package is gone (`detach`).
    pub fn bare(id: &str, pkg: impl Into<String>, bin: impl Into<String>) -> TwinRef {
        TwinRef {
            id: id.to_string(),
            display_name: id.to_string(),
            pkg: pkg.into(),
            bin: bin.into(),
            skill_name: instructions::skill_name(id),
            skill_md: String::new(),
            agents_block: String::new(),
            agents_markers: instructions::agents_markers(id),
        }
    }

    /// `bin` as the first word of a shell command: quoted when the path has spaces.
    pub(crate) fn bin_word(&self) -> String {
        if self.bin.contains(char::is_whitespace) && !self.bin.starts_with('"') {
            format!("\"{}\"", self.bin)
        } else {
            self.bin.clone()
        }
    }

    /// Whether a command line is ours for this twin: it runs aipk and names the package or id.
    /// This is how entries in foreign configs are recognised (D-019).
    pub fn owns_command(&self, command: &str) -> bool {
        command.contains("aipk") && (command.contains(&self.pkg) || mentions_id(command, &self.id))
    }
}

/// `ivan` as a word in a command: `.aipk/ivan.aipk`, `--twin ivan`, not `ivanov`.
pub fn mentions_id(command: &str, id: &str) -> bool {
    command.match_indices(id).any(|(i, _)| {
        let before = command[..i].chars().next_back();
        let after = command[i + id.len()..].chars().next();
        let edge =
            |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
        edge(before) && edge(after)
    })
}

/// Where a harness is installed for the user (E5-11).
#[derive(Debug, Clone)]
pub struct Install {
    pub config_dir: PathBuf,
    /// The harness binary found in PATH, if any.
    pub bin: Option<PathBuf>,
}

/// The user's directories the harnesses read (E5-11). Built from the environment in the CLI and
/// from a temporary directory in tests, so tests never touch the real `~/.claude`.
#[derive(Debug, Clone)]
pub struct UserDirs {
    pub home: PathBuf,
    /// `$CLAUDE_CONFIG_DIR` or `~/.claude`.
    pub claude: PathBuf,
    /// Where the user-scope `.claude.json` lives: `~/.claude.json`, or inside `$CLAUDE_CONFIG_DIR`.
    pub claude_json: PathBuf,
    /// `$CODEX_HOME` or `~/.codex`.
    pub codex: PathBuf,
    /// `~/.cursor`.
    pub cursor: PathBuf,
    /// `~/.gemini`.
    pub gemini: PathBuf,
    /// `$HERMES_HOME` or `~/.hermes`.
    pub hermes: PathBuf,
    /// `$COPILOT_HOME` or `~/.copilot` (VS Code / GitHub Copilot user files).
    pub copilot: PathBuf,
    /// `PATH`, to find harness binaries.
    pub path: Option<std::ffi::OsString>,
}

impl UserDirs {
    pub fn under(home: &Path) -> UserDirs {
        UserDirs {
            home: home.to_path_buf(),
            claude: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            codex: home.join(".codex"),
            cursor: home.join(".cursor"),
            gemini: home.join(".gemini"),
            hermes: home.join(".hermes"),
            copilot: home.join(".copilot"),
            path: None,
        }
    }

    pub fn from_env() -> Result<UserDirs> {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
        let mut d = UserDirs::under(&home);
        if let Some(c) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            d.claude = PathBuf::from(&c);
            d.claude_json = d.claude.join(".claude.json");
        }
        for (var, slot) in [
            ("CODEX_HOME", &mut d.codex),
            ("HERMES_HOME", &mut d.hermes),
            ("COPILOT_HOME", &mut d.copilot),
        ] {
            if let Some(c) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                *slot = PathBuf::from(c);
            }
        }
        d.path = std::env::var_os("PATH");
        Ok(d)
    }

    pub fn which(&self, bin: &str) -> Option<PathBuf> {
        let paths = self.path.as_ref()?;
        std::env::split_paths(paths)
            .flat_map(|d| {
                [
                    d.join(bin),
                    d.join(format!("{bin}.exe")),
                    d.join(format!("{bin}.cmd")),
                ]
            })
            .find(|p| p.is_file())
    }
}

/// One harness (§8.1). Codecs for hooks live in `aipk-guard::hook`; the adapter writes the config
/// that calls `aipk hook <id>`.
pub trait Adapter {
    /// `claude-code`, `codex`, …
    fn id(&self) -> &'static str;
    /// Traces of the harness in a repository (`.claude/`, `.codex/`…), for `--targets auto`.
    fn detect_project(&self, root: &Path) -> bool;
    /// Whether the harness is installed for this user: its config directory or its binary.
    fn detect_user(&self, _dirs: &UserDirs) -> Option<Install> {
        None
    }
    /// Files to create or merge in a repository for `attach`.
    fn project_files(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>>;
    /// Undo [`Adapter::project_files`] for `detach`: only our entries go.
    fn project_uninstall(&self, twin: &TwinRef, root: &Path) -> Result<Vec<Change>>;
    /// User-level install for `connect` (E5-11): `twin.pkg` is an absolute path.
    fn user_install(&self, _twin: &TwinRef, _dirs: &UserDirs) -> Result<Vec<Change>> {
        anyhow::bail!("{}: user-level install is not supported", self.id())
    }
    /// Undo [`Adapter::user_install`].
    fn user_uninstall(&self, _twin: &TwinRef, _dirs: &UserDirs) -> Result<Vec<Change>> {
        anyhow::bail!("{}: user-level uninstall is not supported", self.id())
    }
    /// Which of our entries are present for the user: `(mcp, hooks)`, for `aipk status`.
    fn user_state(&self, _twin: &TwinRef, _dirs: &UserDirs) -> (bool, bool) {
        (false, false)
    }
}

/// Plans `<skills_dir>/<skill_name>/SKILL.md`: the whole file is ours; someone else's skill with
/// the same name stops the install (and the uninstall) instead of being overwritten.
pub fn skill(twin: &TwinRef, skills_dir: &Path, install: bool) -> Result<Change> {
    let path = skills_dir.join(&twin.skill_name).join("SKILL.md");
    let marker = format!("aipk-twin: \"{}\"", twin.id);
    edit::plan(&path, Format::Text, |b| {
        if let Some(text) = b {
            if !text.contains(&marker) {
                anyhow::bail!(
                    "{} is someone else's skill; aipk will not overwrite it",
                    path.display()
                );
            }
        }
        Ok(install.then(|| twin.skill_md.clone()))
    })
}

/// Every adapter, in the order `attach` runs them.
pub fn all() -> Vec<Box<dyn Adapter>> {
    vec![
        Box::new(claude_code::ClaudeCode),
        Box::new(codex::Codex),
        Box::new(cursor::Cursor),
        Box::new(gemini::Gemini),
        Box::new(hermes::Hermes),
        Box::new(vscode::VsCode),
    ]
}

/// Hook matcher for the tools of every MCP server (Claude Code and Codex name them
/// `mcp__<server>__<tool>`). A group of its own: `.` turns a Claude Code matcher into an unanchored
/// regex, while the list of built-in tools must stay an exact list.
pub const MCP_MATCHER: &str = "mcp__.*";

/// Whether a hook group is the one for MCP tools.
pub(crate) fn is_mcp_group(v: &serde_json::Value) -> bool {
    v.get("matcher").and_then(|m| m.as_str()) == Some(MCP_MATCHER)
}

/// A command line from a JSON MCP entry (`command` + `args`), to recognise our entries.
pub fn json_command_line(v: &serde_json::Value) -> String {
    let mut line = v
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    for a in v
        .get("args")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        line.push(' ');
        line.push_str(a.as_str().unwrap_or_default());
    }
    line
}

/// Plans our server in a JSON MCP config: `<servers_key>.<id> = entry`. A foreign server with our
/// name stops the install.
pub fn json_mcp(
    twin: &TwinRef,
    path: &Path,
    servers_key: &str,
    entry: serde_json::Value,
    install: bool,
) -> Result<Change> {
    let owns = |v: &serde_json::Value| twin.owns_command(&json_command_line(v));
    edit::plan(path, Format::Json, |b| {
        let mut conflict = None;
        let out = edit::json_edit(b, |m| {
            let existing = m.get(servers_key).and_then(|s| s.get(&twin.id)).cloned();
            if install {
                match existing {
                    Some(v) if !owns(&v) => conflict = Some(v),
                    _ => edit::json_set(m, &[servers_key], &twin.id, entry),
                }
            } else {
                edit::json_remove(m, &[servers_key], &twin.id, owns);
            }
        })?;
        if let Some(v) = conflict {
            anyhow::bail!(
                "{} already has a server `{}` that is not aipk's ({v}); rename it or remove it first",
                path.display(),
                twin.id
            );
        }
        Ok(out)
    })
}

/// Whether our server is present in a JSON MCP config.
pub fn json_mcp_present(twin: &TwinRef, path: &Path, servers_key: &str) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get(servers_key)?.get(&twin.id).cloned())
        .is_some_and(|v| twin.owns_command(&json_command_line(&v)))
}

/// Harnesses a repository without traces of any harness gets (`--targets auto`).
pub const DEFAULT_TARGETS: &[&str] = &["claude-code", "codex"];

/// Adapters by id (`claude-code,codex`), `all`, or `auto` (those with traces in the repository;
/// [`DEFAULT_TARGETS`] when there are none).
pub fn select(spec: &str, root: &Path) -> Result<Vec<Box<dyn Adapter>>> {
    let every = all();
    match spec {
        "all" => Ok(every),
        "auto" => {
            let found: Vec<_> = all()
                .into_iter()
                .filter(|a| a.detect_project(root))
                .collect();
            Ok(if found.is_empty() {
                every
                    .into_iter()
                    .filter(|a| DEFAULT_TARGETS.contains(&a.id()))
                    .collect()
            } else {
                found
            })
        }
        list => {
            let mut out = Vec::new();
            for id in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let Some(a) = all().into_iter().find(|a| a.id() == id) else {
                    let known: Vec<&str> = every.iter().map(|a| a.id()).collect();
                    anyhow::bail!("unknown target `{id}` (supported: {})", known.join(", "));
                };
                out.push(a);
            }
            Ok(out)
        }
    }
}

/// The `.gitattributes` lines for a package: binary, or Git LFS.
pub fn gitattributes(twin: &TwinRef, root: &Path, install: bool, lfs: bool) -> Result<Change> {
    let start = format!("# aipk:{}:start", twin.id);
    let end = format!("# aipk:{}:end", twin.id);
    let attrs = if lfs {
        "filter=lfs diff=lfs merge=lfs -text"
    } else {
        "binary"
    };
    let block = format!("{start}\n{} {attrs}\n{end}\n", twin.pkg);
    edit::plan(&root.join(".gitattributes"), Format::Text, |b| {
        if install {
            edit::block_upsert(b, &start, &end, &block)
        } else {
            edit::block_remove(b, &start, &end)
        }
    })
}

/// Plans our block in a memo file at an explicit path (user-level `CLAUDE.md`, Codex's global
/// `AGENTS.md`).
pub fn memo_block(twin: &TwinRef, path: &Path, install: bool) -> Result<Change> {
    let (start, end) = &twin.agents_markers;
    edit::plan(path, Format::Text, |before| {
        if install {
            edit::block_upsert(before, start, end, &twin.agents_block)
        } else {
            edit::block_remove(before, start, end)
        }
    })
}

/// Plans the shared `AGENTS.md` block. Several harnesses read it: `attach` plans it once, not
/// per adapter.
pub fn agents_md(twin: &TwinRef, root: &Path, install: bool) -> Result<Change> {
    let (start, end) = &twin.agents_markers;
    edit::plan(&root.join("AGENTS.md"), Format::Text, |before| {
        if install {
            edit::block_upsert(before, start, end, &twin.agents_block)
        } else {
            edit::block_remove(before, start, end)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture twin as `attach` would reference it.
    pub(crate) fn ivan_ref() -> TwinRef {
        use std::sync::OnceLock;
        static T: OnceLock<TwinRef> = OnceLock::new();
        T.get_or_init(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
            let r = aipk_core::build::build(
                &root,
                &aipk_core::build::BuildOptions {
                    no_consent: true,
                    write_lock: false,
                    created_at: 0,
                    ..Default::default()
                },
            )
            .unwrap();
            let twin =
                Twin::from_package(&aipk_core::package::read_bytes(&r.bytes).unwrap()).unwrap();
            TwinRef::new(&twin, ".aipk/ivan.aipk", "aipk")
        })
        .clone()
    }

    /// `connect` (E5-11): user-level files of both harnesses next to the user's own settings;
    /// a second connect plans nothing; disconnect restores every file byte for byte.
    #[test]
    fn user_level_connect_and_disconnect_are_clean() {
        use crate::edit::{apply, tests::Tmp};
        let t = Tmp::new("user");
        let claude_json = "{\n  \"numStartups\": 41,\n  \"mcpServers\": {\n    \"github\": { \"command\": \"gh-mcp\" }\n  },\n  \"projects\": {}\n}\n";
        t.write(".claude.json", claude_json);
        t.write(".claude/settings.json", "{\n  \"model\": \"opus\"\n}\n");
        t.write(
            ".claude/CLAUDE.md",
            "# My rules\n\nAlways answer in Russian.\n",
        );
        t.write(
            ".codex/config.toml",
            "# mine\nmodel = \"gpt-5\"\n\n[mcp_servers.docs]\ncommand = \"docs-mcp\"\n",
        );
        t.write(
            ".cursor/mcp.json",
            "{\n  \"mcpServers\": {\n    \"linear\": { \"command\": \"linear-mcp\" }\n  }\n}\n",
        );
        t.write(
            ".cursor/hooks.json",
            "{\n  \"version\": 1,\n  \"hooks\": {\n    \"afterFileEdit\": [{ \"command\": \"fmt.sh\" }]\n  }\n}\n",
        );
        t.write(".gemini/settings.json", "{\n  \"theme\": \"dark\"\n}\n");
        t.write(
            ".hermes/config.yaml",
            "# my hermes\nmodel: x\nmcp_servers:\n  fs:\n    command: npx\n",
        );
        // an empty `"mcpServers": {}` would not come back after disconnect (empty containers are
        // pruned); a real file has servers in it
        t.write(
            ".copilot/mcp-config.json",
            "{\n  \"mcpServers\": {\n    \"jira\": { \"command\": \"jira-mcp\" }\n  }\n}\n",
        );
        let before: Vec<(String, Option<String>)> = [
            ".claude.json",
            ".claude/settings.json",
            ".claude/CLAUDE.md",
            ".codex/config.toml",
            ".cursor/mcp.json",
            ".cursor/hooks.json",
            ".gemini/settings.json",
            ".hermes/config.yaml",
            ".copilot/mcp-config.json",
        ]
        .iter()
        .map(|p| (p.to_string(), t.read(p)))
        .collect();
        let dirs = UserDirs::under(&t.0);
        let mut twin = ivan_ref();
        twin.pkg = config_path(&t.0.join(".aipk/twins/ivan.aipk"));

        for a in all() {
            assert!(a.detect_user(&dirs).is_some(), "{}", a.id());
            assert_eq!(a.user_state(&twin, &dirs), (false, false));
            let plan = a.user_install(&twin, &dirs).unwrap();
            apply(&t.0, &plan).unwrap();
            let hooks = a.id() != "vscode";
            assert_eq!(a.user_state(&twin, &dirs), (true, hooks), "{}", a.id());
            let again = a.user_install(&twin, &dirs).unwrap();
            assert!(
                again.iter().all(|c| c.is_noop()),
                "{}: not idempotent",
                a.id()
            );
        }
        let cj: serde_json::Value = serde_json::from_str(&t.read(".claude.json").unwrap()).unwrap();
        assert_eq!(cj["mcpServers"]["github"]["command"], "gh-mcp");
        assert_eq!(cj["mcpServers"]["ivan"]["args"][1], twin.pkg.as_str());
        assert_eq!(cj["numStartups"], 41);
        let hook = t.read(".claude/settings.json").unwrap();
        assert!(
            hook.contains(&format!("--pkg \\\"{}\\\"", twin.pkg)),
            "{hook}"
        );
        assert!(t.read(".claude/skills/ivan/SKILL.md").is_some());
        assert!(t
            .read(".claude/CLAUDE.md")
            .unwrap()
            .starts_with("# My rules"));
        let codex = t.read(".codex/config.toml").unwrap();
        assert!(codex.contains("[mcp_servers.docs]") && codex.contains("[mcp_servers.ivan]"));
        assert!(t.read(".agents/skills/ivan/SKILL.md").is_some());
        assert!(t.read(".codex/AGENTS.md").is_some());

        for a in all() {
            let plan = a.user_uninstall(&twin, &dirs).unwrap();
            apply(&t.0, &plan).unwrap();
            assert_eq!(a.user_state(&twin, &dirs), (false, false));
        }
        for (p, text) in before {
            assert_eq!(t.read(&p), text, "{p}");
        }
        for gone in [
            ".claude/skills",
            ".agents",
            ".codex/hooks.json",
            ".codex/AGENTS.md",
        ] {
            assert!(!t.path(gone).exists(), "{gone} left behind");
        }
    }

    #[test]
    fn windows_paths_survive_bash() {
        for (from, to) in [
            (r"\\?\C:\Users\a b\aipk.exe", "C:/Users/a b/aipk.exe"),
            (r"C:\repo\.aipk/x.aipk", "C:/repo/.aipk/x.aipk"),
            (r"\\?\UNC\srv\share\x", "//srv/share/x"),
        ] {
            assert_eq!(windows_config_path(from), to);
        }
    }

    #[test]
    fn a_binary_path_with_spaces_is_quoted_in_hooks() {
        let mut twin = ivan_ref();
        assert_eq!(twin.bin_word(), "aipk");
        twin.bin = "/opt/my tools/aipk".into();
        assert_eq!(twin.bin_word(), "\"/opt/my tools/aipk\"");
    }

    #[test]
    fn ids_are_words_in_commands() {
        assert!(mentions_id("aipk mcp .aipk/ivan.aipk", "ivan"));
        assert!(mentions_id("aipk hook claude-code --twin ivan", "ivan"));
        assert!(!mentions_id("aipk mcp .aipk/ivanov.aipk", "ivan"));
        assert!(!mentions_id("aipk mcp sre_ivan", "ivan"));
    }
}

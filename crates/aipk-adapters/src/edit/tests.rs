use super::*;
use serde_json::json;

/// A temporary directory removed on drop.
pub(crate) struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(tag: &str) -> Tmp {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "aipk-adapters-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
    pub fn write(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    pub fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.path(rel)).ok()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ours(v: &Value) -> bool {
    v.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains("aipk"))
}

fn install_mcp(path: &Path) -> Change {
    plan(path, Format::Json, |b| {
        json_edit(b, |m| {
            json_set(
                m,
                &["mcpServers"],
                "ivan",
                json!({"command": "aipk", "args": ["mcp", ".aipk/ivan.aipk"]}),
            )
        })
    })
    .unwrap()
}

fn uninstall_mcp(path: &Path) -> Change {
    plan(path, Format::Json, |b| {
        json_edit(b, |m| json_remove(m, &["mcpServers"], "ivan", ours))
    })
    .unwrap()
}

/// Odd formatting on purpose: 4-space indent, keys out of alphabetical order, no final newline.
const FOREIGN: &str = "{\n    \"zeta\": 1,\n    \"mcpServers\": {\n        \"github\": {\"command\": \"gh-mcp\"}\n    },\n    \"alpha\": [1, 2]\n}";

#[test]
fn json_merge_keeps_foreign_settings_order_and_indent() {
    let t = Tmp::new("json");
    t.write(".mcp.json", FOREIGN);
    let c = install_mcp(&t.path(".mcp.json"));
    let after = c.after.clone().unwrap();
    let v: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(v["mcpServers"]["github"]["command"], "gh-mcp");
    assert_eq!(v["alpha"], json!([1, 2]));
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["zeta", "mcpServers", "alpha"], "order kept");
    let servers: Vec<&String> = v["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(servers, ["github", "ivan"]);
    assert!(after.contains("\n    \"zeta\""), "indent kept:\n{after}");
}

#[test]
fn json_install_is_idempotent_and_uninstall_restores_bytes() {
    let t = Tmp::new("json-rt");
    let p = t.path(".mcp.json");
    t.write(".mcp.json", FOREIGN);
    apply(&t.0, &[install_mcp(&p)]).unwrap();
    assert!(t.read(".mcp.json.aipk-bak").is_some(), "backup made");
    assert!(install_mcp(&p).is_noop(), "second install changes nothing");
    apply(&t.0, &[uninstall_mcp(&p)]).unwrap();
    assert_eq!(t.read(".mcp.json").unwrap(), FOREIGN, "byte for byte");
    assert!(t.read(".mcp.json.aipk-bak").is_none(), "backup cleaned up");
    assert!(uninstall_mcp(&p).is_noop());
}

#[test]
fn json_uninstall_keeps_later_foreign_edits() {
    let t = Tmp::new("json-edit");
    let p = t.path(".mcp.json");
    t.write(".mcp.json", FOREIGN);
    apply(&t.0, &[install_mcp(&p)]).unwrap();
    // the user adds a server after us
    let mut v: Value = serde_json::from_str(&t.read(".mcp.json").unwrap()).unwrap();
    v["mcpServers"]["jira"] = json!({"command": "jira-mcp"});
    t.write(".mcp.json", &serde_json::to_string_pretty(&v).unwrap());
    apply(&t.0, &[uninstall_mcp(&p)]).unwrap();
    let v: Value = serde_json::from_str(&t.read(".mcp.json").unwrap()).unwrap();
    assert!(v["mcpServers"].get("ivan").is_none());
    assert_eq!(v["mcpServers"]["jira"]["command"], "jira-mcp");
    assert_eq!(v["mcpServers"]["github"]["command"], "gh-mcp");
}

#[test]
fn a_file_we_created_goes_away_with_its_empty_dirs() {
    let t = Tmp::new("json-new");
    let p = t.path(".claude/skills/ivan/conf.json");
    apply(&t.0, &[install_mcp(&p)]).unwrap();
    assert!(t.read(".claude/skills/ivan/conf.json").is_some());
    assert!(
        t.read(".claude/skills/ivan/conf.json.aipk-bak").is_none(),
        "nothing to back up"
    );
    t.write(".claude/settings.json", "{}\n"); // a foreign file keeps `.claude`
    apply(&t.0, &[uninstall_mcp(&p)]).unwrap();
    assert!(!t.path(".claude/skills").exists(), "our empty dirs removed");
    assert!(t.path(".claude/settings.json").exists());
}

#[test]
fn a_foreign_entry_with_our_name_is_not_removed() {
    let t = Tmp::new("json-name");
    let p = t.path(".mcp.json");
    let theirs = "{\n  \"mcpServers\": {\n    \"ivan\": {\n      \"command\": \"something-else\"\n    }\n  }\n}\n";
    t.write(".mcp.json", theirs);
    assert!(uninstall_mcp(&p).is_noop());
}

#[test]
fn json_arrays_keep_foreign_items() {
    let hook =
        |cmd: &str| json!({"matcher": "Bash", "hooks": [{"type": "command", "command": cmd}]});
    let is_ours = |v: &Value| {
        v["hooks"].as_array().is_some_and(|a| {
            a.iter()
                .any(|h| h["command"].as_str().is_some_and(|c| c.contains("aipk")))
        })
    };
    let start = json!({"hooks": {"PreToolUse": [hook("lint.sh")]}}).to_string();
    let a = json_edit(Some(&start), |m| {
        json_array_upsert(
            m,
            &["hooks", "PreToolUse"],
            is_ours,
            hook("aipk hook claude-code"),
        )
    })
    .unwrap()
    .unwrap();
    let b = json_edit(Some(&a), |m| {
        json_array_upsert(
            m,
            &["hooks", "PreToolUse"],
            is_ours,
            hook("aipk hook claude-code --v2"),
        )
    })
    .unwrap()
    .unwrap();
    let v: Value = serde_json::from_str(&b).unwrap();
    let arr = v["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(arr.len(), 2, "updated in place, not duplicated");
    assert_eq!(arr[0]["hooks"][0]["command"], "lint.sh");
    assert_eq!(arr[1]["hooks"][0]["command"], "aipk hook claude-code --v2");
    let c = json_edit(Some(&b), |m| {
        json_array_remove(m, &["hooks", "PreToolUse"], is_ours)
    })
    .unwrap()
    .unwrap();
    let v: Value = serde_json::from_str(&c).unwrap();
    assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
    // only ours → everything pruned → no file
    let only = json_edit(None, |m| {
        json_array_upsert(m, &["hooks", "PreToolUse"], is_ours, hook("aipk hook"))
    })
    .unwrap();
    let gone = json_edit(only.as_deref(), |m| {
        json_array_remove(m, &["hooks", "PreToolUse"], is_ours)
    })
    .unwrap();
    assert_eq!(gone, None);
}

const CODEX: &str = "# my codex config\nmodel = \"gpt-x\"  # keep this comment\n\n[mcp_servers.github]\ncommand = \"gh-mcp\"\n";

fn toml_install(path: &Path) -> Change {
    plan(path, Format::Toml, |b| {
        toml_edit(b, |doc| {
            let mut t = toml_edit::Table::new();
            t["command"] = toml_edit::value("aipk");
            let mut args = toml_edit::Array::new();
            args.push("mcp");
            args.push(".aipk/ivan.aipk");
            t["args"] = toml_edit::value(args);
            toml_set_table(doc, &["mcp_servers", "ivan"], t, "aipk:ivan");
            Ok(())
        })
    })
    .unwrap()
}

fn toml_uninstall(path: &Path) -> Change {
    plan(path, Format::Toml, |b| {
        toml_edit(b, |doc| {
            toml_remove_table(doc, &["mcp_servers", "ivan"], |t| {
                t.get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("aipk"))
            });
            Ok(())
        })
    })
    .unwrap()
}

#[test]
fn toml_keeps_comments_and_round_trips() {
    let t = Tmp::new("toml");
    let p = t.path(".codex/config.toml");
    t.write(".codex/config.toml", CODEX);
    let c = toml_install(&p);
    let after = c.after.clone().unwrap();
    assert!(after.starts_with(CODEX), "foreign part untouched:\n{after}");
    assert!(after.contains("# aipk:ivan\n[mcp_servers.ivan]"), "{after}");
    apply(&t.0, &[c]).unwrap();
    assert!(toml_install(&p).is_noop());
    apply(&t.0, &[toml_uninstall(&p)]).unwrap();
    assert_eq!(t.read(".codex/config.toml").unwrap(), CODEX);
    // created from nothing → removed to nothing
    let q = t.path("new/config.toml");
    apply(&t.0, &[toml_install(&q)]).unwrap();
    assert!(t
        .read("new/config.toml")
        .unwrap()
        .starts_with("# aipk:ivan\n[mcp_servers.ivan]"));
    apply(&t.0, &[toml_uninstall(&q)]).unwrap();
    assert!(!q.exists());
}

#[test]
fn blocks_upsert_in_place_and_remove_cleanly() {
    let (s, e) = ("<!-- aipk:ivan:start -->", "<!-- aipk:ivan:end -->");
    let block = |x: &str| format!("{s}\n{x}\n{e}\n");
    let text = "# Agents\n\nBuild with make.\n";
    let a = block_upsert(Some(text), s, e, &block("v1"))
        .unwrap()
        .unwrap();
    assert_eq!(a, format!("{text}\n{}", block("v1")));
    let mut edited = a.replace("Build with make.", "Build with just.");
    edited.push_str("\n## Later section\n");
    let b = block_upsert(Some(&edited), s, e, &block("v2"))
        .unwrap()
        .unwrap();
    assert!(
        b.contains("v2") && !b.contains("v1") && b.ends_with("## Later section\n"),
        "{b}"
    );
    let back = block_remove(Some(&a), s, e).unwrap().unwrap();
    assert_eq!(back, text, "byte for byte");
    assert_eq!(
        block_remove(Some(&block("v1")), s, e).unwrap(),
        None,
        "only ours → no file"
    );
    assert!(block_upsert(Some(&format!("{s}\nbroken")), s, e, "x").is_err());
}

#[test]
fn apply_refuses_files_changed_after_planning() {
    let t = Tmp::new("race");
    let p = t.path(".mcp.json");
    t.write(".mcp.json", FOREIGN);
    let c = install_mcp(&p);
    t.write(".mcp.json", "{}\n");
    let err = apply(&t.0, &[c]).unwrap_err().to_string();
    assert!(err.contains("changed since"), "{err}");
    assert_eq!(t.read(".mcp.json").unwrap(), "{}\n");
    assert!(t.read(".mcp.json.aipk-bak").is_none());
}

#[test]
fn broken_json_is_an_error_not_an_overwrite() {
    let t = Tmp::new("broken");
    t.write(".mcp.json", "{ not json");
    let r = plan(&t.path(".mcp.json"), Format::Json, |b| {
        json_edit(b, |m| json_set(m, &[], "x", json!(1)))
    });
    assert!(r.is_err());
    assert_eq!(t.read(".mcp.json").unwrap(), "{ not json");
}

#[test]
fn dry_run_diff_shows_our_lines() {
    let t = Tmp::new("diff");
    t.write(".mcp.json", FOREIGN);
    let c = install_mcp(&t.path(".mcp.json"));
    let d = c.diff(&t.0);
    assert!(d.starts_with("--- a/.mcp.json\n+++ b/.mcp.json\n"), "{d}");
    assert!(d.contains("+        \"ivan\": {"), "{d}");
    let new = install_mcp(&t.path("x/new.json")).diff(&t.0);
    assert!(
        new.starts_with("--- /dev/null\n+++ b/x/new.json\n"),
        "{new}"
    );
}

#[test]
fn backups_hide_inside_git() {
    let t = Tmp::new("gitbak");
    std::fs::create_dir_all(t.path(".git")).unwrap();
    let p = t.path("sub/.mcp.json");
    t.write("sub/.mcp.json", FOREIGN);
    assert_eq!(
        backup_path(&p),
        t.path(".git/aipk-bak/sub/.mcp.json.aipk-bak")
    );
    apply(&t.0, &[install_mcp(&p)]).unwrap();
    assert_eq!(
        t.read(".git/aipk-bak/sub/.mcp.json.aipk-bak").unwrap(),
        FOREIGN
    );
    assert!(
        t.read("sub/.mcp.json.aipk-bak").is_none(),
        "nothing next to the file"
    );
    apply(&t.0, &[uninstall_mcp(&p)]).unwrap();
    assert_eq!(t.read("sub/.mcp.json").unwrap(), FOREIGN);
    assert!(t.read(".git/aipk-bak/sub/.mcp.json.aipk-bak").is_none());
}

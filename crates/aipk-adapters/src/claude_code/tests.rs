use super::*;
use crate::edit::{apply, tests::Tmp};
use crate::tests::ivan_ref;

fn names(changes: &[Change], root: &Path) -> Vec<String> {
    changes
        .iter()
        .filter(|c| !c.is_noop())
        .map(|c| c.path.strip_prefix(root).unwrap().display().to_string())
        .collect()
}

fn files(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn fresh_repo_gets_mcp_skill_and_hooks_and_loses_them_cleanly() {
    let t = Tmp::new("cc-fresh");
    let twin = ivan_ref();
    let plan = ClaudeCode.project_files(&twin, &t.0).unwrap();
    assert_eq!(
        names(&plan, &t.0),
        [
            ".mcp.json",
            ".claude/skills/ivan/SKILL.md",
            ".claude/settings.json"
        ]
    );
    apply(&t.0, &plan).unwrap();

    let mcp: Value = serde_json::from_str(&t.read(".mcp.json").unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["ivan"]["command"], "aipk");
    assert_eq!(
        mcp["mcpServers"]["ivan"]["args"],
        json!(["mcp", "${CLAUDE_PROJECT_DIR:-.}/.aipk/ivan.aipk"])
    );
    let s: Value = serde_json::from_str(&t.read(".claude/settings.json").unwrap()).unwrap();
    assert_eq!(s["hooks"]["PreToolUse"][0]["matcher"], PRE_TOOL_MATCHER);
    // MCP tools have a group of their own with the same command
    assert_eq!(s["hooks"]["PreToolUse"][1]["matcher"], crate::MCP_MATCHER);
    assert_eq!(
        s["hooks"]["PreToolUse"][1]["hooks"],
        s["hooks"]["PreToolUse"][0]["hooks"]
    );
    let cmd = s["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert_eq!(
        cmd,
        "aipk hook claude-code --pkg \"$CLAUDE_PROJECT_DIR/.aipk/ivan.aipk\""
    );
    assert!(s["hooks"]["SessionStart"][0].get("matcher").is_none());
    assert!(s["hooks"]["UserPromptSubmit"][0].get("matcher").is_none());
    assert!(t
        .read(".claude/skills/ivan/SKILL.md")
        .unwrap()
        .starts_with("---\nname: ivan\n"));

    let again = ClaudeCode.project_files(&twin, &t.0).unwrap();
    assert!(names(&again, &t.0).is_empty(), "idempotent");

    apply(&t.0, &ClaudeCode.project_uninstall(&twin, &t.0).unwrap()).unwrap();
    assert!(files(&t.0).is_empty(), "nothing left: {:?}", files(&t.0));
}

const SETTINGS: &str = r#"{
  "permissions": {
    "allow": ["Bash(npm test)"]
  },
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": "./scripts/lint-hook.sh" }]
      }
    ]
  }
}
"#;
const MCP: &str = "{\"mcpServers\":{\"github\":{\"command\":\"gh-mcp\"}}}\n";
const CLAUDE_MD: &str = "# Project\n\nUse pnpm.\n";

#[test]
fn existing_configs_are_merged_and_restored_byte_for_byte() {
    let t = Tmp::new("cc-merge");
    t.write(".claude/settings.json", SETTINGS);
    t.write(".mcp.json", MCP);
    t.write("CLAUDE.md", CLAUDE_MD);
    let twin = ivan_ref();
    let plan = ClaudeCode.project_files(&twin, &t.0).unwrap();
    assert_eq!(
        names(&plan, &t.0),
        [
            ".mcp.json",
            ".claude/skills/ivan/SKILL.md",
            ".claude/settings.json",
            "CLAUDE.md"
        ]
    );
    apply(&t.0, &plan).unwrap();

    let s: Value = serde_json::from_str(&t.read(".claude/settings.json").unwrap()).unwrap();
    assert_eq!(s["permissions"]["allow"][0], "Bash(npm test)");
    let pre = s["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 3);
    assert_eq!(pre[0]["hooks"][0]["command"], "./scripts/lint-hook.sh");
    let mcp: Value = serde_json::from_str(&t.read(".mcp.json").unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["github"]["command"], "gh-mcp");
    let md = t.read("CLAUDE.md").unwrap();
    assert!(
        md.starts_with(CLAUDE_MD) && md.contains("<!-- aipk:ivan:start -->"),
        "{md}"
    );

    apply(&t.0, &ClaudeCode.project_uninstall(&twin, &t.0).unwrap()).unwrap();
    assert_eq!(t.read(".claude/settings.json").unwrap(), SETTINGS);
    assert_eq!(t.read(".mcp.json").unwrap(), MCP);
    assert_eq!(t.read("CLAUDE.md").unwrap(), CLAUDE_MD);
    assert_eq!(
        files(&t.0),
        [".claude/settings.json", ".mcp.json", "CLAUDE.md"]
    );
}

#[test]
fn claude_md_that_imports_agents_md_is_left_alone() {
    let t = Tmp::new("cc-import");
    t.write("CLAUDE.md", "@AGENTS.md\n\nExtra.\n");
    let plan = ClaudeCode.project_files(&ivan_ref(), &t.0).unwrap();
    assert!(!names(&plan, &t.0).contains(&"CLAUDE.md".to_string()));
}

#[test]
fn foreign_entries_with_our_names_stop_the_install() {
    let t = Tmp::new("cc-conflict");
    t.write(
        ".mcp.json",
        r#"{"mcpServers":{"ivan":{"command":"ivan-server"}}}"#,
    );
    let err = ClaudeCode.project_files(&ivan_ref(), &t.0).unwrap_err();
    assert!(format!("{err:#}").contains("not aipk's"), "{err:#}");

    let t = Tmp::new("cc-skill");
    t.write(
        ".claude/skills/ivan/SKILL.md",
        "---\nname: ivan\ndescription: mine\n---\n",
    );
    let err = ClaudeCode.project_files(&ivan_ref(), &t.0).unwrap_err();
    assert!(
        format!("{err:#}").contains("someone else's skill"),
        "{err:#}"
    );
    // and uninstall does not delete it either
    assert!(ClaudeCode.project_uninstall(&ivan_ref(), &t.0).is_err());
    assert!(t.read(".claude/skills/ivan/SKILL.md").is_some());
}

#[test]
fn detects_claude_code_traces() {
    let t = Tmp::new("cc-detect");
    assert!(!ClaudeCode.detect_project(&t.0));
    t.write(".claude/settings.local.json", "{}");
    assert!(ClaudeCode.detect_project(&t.0));
}

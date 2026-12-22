use super::super::{run, HookOptions, OnError};
use crate::env::Detector;
use aipk_core::build::{build, BuildOptions};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The key test packages are signed with.
pub(crate) fn test_key() -> aipk_core::trust::SigningKey {
    aipk_core::trust::SigningKey::from_bytes(&[42u8; 32])
}

pub(crate) fn test_trust() -> aipk_core::trust::Trust {
    aipk_core::trust::Trust {
        allow_unsigned: false,
        keys: vec![(*test_key().verifying_key().as_bytes(), "test".into())],
    }
}

fn pkg() -> &'static PathBuf {
    static PKG: OnceLock<PathBuf> = OnceLock::new();
    PKG.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
        let r = build(
            &root,
            &BuildOptions {
                no_consent: true,
                write_lock: false,
                created_at: 0,
                sign_with: Some(test_key()),
                ..Default::default()
            },
        )
        .unwrap();
        let p = std::env::temp_dir().join(format!("aipk-hook-test-{}.aipk", std::process::id()));
        std::fs::write(&p, &r.bytes).unwrap();
        p
    })
}

fn opts(pkg: PathBuf, kube: Option<&str>) -> HookOptions {
    let mut env = std::collections::BTreeMap::new();
    env.insert("AIPK_HOSTNAME".to_string(), "dev-laptop".to_string());
    // a home of its own per call: parallel tests must not rewrite each other's kubeconfig
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let home = std::env::temp_dir().join(format!(
        "aipk-hook-home-{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        kube.unwrap_or("none")
    ));
    std::fs::create_dir_all(home.join(".kube")).unwrap();
    std::fs::write(
        home.join(".kube/config"),
        kube.map(|k| format!("current-context: {k}\n"))
            .unwrap_or_default(),
    )
    .unwrap();
    let audit_dir = home.join("audit");
    HookOptions {
        pkg,
        on_error: OnError::Auto,
        detector: Detector {
            env,
            home: Some(home),
            cache_dir: None,
        },
        now: chrono::DateTime::parse_from_rfc3339("2026-12-09T12:00:00+03:00")
            .unwrap()
            .with_timezone(&chrono::Utc),
        trust: Some(test_trust()),
        audit_dir: Some(audit_dir),
    }
}

fn pre(tool: &str, input: Value) -> String {
    json!({"session_id":"s","cwd":"/repo","hook_event_name":"PreToolUse","tool_name":tool,"tool_input":input,"tool_use_id":"t"}).to_string()
}

fn out(o: &super::super::HookOutput) -> Value {
    assert_eq!(o.exit, 0, "the hook never fails the harness: {o:?}");
    if o.stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&o.stdout).unwrap()
    }
}

/// Done-when (offline part): a dangerous fixture command is denied with Ivan's words.
#[test]
fn dangerous_command_is_denied_with_ivans_message() {
    let o = run(
        "claude-code",
        None,
        &pre(
            "Bash",
            json!({"command":"redis-cli -h redis-cache-3 FLUSHALL","description":"flush"}),
        ),
        &opts(pkg().clone(), None),
    );
    let v = out(&o);
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse");
    assert_eq!(h["permissionDecision"], "deny");
    let r = h["permissionDecisionReason"].as_str().unwrap();
    assert!(r.contains("redis-cache-3 — это сессии, а не кеш"), "{r}");
    assert!(r.contains("Иван Петров"), "{r}");
    assert!(r.contains("clm_01JF3K9Q2VHPBGNJ3VF6V3AG35"), "{r}");
}

/// E8-02: the hook writes deny/ask/warn to the audit log, allow only when the policy asks.
#[test]
fn decisions_go_to_the_audit_log() {
    let o = opts(pkg().clone(), None);
    let dir = o.audit_dir.clone().unwrap();
    for cmd in ["redis-cli -h redis-cache-3 FLUSHALL", "cargo test"] {
        run(
            "claude-code",
            None,
            &pre("Bash", json!({ "command": cmd })),
            &o,
        );
    }
    let log = aipk_core::audit::LocalAudit::new(dir);
    let lines = log.read("ivan").unwrap();
    assert_eq!(lines.len(), 1, "allow is not written by default");
    let e = &lines[0].event;
    assert_eq!(e.outcome.as_deref(), Some("deny"));
    assert_eq!(e.via.as_deref(), Some("claude-code"));
    assert!(e.action.as_deref().unwrap().contains("FLUSHALL"));
    assert!(e.refs.iter().any(|r| r.starts_with("clm_")));
    assert_eq!(log.verify("ivan").unwrap().0, 1);
}

#[test]
fn allow_is_silent_ask_and_warn_are_mapped() {
    let o = opts(pkg().clone(), None);
    assert_eq!(
        out(&run(
            "claude-code",
            None,
            &pre("Bash", json!({"command":"cargo test"})),
            &o
        )),
        Value::Null
    );
    let v = out(&run(
        "claude-code",
        None,
        &pre("Bash", json!({"command":"git push origin main"})),
        &o,
    ));
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "ask");
    let v = out(&run(
        "claude-code",
        None,
        &pre(
            "Write",
            json!({"file_path":"/repo/terraform/prod/main.tf","content":"x"}),
        ),
        &o,
    ));
    assert!(
        v["hookSpecificOutput"].get("permissionDecision").is_none(),
        "warn makes no decision: {v}"
    );
    assert!(v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .contains("plan -out"));
    let v = out(&run(
        "claude-code",
        None,
        &pre(
            "Edit",
            json!({"file_path":"src/main.rs","old_string":"a","new_string":"b"}),
        ),
        &o,
    ));
    assert_eq!(v, Value::Null);
    // tools the guard does not judge are ignored without loading the package
    let missing = opts(PathBuf::from("/nonexistent.aipk"), None);
    assert_eq!(
        out(&run(
            "claude-code",
            None,
            &pre("Glob", json!({"pattern":"*"})),
            &missing
        )),
        Value::Null
    );
}

#[test]
fn environment_comes_from_kubeconfig() {
    let prod = opts(pkg().clone(), Some("prod-eu-1"));
    let v = out(&run(
        "claude-code",
        None,
        &pre(
            "Bash",
            json!({"command":"kubectl rollout restart sts/kafka"}),
        ),
        &prod,
    ));
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("Днём kafka не трогаем"));
    let v = out(&run(
        "claude-code",
        None,
        &pre("Bash", json!({"command":"kubectl get pods"})),
        &prod,
    ));
    assert_eq!(v, Value::Null);
}

#[test]
fn session_start_memo_and_prompt() {
    let o = opts(pkg().clone(), None);
    let v = out(&run(
        "claude-code",
        None,
        &json!({"hook_event_name":"SessionStart","source":"startup","cwd":"/repo"}).to_string(),
        &o,
    ));
    let text = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert!(
        text.contains("Иван Петров") && text.contains("`ask`"),
        "{text}"
    );
    assert!(text.lines().count() <= 10);
    let v = out(&run(
        "claude-code",
        None,
        &json!({"hook_event_name":"UserPromptSubmit","prompt":"hi","cwd":"/repo"}).to_string(),
        &o,
    ));
    assert_eq!(v, Value::Null);
    // a prompt that clearly hits a prohibition gets it as context (E4-08)
    let v = out(&run(
        "claude-code",
        None,
        &json!({"hook_event_name":"UserPromptSubmit","prompt":"Почисти redis-cache-3 через FLUSHALL","cwd":"/repo"}).to_string(),
        &o,
    ));
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    let text = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(text.contains("FLUSHALL на redis-cache-3"), "{text}");
    // event name from the command line when stdin has none
    let v = out(&run(
        "claude-code",
        Some("session-start"),
        &json!({"cwd":"/repo"}).to_string(),
        &o,
    ));
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
}

#[test]
fn errors_never_break_the_harness() {
    // garbage on stdin, no prod around → allow (silent) with a note on stderr
    let o = run("claude-code", None, "{not json", &opts(pkg().clone(), None));
    assert_eq!((o.exit, o.stdout.as_str()), (0, ""));
    assert!(o.stderr.contains("not JSON"));
    // missing package in a prod context → ask
    let o = run(
        "claude-code",
        None,
        &pre("Bash", json!({"command":"ls"})),
        &opts(PathBuf::from("/nonexistent.aipk"), Some("prod-eu-1")),
    );
    let v = out(&o);
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "ask");
    assert!(o.stderr.contains("cannot load"));
    // explicit on-error=allow
    let mut a = opts(PathBuf::from("/nonexistent.aipk"), Some("prod-eu-1"));
    a.on_error = OnError::Allow;
    assert_eq!(
        out(&run(
            "claude-code",
            None,
            &pre("Bash", json!({"command":"ls"})),
            &a
        )),
        Value::Null
    );
    // missing package for SessionStart: nothing, just stderr
    let o = run(
        "claude-code",
        None,
        &json!({"hook_event_name":"SessionStart","cwd":"/"}).to_string(),
        &opts(PathBuf::from("/nonexistent.aipk"), Some("prod-eu-1")),
    );
    assert_eq!(o.stdout, "");
    assert_eq!(
        run("cursor-nope", None, "{}", &opts(pkg().clone(), None)).exit,
        1
    );
}

// ── Codex (E5-05): the same input shape, `ask` impossible, apply_patch, relative --pkg ──

#[test]
fn codex_denies_with_ivans_words_and_turns_ask_into_deny() {
    let o = opts(pkg().clone(), None);
    let v = out(&run(
        "codex",
        None,
        &pre(
            "Bash",
            json!({"command":"redis-cli -h redis-cache-3 FLUSHALL"}),
        ),
        &o,
    ));
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("redis-cache-3 — это сессии"));

    // `git push origin main` is `ask` for Claude Code; Codex cannot ask, so it is stopped
    let v = out(&run(
        "codex",
        None,
        &pre("Bash", json!({"command":"git push origin main"})),
        &o,
    ));
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
    let r = v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(r.contains("подтверждение"), "{r}");

    assert_eq!(
        out(&run(
            "codex",
            None,
            &pre("Bash", json!({"command":"cargo test"})),
            &o
        )),
        Value::Null
    );
}

#[test]
fn codex_judges_apply_patch_paths() {
    let o = opts(pkg().clone(), None);
    let patch =
        "*** Begin Patch\n*** Update File: terraform/prod/main.tf\n@@\n-a\n+b\n*** End Patch\n";
    let claude = out(&run(
        "claude-code",
        None,
        &pre(
            "Write",
            json!({"file_path":"terraform/prod/main.tf","content":"x"}),
        ),
        &o,
    ));
    let codex = out(&run(
        "codex",
        None,
        &pre("apply_patch", json!({ "command": patch })),
        &o,
    ));
    // whatever Ivan's rules say about this file, both harnesses must hear the same verdict
    // (Codex turns `ask` into `deny`)
    let d = |v: &Value| {
        v["hookSpecificOutput"]["permissionDecision"]
            .as_str()
            .map(String::from)
    };
    match d(&claude).as_deref() {
        Some("ask") | Some("deny") => assert_eq!(d(&codex).as_deref(), Some("deny"), "{codex}"),
        other => assert_eq!(d(&codex).as_deref(), other, "{codex}"),
    }
}

#[test]
fn relative_pkg_is_found_from_a_subdirectory() {
    let repo = std::env::temp_dir().join(format!("aipk-hook-repo-{}", std::process::id()));
    std::fs::create_dir_all(repo.join(".aipk")).unwrap();
    std::fs::create_dir_all(repo.join("k8s/redis")).unwrap();
    std::fs::copy(pkg(), repo.join(".aipk/ivan.aipk")).unwrap();
    let input = json!({"session_id":"s","cwd": repo.join("k8s/redis"),"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"redis-cli -h redis-cache-3 FLUSHALL"}}).to_string();
    let v = out(&run(
        "codex",
        None,
        &input,
        &opts(PathBuf::from(".aipk/ivan.aipk"), None),
    ));
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
    let _ = std::fs::remove_dir_all(&repo);
}

/// E1-06 done-when: a changed byte → the package is refused with a clear message, and the guard
/// asks instead of silently letting everything through (even outside production).
#[test]
fn changed_or_unsigned_package_is_refused_and_the_guard_asks() {
    let mut bytes = std::fs::read(pkg()).unwrap();
    let p = aipk_core::package::read_bytes(&bytes).unwrap();
    let grds = p.section(aipk_core::package::GRDS).unwrap();
    // flip one byte of the guard rules
    let at = bytes
        .windows(grds.data.len().min(32))
        .position(|w| w == &grds.data[..grds.data.len().min(32)])
        .unwrap()
        + 5;
    bytes[at] ^= 0x01;
    let changed =
        std::env::temp_dir().join(format!("aipk-hook-changed-{}.aipk", std::process::id()));
    std::fs::write(&changed, &bytes).unwrap();
    let v = out(&run(
        "claude-code",
        None,
        &pre("Bash", json!({"command":"cargo test"})),
        &opts(changed.clone(), None),
    ));
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["permissionDecision"], "ask", "{v}");
    let r = h["permissionDecisionReason"].as_str().unwrap();
    assert!(
        r.contains("changed after signing") && r.contains("GRDS"),
        "{r}"
    );

    // unsigned: refused unless trust allows it
    let unsigned = build(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan"),
        &BuildOptions {
            no_consent: true,
            write_lock: false,
            created_at: 0,
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::write(&changed, &unsigned.bytes).unwrap();
    let v = out(&run(
        "claude-code",
        None,
        &pre("Bash", json!({"command":"cargo test"})),
        &opts(changed.clone(), None),
    ));
    assert!(v["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("not signed"));
    let mut o = opts(changed.clone(), None);
    o.trust = Some(aipk_core::trust::Trust::any());
    assert_eq!(
        out(&run(
            "claude-code",
            None,
            &pre("Bash", json!({"command":"cargo test"})),
            &o
        )),
        Value::Null
    );
    std::fs::remove_file(changed).ok();
}

// ── Cursor, Gemini CLI, Hermes (E5-06…08): their own input and output shapes ──

#[test]
fn cursor_asks_denies_and_never_auto_approves() {
    let o = opts(pkg().clone(), None);
    let shell = |cmd: &str| {
        out(&run(
            "cursor",
            None,
            &json!({"hook_event_name":"beforeShellExecution","command":cmd,"cwd":"/repo","workspace_roots":["/repo"],"sandbox":false}).to_string(),
            &o,
        ))
    };
    let v = shell("redis-cli -h redis-cache-3 FLUSHALL");
    assert_eq!(v["permission"], "deny", "{v}");
    assert!(v["agent_message"]
        .as_str()
        .unwrap()
        .contains("redis-cache-3"));
    assert_eq!(shell("git push origin main")["permission"], "ask");
    let ok = shell("cargo test");
    assert!(ok.get("permission").is_none(), "{ok}");
    assert_eq!(ok["continue"], true);
    // other events are none of our business, but still get valid JSON
    let other = out(&run(
        "cursor",
        None,
        &json!({"hook_event_name":"afterFileEdit","file_path":"x"}).to_string(),
        &o,
    ));
    assert_ne!(
        other.get("permission").and_then(Value::as_str),
        Some("deny")
    );
}

#[test]
fn gemini_denies_and_turns_ask_into_deny() {
    let o = opts(pkg().clone(), None);
    let call = |tool: &str, ti: Value| {
        out(&run(
            "gemini",
            None,
            &json!({"session_id":"s","cwd":"/repo","hook_event_name":"BeforeTool","tool_name":tool,"tool_input":ti,"timestamp":"t"}).to_string(),
            &o,
        ))
    };
    let v = call(
        "run_shell_command",
        json!({"command":"redis-cli -h redis-cache-3 FLUSHALL"}),
    );
    assert_eq!(v["decision"], "deny", "{v}");
    let v = call(
        "run_shell_command",
        json!({"command":"git push origin main"}),
    );
    assert_eq!(v["decision"], "deny");
    assert!(v["reason"].as_str().unwrap().contains("подтверждение"));
    assert_eq!(
        call("run_shell_command", json!({"command":"cargo test"})),
        Value::Null
    );
    assert_eq!(call("read_file", json!({"file_path":"x"})), Value::Null);
}

#[test]
fn hermes_blocks_like_claude_code() {
    let o = opts(pkg().clone(), None);
    let call = |tool: &str, ti: Value| {
        out(&run(
            "hermes",
            None,
            &json!({"hook_event_name":"pre_tool_call","tool_name":tool,"tool_input":ti,"session_id":"s","cwd":"/repo","profile":"default","extra":{}}).to_string(),
            &o,
        ))
    };
    let v = call(
        "terminal",
        json!({"command":"redis-cli -h redis-cache-3 FLUSHALL"}),
    );
    assert_eq!(v["decision"], "block", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("redis-cache-3"));
    assert_eq!(
        call("terminal", json!({"command":"git push origin main"}))["decision"],
        "block"
    );
    assert_eq!(
        call("terminal", json!({"command":"cargo test"})),
        Value::Null
    );
}

/// Every harness hands MCP tools to the guard in its own shape (E4-10).
#[test]
fn mcp_tools_reach_the_guard_in_every_harness() {
    let o = opts(pkg().clone(), Some("prod-eu-1"));
    let stopped = |harness: &str, input: Value| {
        let r = run(harness, None, &input.to_string(), &o);
        assert_eq!(r.exit, 0, "{r:?}");
        ["\"ask\"", "\"deny\"", "\"block\""]
            .iter()
            .any(|w| r.stdout.contains(w))
    };
    let event = |harness: &str, server: &str, tool: &str| match harness {
        "cursor" => {
            json!({"hook_event_name":"beforeMCPExecution","tool_name":tool,"tool_input":"{}",
            "mcp_server_name":server,"command":"kubectl delete ns x","workspace_roots":["/repo"]})
        }
        "gemini" => {
            json!({"hook_event_name":"BeforeTool","tool_name":format!("mcp_{server}_{tool}"),
            "tool_input":{},"cwd":"/repo"})
        }
        "hermes" => {
            json!({"hook_event_name":"pre_tool_call","tool_name":format!("mcp_{server}_{tool}"),
            "tool_input":{},"cwd":"/repo"})
        }
        _ => json!({"hook_event_name":"PreToolUse","tool_name":format!("mcp__{server}__{tool}"),
            "tool_input":{},"cwd":"/repo"}),
    };
    for h in super::super::HARNESSES {
        assert!(stopped(h, event(h, "k8s", "delete_namespace")), "{h}");
        assert!(!stopped(h, event(h, "k8s", "list_pods")), "{h}");
        assert!(
            !stopped(h, event(h, "ivan", "report_gap")),
            "{h}: own server"
        );
    }
}

/// A missing package must not wave through a command that names production itself.
#[test]
fn a_failed_load_asks_when_the_command_names_prod() {
    let o = opts(PathBuf::from("/nonexistent.aipk"), None);
    let decide = |cmd: &str| {
        out(&run(
            "claude-code",
            None,
            &pre("Bash", json!({"command":cmd})),
            &o,
        ))
    };
    assert_eq!(
        decide("kubectl --context prod-eu-1 delete ns x")["hookSpecificOutput"]
            ["permissionDecision"],
        "ask"
    );
    assert_eq!(decide("ls"), Value::Null);
}

/// John is an English twin: nothing the agent hears from the hooks may be in Russian.
#[test]
fn an_english_twin_speaks_english_in_every_harness() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/john");
    let r = build(
        &root,
        &BuildOptions {
            no_consent: true,
            write_lock: false,
            created_at: 0,
            sign_with: Some(test_key()),
            ..Default::default()
        },
    )
    .unwrap();
    let john = std::env::temp_dir().join(format!("aipk-hook-john-{}.aipk", std::process::id()));
    std::fs::write(&john, &r.bytes).unwrap();
    let cyrillic = |s: &str| s.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
    let shell = |event: &str, tool: &str, cmd: &str| {
        json!({"session_id": "s", "cwd": "/tmp", "hook_event_name": event, "tool_name": tool,
               "command": cmd, "tool_input": {"command": cmd}})
        .to_string()
    };
    for (harness, event, tool) in [
        ("claude-code", "PreToolUse", "Bash"),
        ("codex", "PreToolUse", "Bash"),
        ("cursor", "beforeShellExecution", "Shell"),
        ("gemini", "BeforeTool", "run_shell_command"),
        ("hermes", "pre_tool_call", "terminal"),
    ] {
        for (kube, cmd) in [
            (None, "git push --force origin main"),     // John's own rule
            (None, "helm upgrade a b"),                 // no environment, mutate
            (None, "kubectl delete ns x"),              // no environment, destructive
            (Some("prod-us-1"), "helm upgrade a b"),    // prod, mutate
            (Some("prod-us-1"), "kubectl delete ns x"), // prod, destructive
            (Some("prod-us-1"), "./unknown-tool --go"), // prod, unknown
            (Some("staging-us-1"), "helm upgrade a b"), // level 3
        ] {
            let out = run(
                harness,
                None,
                &shell(event, tool, cmd),
                &opts(john.clone(), kube),
            );
            let said = format!("{}{}", out.stdout, out.stderr);
            assert!(
                said.contains("John’s twin (aipk)"),
                "{harness} `{cmd}`: {said}"
            );
            assert!(!cyrillic(&said), "{harness} `{cmd}`: {said}");
        }
    }
    for input in [
        json!({"session_id": "s", "cwd": "/tmp", "hook_event_name": "SessionStart", "source": "startup"}),
        json!({"session_id": "s", "cwd": "/tmp", "hook_event_name": "UserPromptSubmit",
               "prompt": "run TRUNCATE CASCADE on the new postgres table in the migration"}),
    ] {
        let out = run(
            "claude-code",
            None,
            &input.to_string(),
            &opts(john.clone(), None),
        );
        assert!(out.stdout.contains("John"), "{}", out.stdout);
        assert!(!cyrillic(&out.stdout), "{}", out.stdout);
    }
    let _ = std::fs::remove_file(&john);
}

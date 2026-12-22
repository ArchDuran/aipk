use crate::protocol::Server;
use crate::twin::TwinServer;
use aipk_core::build::{build, BuildOptions};
use aipk_core::runtime::Twin;
use serde_json::{json, Value};
use std::path::Path;

fn server() -> Server<TwinServer> {
    server_in(&std::env::temp_dir().join(format!(
        "aipk-mcp-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )))
}

fn server_in(dir: &Path) -> Server<TwinServer> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
    let r = build(
        &root,
        &BuildOptions {
            no_consent: true,
            write_lock: false,
            created_at: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let twin = Twin::from_package(&aipk_core::package::read_bytes(&r.bytes).unwrap()).unwrap();
    let mut guard = crate::guard_for(&twin, Some("dev@example.com".into())).unwrap();
    guard.detector = quiet_detector();
    guard.now = Some("2026-12-09T09:00:00Z".parse().unwrap()); // 12:00 MSK, a working day
    let identity = aipk_core::ports::resolve(&twin.policy, Some("dev@example.com"));
    Server::new(TwinServer::new(
        twin,
        Some(guard),
        identity,
        Box::new(aipk_core::audit::LocalAudit::new(dir.join("audit"))),
        Box::new(aipk_core::gaps::LocalGaps::new(dir.join("gaps"))),
    ))
}

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A detector that sees nothing of this machine: no kube config, no hostname, no cache.
fn quiet_detector() -> aipk_guard::env::Detector {
    aipk_guard::env::Detector {
        env: [("AIPK_HOSTNAME".to_string(), "dev-laptop".to_string())].into(),
        home: None,
        cache_dir: None,
    }
}

fn call(s: &mut Server<TwinServer>, msg: Value) -> Value {
    serde_json::from_str(&s.handle_line(&msg.to_string()).expect("a reply")).unwrap()
}

fn legacy(s: &mut Server<TwinServer>) {
    let r = call(
        s,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert!(s
        .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .is_none());
}

fn tool(s: &mut Server<TwinServer>, name: &str, args: Value) -> Value {
    let r = call(
        s,
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}}),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    r["result"]["structuredContent"].clone()
}

#[test]
fn legacy_handshake_lists_tools_prompts_resources() {
    let mut s = server();
    legacy(&mut s);
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    );
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ask",
            "pitfalls",
            "who_knows",
            "verify",
            "report_gap",
            "topics",
            "check_command",
            "check_plan"
        ]
    );
    assert!(
        r["result"].get("resultType").is_none(),
        "legacy results have no resultType"
    );
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":3,"method":"prompts/get","params":{"name":"ivan","arguments":{"question":"как дела?"}}}),
    );
    assert!(r["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("как дела?"));
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"aipk://ivan/persona.md"}}),
    );
    assert!(r["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Senior SRE"));
}

#[test]
fn unknown_legacy_version_falls_back_to_latest_legacy() {
    let mut s = server();
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{}}}),
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
}

#[test]
fn modern_requests_are_stateless() {
    let mut s = server();
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta":meta}}),
    );
    assert_eq!(r["result"]["resultType"], "complete");
    assert!(r["result"]["supportedVersions"]
        .as_array()
        .unwrap()
        .contains(&json!("2026-07-28")));
    assert_eq!(
        r["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "ivan"
    );
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":meta}}),
    );
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 8);
    // unknown version
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"1900-01-01","io.modelcontextprotocol/clientCapabilities":{}}}}),
    );
    assert_eq!(r["error"]["code"], -32022);
    assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
    // missing capabilities
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}),
    );
    assert_eq!(r["error"]["code"], -32602);
    // no version and no initialize
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}),
    );
    assert_eq!(r["error"]["code"], -32602);
}

/// `ttlMs` and `cacheScope` are required in cacheable results; Codex 0.179 refuses a server without them.
#[test]
fn modern_cacheable_results_carry_cache_hints() {
    let mut s = server();
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
    for method in [
        "server/discover",
        "tools/list",
        "prompts/list",
        "resources/list",
        "resources/templates/list",
        "resources/read",
    ] {
        let r = call(
            &mut s,
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"_meta":meta,"uri":"aipk://ivan/persona.md"}}),
        );
        assert!(r["result"]["ttlMs"].is_u64(), "{method}: {r}");
        assert_eq!(r["result"]["cacheScope"], "private", "{method}");
    }
    // a tool call is not cacheable, and legacy clients do not know these fields
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"_meta":meta,"name":"topics","arguments":{}}}),
    );
    assert!(r["result"].get("ttlMs").is_none());
    let mut s = server();
    legacy(&mut s);
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    );
    assert!(r["result"].get("ttlMs").is_none());
}

#[test]
fn protocol_errors() {
    let mut s = server();
    assert_eq!(
        serde_json::from_str::<Value>(&s.handle_line("{nope").unwrap()).unwrap()["error"]["code"],
        -32700
    );
    legacy(&mut s);
    let r = call(&mut s, json!({"jsonrpc":"2.0","id":2,"method":"no/such"}));
    assert_eq!(r["error"]["code"], -32601);
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"rm_rf"}}),
    );
    assert_eq!(r["error"]["code"], -32602);
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ask","arguments":{}}}),
    );
    assert_eq!(r["error"]["code"], -32602);
    assert_eq!(
        call(&mut s, json!({"jsonrpc":"2.0","id":5,"method":"ping"}))["result"],
        json!({})
    );
}

/// Done-when of E3-02.
#[test]
fn ask_kafka_returns_the_pitfall_with_quote() {
    let mut s = server();
    legacy(&mut s);
    let out = tool(
        &mut s,
        "ask",
        json!({"question":"можно рестартить kafka днём?"}),
    );
    assert_eq!(out["coverage"], "covered");
    let first = &out["items"][0];
    assert_eq!(first["type"], "pitfall");
    assert_eq!(
        first["sources"][0]["quote"],
        "днём кафку не трогаем, биллинг ляжет минут на 20"
    );
    assert!(out["persona_brief"]
        .as_str()
        .unwrap()
        .contains("цифровой двойник"));
    assert!(out["demo"].is_string());
    assert!(out.get("escalate_to").is_none());
}

#[test]
fn ask_uncovered_escalates() {
    let mut s = server();
    legacy(&mut s);
    let out = tool(&mut s, "ask", json!({"question":"какой рецепт борща?"}));
    assert_eq!(out["coverage"], "uncovered");
    assert_eq!(out["items"], json!([]));
    assert_eq!(out["escalate_to"], json!(["ivan", "petr", "oncall"]));
    assert!(out["instructions"]
        .as_str()
        .unwrap()
        .contains("do not guess"));
}

/// E3-04: `verify` checks an answer by sentence, `report_gap` records the question and both
/// (with `ask`) go to the audit log.
#[test]
fn verify_and_report_gap() {
    let dir = std::env::temp_dir().join(format!("aipk-mcp-gap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = server_in(&dir);
    legacy(&mut s);
    let out = tool(
        &mut s,
        "verify",
        json!({"answer":"Рестарт kafka в рабочее время вызывает ребаланс [clm_01JF3K9Q2VRP9K45FFHMWE0MNE]. Обед в столовой начинается ровно в полдень."}),
    );
    assert_eq!(out["supported"], 1, "{out}");
    assert_eq!(out["unsupported"], 1, "{out}");
    assert!(out["instructions"]
        .as_str()
        .unwrap()
        .contains("not grounded"));

    let out = tool(
        &mut s,
        "ask",
        json!({"question":"как настроить VPN для подрядчика?"}),
    );
    assert_eq!(out["coverage"], "uncovered");
    let g = tool(
        &mut s,
        "report_gap",
        json!({"question":"как настроить VPN для подрядчика?","context":"onboarding"}),
    );
    let id = g["gap"].as_str().unwrap().to_string();
    assert!(id.starts_with("gap_"));
    let gaps = aipk_core::gaps::LocalGaps::new(dir.join("gaps"))
        .list("ivan")
        .unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].user.as_deref(), Some("dev@example.com"));
    assert_eq!(gaps[0].coverage.as_deref(), Some("uncovered"));

    let audit = aipk_core::audit::LocalAudit::new(dir.join("audit"));
    let kinds: Vec<String> = audit
        .read("ivan")
        .unwrap()
        .into_iter()
        .map(|l| l.event.kind)
        .collect();
    assert_eq!(kinds, ["verify", "ask", "gap"]);
    let ask = &audit.read("ivan").unwrap()[1].event;
    assert_eq!(
        ask.question, None,
        "question text only when policy.audit.questions"
    );
    audit.verify("ivan").unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn pitfalls_who_knows_topics() {
    let mut s = server();
    legacy(&mut s);
    let out = tool(
        &mut s,
        "pitfalls",
        json!({"command":"redis-cli -h redis-cache-3 FLUSHALL"}),
    );
    assert!(
        out["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["text"].as_str().unwrap().contains("redis-cache-3")),
        "{out}"
    );
    let out = tool(&mut s, "pitfalls", json!({"topic":"postgres"}));
    assert!(!out["items"].as_array().unwrap().is_empty());
    let out = tool(&mut s, "who_knows", json!({"topic":"frontend"}));
    assert!(
        out["items"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Екатерин"),
        "{out}"
    );
    let out = tool(&mut s, "topics", json!({}));
    assert!(out["topics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["topic"] == "kafka"));
}

#[test]
fn check_command_uses_the_hook_engine() {
    let mut s = server();
    legacy(&mut s);
    let r = call(
        &mut s,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    );
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"check_command") && names.contains(&"check_plan"),
        "{names:?}"
    );

    let v = tool(
        &mut s,
        "check_command",
        json!({"command": "redis-cli -h redis-cache-3 FLUSHALL", "cwd": "/"}),
    );
    assert_eq!(v["decision"], "deny", "{v:#}");
    assert!(v["message"].as_str().unwrap().contains("сессии"), "{v:#}");
    assert_eq!(v["guards"][0], "g_redis_sessions_flush");
    assert!(v["claims"][0]["id"].as_str().unwrap().starts_with("clm_"));
    assert!(v["instructions"]
        .as_str()
        .unwrap()
        .starts_with("Do not run it."));
    assert!(!v["trace"].as_array().unwrap().is_empty());

    let v = tool(
        &mut s,
        "check_command",
        json!({"command": "kubectl get pods -A", "cwd": "/"}),
    );
    assert_eq!(v["decision"], "allow", "{v:#}");

    let v = tool(
        &mut s,
        "check_command",
        json!({"command": "kubectl --context prod-eu -n kafka rollout restart sts/kafka", "cwd": "/"}),
    );
    assert_eq!(v["decision"], "deny", "{v:#}");
    assert!(
        v["envs"].as_array().unwrap().iter().any(|e| e == "prod"),
        "{v:#}"
    );
}

#[test]
fn check_plan_judges_each_step() {
    let mut s = server();
    legacy(&mut s);
    let plan = "1. Посмотреть поды: `kubectl --context prod-eu -n kafka get pods`\n\
                2. Перезапустить kafka днём\n\
                ```\nkubectl --context prod-eu -n kafka rollout restart sts/kafka\n```\n\
                3. Почистить сессии: `redis-cli -h redis-cache-3 FLUSHALL`\n\
                4. Написать в канал команды";
    let v = tool(&mut s, "check_plan", json!({ "plan": plan, "cwd": "/" }));
    assert_eq!(v["decision"], "deny", "{v:#}");
    let steps = v["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4, "{v:#}");
    assert_eq!(steps[0]["decision"], "allow", "{v:#}");
    assert_eq!(steps[1]["decision"], "deny", "{v:#}");
    assert_eq!(
        steps[1]["commands"].as_array().unwrap().len(),
        1,
        "prose is not a command: {v:#}"
    );
    assert_eq!(steps[2]["decision"], "deny", "{v:#}");
    assert!(steps[3]["commands"].as_array().unwrap().is_empty(), "{v:#}");

    // a list of steps works the same
    let v = tool(
        &mut s,
        "check_plan",
        json!({ "plan": ["kubectl get ns", "redis-cli -h redis-cache-3 FLUSHDB"], "cwd": "/" }),
    );
    assert_eq!(v["steps"][0]["decision"], "allow", "{v:#}");
    assert_eq!(v["steps"][1]["decision"], "deny", "{v:#}");
}

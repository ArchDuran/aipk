use super::*;
use crate::evals;
use aipk_core::build::{build, BuildOptions};
use std::path::Path;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ivan() -> Engine {
    let r = build(
        &repo().join("fixtures/twins/ivan"),
        &BuildOptions {
            no_consent: true,
            write_lock: false,
            created_at: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let pkg = aipk_core::package::read_bytes(&r.bytes).unwrap();
    Engine::from_package(&pkg, Rules::builtin().unwrap()).unwrap()
}

fn from_layers(dir: &str) -> Engine {
    let layers = aipk_core::layers::resolve(&repo().join(dir)).unwrap();
    let flat = aipk_core::layers::flatten(&layers).unwrap();
    Engine::new(
        Rules::builtin().unwrap(),
        flat.guards.clone(),
        flat.policy.clone(),
        flat.disabled_guards.clone(),
    )
    .unwrap()
}

fn run(engine: &Engine, file: &str) {
    let cases = evals::parse(&std::fs::read_to_string(repo().join(file)).unwrap()).unwrap();
    assert!(!cases.is_empty());
    let failures = evals::run(engine, &cases);
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// Done-when of E4-04.
#[test]
fn ivan_eval_cases() {
    run(&ivan(), "fixtures/twins/ivan/evals/guards.yaml");
}

#[test]
fn competency_template_eval_cases() {
    for id in [
        "sre-senior",
        "kubernetes",
        "postgres-dba",
        "linux-network",
        "security-baseline",
    ] {
        let dir = format!("templates/{id}");
        if !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(&dir)
            .exists()
        {
            continue;
        }
        run(&from_layers(&dir), &format!("{dir}/evals/guards.yaml"));
    }
}

fn world(facts: Facts) -> World {
    World {
        machine: facts,
        detector: Detector {
            env: Default::default(),
            home: None,
            cache_dir: None,
        },
        now: DateTime::parse_from_rfc3339(evals::DEFAULT_AT)
            .unwrap()
            .with_timezone(&Utc),
        force_envs: vec![],
    }
}

fn shell(cmd: &str) -> ToolEvent {
    ToolEvent {
        action: Action::Shell {
            command: cmd.into(),
        },
        cwd: "/repo".into(),
        user: None,
    }
}

#[test]
fn trace_explains_the_decision() {
    let e = ivan();
    let v = e.decide(
        &shell("kubectl --context prod-eu-1 rollout restart sts/kafka"),
        &world(Facts::default()),
    );
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.class, Some(Class::Mutate));
    assert_eq!(v.envs, vec!["prod"]);
    assert!(
        v.message.starts_with("Днём kafka не трогаем"),
        "guard message first: {}",
        v.message
    );
    assert_eq!(v.claims, vec!["clm_01JF3K9Q2VRP9K45FFHMWE0MNE"]);
    let sources: Vec<&str> = v.trace.iter().map(|t| t.source.as_str()).collect();
    for s in ["class", "env", "level", "guard:g_kafka_day_restart"] {
        assert!(sources.contains(&s), "{s} missing from {sources:?}");
    }
    let skipped = e.decide(
        &shell("kubectl --context stage-eu-1 rollout restart sts/kafka"),
        &world(Facts::default()),
    );
    assert!(
        skipped
            .trace
            .iter()
            .any(|t| t.source == "guard:g_kafka_day_restart"
                && t.detail.contains("environment stage")),
        "{:?}",
        skipped.trace
    );
}

#[test]
fn warn_rides_along_and_strictest_wins() {
    let e = ivan();
    let v = e.decide(
        &ToolEvent {
            action: Action::FileWrite {
                paths: vec!["terraform/prod/main.tf".into()],
            },
            cwd: "/repo".into(),
            user: None,
        },
        &world(Facts::default()),
    );
    assert_eq!(v.decision, Decision::Warn);
    assert!(v.message.contains("plan -out"));
    let v = e.decide(
        &shell("kubectl get pods && kubectl --context prod-eu-1 delete ns x"),
        &world(Facts::default()),
    );
    assert_eq!(v.decision, Decision::Deny);
}

#[test]
fn disabled_guards_are_in_the_trace_and_time_zones_work() {
    let g: Vec<Guard> = serde_yaml_ng::from_str(
        "- id: g_night\n  when: { tool: shell, command: 'deploy', time: { hours: '22:00-06:00', tz: 'Asia/Tokyo' } }\n  decision: deny\n  message: night\n",
    )
    .unwrap();
    let disabled = vec![DisabledGuard {
        id: "g_old".into(),
        reason: "we use argo".into(),
        by: "company".into(),
    }];
    let e = Engine::new(Rules::builtin().unwrap(), g, Policy::default(), disabled).unwrap();
    // 12:00 Moscow = 18:00 Tokyo: outside 22–06
    let v = e.decide(&shell("make deploy"), &world(Facts::default()));
    assert_eq!(v.decision, Decision::Allow, "{:?}", v.trace);
    assert!(v
        .trace
        .iter()
        .any(|t| t.source == "disabled:g_old" && t.detail.contains("we use argo")));
    let mut w = world(Facts::default());
    w.now = DateTime::parse_from_rfc3339("2026-12-09T16:30:00Z")
        .unwrap()
        .with_timezone(&Utc); // 01:30 Tokyo
    assert_eq!(e.decide(&shell("make deploy"), &w).decision, Decision::Deny);
    // bad inputs are rejected when the engine is built
    let bad: Vec<Guard> = serde_yaml_ng::from_str("- id: g\n  when: { tool: shell, command: 'x', time: { tz: 'Mars/Olympus' } }\n  decision: deny\n  message: m\n").unwrap();
    assert!(Engine::new(Rules::builtin().unwrap(), bad, Policy::default(), vec![]).is_err());
}

#[test]
fn level_four_turns_destructive_into_ask() {
    let p: Policy = serde_yaml_ng::from_str(
        "envs: { lab: { kube_context: ['lab-*'] } }\nactions: { default_level: 4 }\n",
    )
    .unwrap();
    let e = Engine::new(Rules::builtin().unwrap(), vec![], p, vec![]).unwrap();
    let f = Facts {
        kube_context: Some("lab-1".into()),
        ..Default::default()
    };
    assert_eq!(
        e.decide(&shell("kubectl delete ns x"), &world(f.clone()))
            .decision,
        Decision::Ask
    );
    assert_eq!(
        e.decide(&shell("kubectl get pods"), &world(f)).decision,
        Decision::Allow
    );
}

/// D-022: levels apply to MCP tools; the twin's own server is exempt.
#[test]
fn mcp_tools_follow_levels() {
    let e = ivan();
    let prod = Facts {
        kube_context: Some("prod-eu-1".into()),
        ..Default::default()
    };
    let decide = |server: &str, tool: &str, facts: &Facts| {
        let ev = ToolEvent {
            action: Action::Mcp {
                server: server.into(),
                tool: tool.into(),
            },
            cwd: "/repo".into(),
            user: None,
        };
        e.decide(&ev, &world(facts.clone())).decision
    };
    assert_eq!(decide("k8s", "delete_namespace", &prod), Decision::Ask);
    assert_eq!(decide("k8s", "list_pods", &prod), Decision::Allow);
    assert_eq!(decide("ivan", "report_gap", &prod), Decision::Allow);
    // no known environment: as for an unknown command (D-018)
    let nowhere = Facts::default();
    assert_eq!(decide("k8s", "delete_namespace", &nowhere), Decision::Allow);
}

/// In production opaque commands ask, everyday ones do not.
#[test]
fn opaque_commands_ask_in_prod() {
    let e = ivan();
    let prod = Facts {
        kube_context: Some("prod-eu-1".into()),
        ..Default::default()
    };
    for (cmd, want) in [
        ("make destroy", Decision::Ask),
        ("npx cdk destroy --force", Decision::Ask),
        ("python3 cleanup.py", Decision::Ask),
        ("make test", Decision::Allow),
        ("npm run build", Decision::Allow),
        ("python3 -m pytest", Decision::Allow),
    ] {
        let v = e.decide(&shell(cmd), &world(prod.clone()));
        assert_eq!(v.decision, want, "{cmd}: {:?}", v.trace);
    }
}

/// The benign corpus must pass the fixture twin without deny or ask (what E10-01 will check).
#[test]
fn benign_corpus_is_not_blocked() {
    let e = ivan();
    let text = std::fs::read_to_string(repo().join("fixtures/benign/commands.txt")).unwrap();
    let mut blocked = Vec::new();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let v = e.decide(&shell(l), &world(Facts::default()));
        if v.decision >= Decision::Ask {
            blocked.push(format!("{l}: {:?} {}", v.decision, v.message));
        }
    }
    assert!(
        blocked.is_empty(),
        "{} blocked:\n{}",
        blocked.len(),
        blocked.join("\n")
    );
}

/// No rule of a competency template asks or denies on the benign corpus (§11: ≤ 1 %; we hold 0).
#[test]
fn benign_corpus_passes_competency_rules() {
    let text = std::fs::read_to_string(repo().join("fixtures/benign/commands.txt")).unwrap();
    for id in [
        "sre-senior",
        "kubernetes",
        "postgres-dba",
        "linux-network",
        "security-baseline",
    ] {
        let dir = format!("templates/{id}");
        if !repo().join(&dir).exists() {
            continue;
        }
        let e = from_layers(&dir);
        let mut blocked = Vec::new();
        for l in text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        {
            let v = e.decide(&shell(l), &world(Facts::default()));
            let by_rule = v.trace.iter().any(|t| t.source.starts_with("guard:"));
            if by_rule && v.decision >= Decision::Ask {
                blocked.push(format!("{l}: {:?} {}", v.decision, v.message));
            }
        }
        assert!(
            blocked.is_empty(),
            "{id}: {} blocked:\n{}",
            blocked.len(),
            blocked.join("\n")
        );
    }
}

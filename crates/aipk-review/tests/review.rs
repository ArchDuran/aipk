//! Review on the fixtures (E7-01, E7-02): ingest → extract (mock model) → keyboard-only review of
//! 100+ cards → the twin loads and builds; reject, undo, a whole topic, guards, persona, 80×24.

use aipk_extract::llm::{Meter, Mock, Req};
use aipk_extract::{guards, persona, pipeline, post};
use aipk_review::session::{Queue, Session};
use aipk_review::tui::{draw, App, Effect};
use ratatui::crossterm::event::KeyCode;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/exports")
}

/// Every message of 4+ words becomes a fact; labelled quotes get their label type.
fn oracle(r: &Req) -> anyhow::Result<Value> {
    let labels: Vec<Value> = std::fs::read_to_string(fixtures().join("expected.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let (mut items, mut threads, mut cur) = (vec![], vec![], 0);
    for line in r.prompt.lines() {
        if let Some(rest) = line.strip_prefix("### T") {
            cur = rest
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            threads.push(json!({"thread": cur, "work": true, "reason": ""}));
            continue;
        }
        let Some((num, text)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) else {
            continue;
        };
        let Ok(n) = num.parse::<usize>() else {
            continue;
        };
        // any author: the fixtures have ~200 distinct messages, enough for 100+ cards after dedupe
        let Some((_, said)) = text.split_once(": ") else {
            continue;
        };
        let label = labels
            .iter()
            .find(|l| said.contains(l["quote"].as_str().unwrap()));
        let (kind, quote, topic) = match label {
            Some(l) => (
                l["type"].as_str().unwrap().to_string(),
                l["quote"].as_str().unwrap().to_string(),
                l["topics"][0].clone(),
            ),
            None if said.split_whitespace().count() >= 4 && !said.contains('[') => {
                ("fact".into(), said.chars().take(60).collect(), json!("ops"))
            }
            None => continue,
        };
        items.push(json!({
            "thread": cur, "msg": n, "type": kind, "text": quote, "why": "так сказал сеньор",
            "do_instead": null, "condition": "всегда", "topics": [topic],
            "severity": if kind == "prohibition" { json!("critical") } else if kind == "pitfall" { json!("high") } else { json!(null) },
            "quote": quote, "confidence": 0.9
        }));
    }
    Ok(json!({"threads": threads, "items": items}))
}

fn twin(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aipk-review-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    aipk_core::twin::create(
        &dir,
        &aipk_core::twin::NewTwin {
            id: "ivan".into(),
            kind: aipk_core::model::TwinKind::Person,
            display_name: Some("Иван Петров".into()),
            extends: vec!["template:sre-senior@^1".into()],
        },
    )
    .unwrap();
    let f = fixtures();
    aipk_ingest::ingest(
        &dir,
        &[f.join("telegram"), f.join("slack.zip"), f.join("mail.mbox")],
        &Default::default(),
    )
    .unwrap();
    let meter = Meter::default();
    pipeline::run(
        &dir,
        &Mock(oracle),
        &meter,
        &pipeline::Options::default(),
        &|_, _| {},
    )
    .unwrap();
    let tax = post::Taxonomy::from_yaml(&[aipk_core::templates::file("sre-senior", "topics.yaml")
        .unwrap()
        .to_string()]);
    let cands = post::rebuild(&dir, &tax).unwrap();
    guards::write(&dir, &guards::propose(&cands)).unwrap();
    let threads = aipk_ingest::read_threads(&dir).unwrap();
    persona::write(
        &dir,
        &persona::draft(&threads, None, &meter, "Иван Петров").unwrap(),
    )
    .unwrap();
    dir
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = match c {
            '\n' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            c => KeyCode::Char(c),
        };
        assert_eq!(app.key(code).unwrap(), Effect::None);
    }
}

fn screen(app: &App) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    t.draw(|f| draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..24)
        .map(|y| {
            (0..80)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn keyboard_only_review_builds_a_twin() {
    let dir = twin("all");
    let mut app = App::new(Session::open(&dir).unwrap());
    let total = app.s.items(Queue::Candidates).len() + app.s.items(Queue::Conflicts).len();
    assert!(total >= 100, "{total} cards");
    let first = screen(&app);
    assert!(
        first.contains("aipk review") && first.contains("a одобрить"),
        "{first}"
    );

    // reject the first one with a reason, undo it, reject again
    press(&mut app, "rне так\n");
    assert_eq!(app.s.cands.iter().filter(|c| c.review.is_some()).count(), 1);
    press(&mut app, "u");
    assert_eq!(app.s.cands.iter().filter(|c| c.review.is_some()).count(), 0);
    // approve, undo: the claim leaves claims.jsonl
    let before = std::fs::read_to_string(dir.join("claims.jsonl")).unwrap();
    press(&mut app, "a");
    assert_ne!(
        std::fs::read_to_string(dir.join("claims.jsonl")).unwrap(),
        before
    );
    press(&mut app, "u");
    assert_eq!(
        std::fs::read_to_string(dir.join("claims.jsonl")).unwrap(),
        before
    );

    // a whole topic: sample of 5, then Enter approves the rest in one go
    app.s.set_filter("ops");
    press(&mut app, "t");
    assert!(app.s.batch.is_some(), "{}", app.s.status);
    press(&mut app, "aaaaa");
    assert!(app.s.batch_ready(), "{}", app.s.status);
    press(&mut app, "\n");
    let batched = app
        .s
        .cands
        .iter()
        .filter(|c| c.review.as_ref().is_some_and(|r| r.batch))
        .count();
    assert!(batched > 20, "{batched}: {}", app.s.status);
    app.s.set_filter("");

    // everything else with `a`, queue by queue
    for q in ["1", "2", "3", "4"] {
        press(&mut app, q);
        for _ in 0..500 {
            if app.s.current().is_none() {
                break;
            }
            let left = app.s.items(app.s.queue).len();
            press(&mut app, "a");
            if app.s.items(app.s.queue).len() == left {
                press(&mut app, "s"); // cannot approve as is (a field is missing): leave it
            }
        }
    }
    let claims = std::fs::read_to_string(dir.join("claims.jsonl")).unwrap();
    assert!(claims.lines().count() >= 100);
    assert!(claims.contains("batch approve"));
    let src = aipk_core::twin::TwinSource::load(&dir).unwrap();
    assert!(!src.guards.0.is_empty(), "guard drafts approved");
    assert!(src.guards.0.iter().all(|g| g
        .claims
        .iter()
        .all(|c| src.claims.iter().any(|x| &x.id == c))));
    assert!(!src.persona.style.signature_phrases.is_empty());
    assert!(app.s.median().is_some());

    // the reviewed twin builds; quotes are checked against staging
    let out = aipk_core::build::build(
        &dir,
        &aipk_core::build::BuildOptions {
            no_consent: true,
            write_lock: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        out.claims_by_layer.get("person").copied().unwrap_or(0) >= 100,
        "{:?}",
        out.claims_by_layer
    );
    // and without staging, from the quotes recorded in sources.jsonl
    std::fs::rename(dir.join("staging"), dir.join("staging.off")).unwrap();
    aipk_core::build::build(
        &dir,
        &aipk_core::build::BuildOptions {
            no_consent: true,
            write_lock: false,
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn excluded_chats_can_come_back() {
    let dir = twin("excl");
    let mut app = App::new(Session::open(&dir).unwrap());
    press(&mut app, "5");
    let s = screen(&app);
    assert!(s.contains("ИСКЛЮЧЁННЫЙ ЧАТ"), "{s}");
    press(&mut app, "a");
    let inc = std::fs::read_to_string(dir.join("staging/include.json")).unwrap();
    assert!(inc.contains('"'), "{inc}");
    std::fs::remove_dir_all(&dir).ok();
}

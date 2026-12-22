//! Golden test of the extraction pipeline (E6-12) on the fixtures: ingest → extract with a mock
//! model that answers from the labels and adds one made-up quote per call → candidates → score.
//! It pins the mechanics (batching, quote check, dedupe, resume, persona and guard drafts); the
//! prompt itself is measured by a manual live run (`aipk extract --score`).

use aipk_extract::llm::{Meter, Mock, Req};
use aipk_extract::{guards, persona, pipeline, post, score};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/exports")
}

fn labels() -> Vec<score::Label> {
    score::read_labels(&std::fs::read_to_string(root().join("expected.jsonl")).unwrap()).unwrap()
}

/// Answers like a model that knows the labels: finds each label quote in the batch.
fn oracle(r: &Req) -> anyhow::Result<Value> {
    let labels = labels();
    let mut items = vec![];
    let mut threads = vec![];
    let mut cur = 0;
    // (thread, msg, text) of each senior message, continuation lines joined
    let mut msgs: Vec<(usize, usize, String)> = vec![];
    let mut senior = false;
    for line in r.prompt.lines() {
        if let Some(rest) = line.strip_prefix("### T") {
            cur = rest
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            threads.push(json!({"thread": cur, "work": true, "reason": ""}));
            senior = false;
            continue;
        }
        if let Some((num, text)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
            if let Ok(n) = num.parse::<usize>() {
                senior = text.contains("(сеньор):");
                if senior {
                    msgs.push((cur, n, text.to_string()));
                }
                continue;
            }
        }
        if senior {
            if let Some(m) = msgs.last_mut() {
                m.2.push(' ');
                m.2.push_str(line.trim());
            }
        }
    }
    for (t, n, text) in &msgs {
        for l in &labels {
            if text.contains(&l.quote) {
                items.push(json!({
                    "thread": t, "msg": n, "type": l.kind,
                    "text": l.quote, "why": "так сказал сеньор", "do_instead": null, "condition": "всегда",
                    "topics": ["kafka"], "severity": if l.kind == "prohibition" { json!("critical") } else { json!(null) },
                    "quote": l.quote, "confidence": 0.9
                }));
            }
        }
    }
    // a hallucination in every answer: must never pass
    items.push(json!({
        "thread": 1, "msg": 1, "type": "fact", "text": "Выдумка", "why": null, "do_instead": null,
        "condition": null, "topics": [], "severity": null,
        "quote": "эту фразу никто никогда не писал", "confidence": 0.99
    }));
    Ok(json!({"threads": threads, "items": items}))
}

#[test]
fn fixtures_end_to_end() {
    let dir = std::env::temp_dir().join(format!("aipk-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    aipk_ingest::ingest(
        &dir,
        &[
            root().join("telegram"),
            root().join("slack.zip"),
            root().join("mail.mbox"),
        ],
        &Default::default(),
    )
    .unwrap();
    let meter = Meter::default();
    let backend = Mock(oracle);
    let o = pipeline::Options {
        workers: 3,
        limit: Some(5),
        ..Default::default()
    };
    let first = pipeline::run(&dir, &backend, &meter, &o, &|_, _| {}).unwrap();
    assert_eq!(first.batches, 5);
    // resume: the rest, nothing twice
    let o = pipeline::Options {
        workers: 3,
        ..Default::default()
    };
    let est = pipeline::estimate(&dir, &o, 3).unwrap();
    assert!(est.remaining > 0 && est.remaining < est.threads);
    let rest = pipeline::run(&dir, &backend, &meter, &o, &|_, _| {}).unwrap();
    let state = pipeline::load_state(&dir);
    assert_eq!(state.done.len(), est.threads);
    assert_eq!(state.prompt, "extract/2");
    // every made-up quote is dropped and counted
    assert_eq!(state.bad_quotes, first.batches + rest.batches);

    let tax = post::Taxonomy::from_yaml(&[aipk_core::templates::file("sre-senior", "topics.yaml")
        .unwrap()
        .to_string()]);
    let cands = post::rebuild(&dir, &tax).unwrap();
    assert!(cands.iter().all(|c| !c.text.contains("Выдумка")));
    let s = score::score(&cands, &labels());
    assert!(
        s.recall >= 0.8,
        "recall {:.2}: missed {:?}",
        s.recall,
        s.missed
    );
    assert_eq!(s.recall, 1.0, "the oracle sees every label: {:?}", s.missed);
    assert_eq!(s.precision, 1.0);
    assert_eq!(s.same_type, s.labels);
    // review decisions survive a rebuild
    let mut cs = cands.clone();
    cs[0].review = Some(aipk_extract::candidate::Review {
        decision: aipk_extract::candidate::Decision::Rejected,
        ts: chrono::Utc::now(),
        reason: "не так".into(),
        claim: None,
        batch: false,
        seconds: None,
    });
    post::write_candidates(&dir, &cs).unwrap();
    let again = post::rebuild(&dir, &tax).unwrap();
    assert!(again
        .iter()
        .find(|c| c.id == cs[0].id)
        .unwrap()
        .review
        .is_some());

    // guard drafts from critical prohibitions that name a command
    let ps = guards::propose(&again);
    let cmds: Vec<&str> = ps
        .iter()
        .filter_map(|p| p.guard.when.command.as_deref())
        .collect();
    assert!(
        cmds.iter()
            .any(|c| c.contains("kubectl") && c.contains("namespace")),
        "{cmds:?}"
    );
    assert!(cmds.iter().any(|c| c.contains("flushall")), "{cmds:?}");

    // persona: recurring phrases from the fixtures, made-up evidence dropped
    let threads = aipk_ingest::read_threads(&dir).unwrap();
    let pb = Mock(|r: &Req| {
        let first_line = r.prompt.lines().nth(1).unwrap();
        let (n, text) = first_line.trim_start_matches('[').split_once("] ").unwrap();
        let real: String = text.chars().take(20).collect();
        Ok(json!({
            "priorities": [
                {"text": "Надёжность важнее скорости", "evidence": [{"msg": n.parse::<usize>().unwrap(), "quote": real}]},
                {"text": "Выдуманный приоритет", "evidence": [{"msg": 1, "quote": "никто так не говорил никогда"}]}
            ],
            "risk": {"default": "conservative", "says_no_when": [], "says_try_when": []},
            "teaching": {"mode": "socratic", "with_juniors": "Сначала спрашивает, что уже проверили", "evidence": []},
            "boundaries": [{"topic": "фронтенд", "refer_to": "Катя"}],
            "tone": "коротко и сухо", "summary": "Осторожный SRE."
        }))
    });
    let d = persona::draft(&threads, Some(&pb), &meter, "Иван Петров").unwrap();
    assert_eq!(d.persona.priorities.len(), 1);
    assert_eq!(
        d.dropped_points, 2,
        "made-up priority and teaching without evidence"
    );
    assert!(d.persona.teaching.with_juniors.is_none());
    let phrases = d.persona.style.signature_phrases.join(" | ");
    // the labelled signature phrases occur 1–2 times in the kept threads, too rare to count;
    // the senior's most repeated phrase is found
    assert!(
        phrases.contains("сначала разберись потом катим"),
        "{phrases}"
    );
    assert_eq!(
        d.persona.style.emoji,
        Some(aipk_core::model::Frequency::Never)
    );
    std::fs::remove_dir_all(&dir).ok();
}

//! Interview (docs/v2/ARCHITECTURE.md §9.4, E7-04): the senior answers a question in their own
//! words, a model turns the answer into claims with quotes from the answer, the senior confirms
//! each; confirmed claims are written as `reviewed` with the source `src_interview_<date>`
//! (the answer itself is recorded as the source quote).

use crate::questions::Question;
use aipk_core::model::{
    AuditEntry, Claim, ClaimType, Severity, Source, SourceKind, SourceRef, Status, Validate,
    Visibility,
};
use aipk_extract::candidate::find_quote;
use aipk_extract::llm::{self, LlmBackend, Meter, Req};
use aipk_extract::prompts;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    let nullable = json!({"type": ["string", "null"]});
    json!({
        "type": "object", "additionalProperties": false, "required": ["items"],
        "properties": {"items": {"type": "array", "items": {
            "type": "object", "additionalProperties": false,
            "required": ["type", "text", "why", "do_instead", "condition", "topics", "severity", "quote"],
            "properties": {
                "type": {"type": "string", "enum": ["fact", "rule", "pitfall", "prohibition", "person_ref", "boundary"]},
                "text": {"type": "string"},
                "why": nullable, "do_instead": nullable, "condition": nullable,
                "topics": {"type": "array", "items": {"type": "string"}},
                "severity": {"type": ["string", "null"], "enum": ["critical", "high", "medium", "low", null]},
                "quote": {"type": "string"}
            }
        }}}
    })
}

pub fn source_id(date: &str) -> String {
    format!("src_interview_{date}")
}

fn opt(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Claims (not yet written) from one answer; items whose quote is not in the answer are dropped.
pub fn formulate(
    b: &dyn LlmBackend,
    meter: &Meter,
    q: &Question,
    answer: &str,
    owner: &str,
    date: &str,
) -> Result<(Vec<Claim>, usize)> {
    let prompt = format!("Question: {}\n\nThe senior's answer:\n{}", q.text, answer);
    let a = llm::complete(
        b,
        &Req::new(prompts::body(prompts::INTERVIEW), prompt, schema()),
        meter,
    )?;
    let mut out = Vec::new();
    let mut dropped = 0;
    for it in a["items"].as_array().into_iter().flatten() {
        let Some(quote) = find_quote(answer, it["quote"].as_str().unwrap_or("")) else {
            dropped += 1;
            continue;
        };
        let Ok(kind) = serde_json::from_value::<ClaimType>(it["type"].clone()) else {
            dropped += 1;
            continue;
        };
        let mut topics: Vec<String> = it["topics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(t) = &q.topic {
            if !topics.contains(t) {
                topics.insert(0, t.clone());
            }
        }
        out.push(Claim {
            id: Claim::new_id(),
            kind,
            text: it["text"].as_str().unwrap_or("").trim().to_string(),
            why: opt(&it["why"]),
            do_instead: opt(&it["do_instead"]),
            condition: opt(&it["condition"]),
            topics,
            severity: serde_json::from_value::<Option<Severity>>(it["severity"].clone())
                .ok()
                .flatten(),
            sources: vec![SourceRef {
                src: source_id(date),
                quote: quote.to_string(),
                loc: None,
            }],
            status: Status::Reviewed,
            visibility: Visibility::Team,
            layer: None,
            owner: Some(owner.to_string()),
            anchors: vec![],
            review_by: None,
            confidence: None,
            audit: vec![AuditEntry {
                ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                action: "interview".into(),
                by: owner.to_string(),
                reason: q.text.chars().take(200).collect(),
            }],
        });
    }
    Ok((out, dropped))
}

/// Writes a confirmed claim and records the answer as the interview source's quote.
pub fn record(root: &Path, c: &Claim, answer: &str, date: &str) -> Result<()> {
    if let Err(e) = c.validate() {
        return Err(anyhow!("fields are missing: {e}"));
    }
    let id = source_id(date);
    let path = root.join(aipk_core::twin::SOURCES);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let exists = text
        .lines()
        .any(|l| serde_json::from_str::<Source>(l).is_ok_and(|s| s.id == id));
    if !exists {
        let s = Source {
            id: id.clone(),
            kind: SourceKind::Interview,
            title: Some(format!("Interview {date}")),
            from: None,
            to: None,
            sha256: None,
            quotes: vec![],
            url: None,
            license: None,
            visibility: Visibility::Team,
        };
        let mut t = text;
        if !t.is_empty() && !t.ends_with('\n') {
            t.push('\n');
        }
        t.push_str(&serde_json::to_string(&s)?);
        t.push('\n');
        std::fs::write(&path, t)?;
    }
    aipk_core::twin::add_source_quote(root, &id, answer.trim())?;
    aipk_core::twin::append_claim(root, c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::questions::Kind;
    use aipk_extract::llm::Mock;

    #[test]
    fn answer_becomes_reviewed_claims_with_checked_quotes() {
        let dir = std::env::temp_dir().join(format!("aipk-interview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        aipk_core::twin::create(
            &dir,
            &aipk_core::twin::NewTwin {
                id: "ivan".into(),
                kind: aipk_core::model::TwinKind::Company,
                display_name: None,
                extends: vec![],
            },
        )
        .unwrap();
        let q = Question {
            kind: Kind::Topic,
            text: "Тема «kafka»: что у вас не как в учебнике?".into(),
            topic: Some("kafka".into()),
            refs: vec![],
        };
        let answer =
            "Брокеры рестартим только ночью, по одному, иначе биллинг ляжет минут на двадцать.";
        let m = Mock(|_: &Req| {
            Ok(json!({"items": [
                {"type": "pitfall", "text": "Рестарт брокеров Kafka днём роняет биллинг", "why": "биллинг ляжет минут на двадцать",
                 "do_instead": "рестартить ночью по одному", "condition": null, "topics": ["restart"], "severity": "high",
                 "quote": "рестартим только ночью, по одному"},
                {"type": "fact", "text": "Выдумка", "why": null, "do_instead": null, "condition": null, "topics": [], "severity": null,
                 "quote": "такого в ответе нет"}
            ]}))
        });
        let (cs, dropped) =
            formulate(&m, &Meter::default(), &q, answer, "ivan", "2026-12-11").unwrap();
        assert_eq!((cs.len(), dropped), (1, 1));
        assert_eq!(
            cs[0].topics,
            vec!["kafka".to_string(), "restart".to_string()]
        );
        record(&dir, &cs[0], answer, "2026-12-11").unwrap();
        let src = aipk_core::twin::TwinSource::load(&dir).unwrap();
        assert_eq!(src.claims[0].status, Status::Reviewed);
        assert!(src
            .sources
            .iter()
            .any(|s| s.id == "src_interview_2026-12-11" && s.quotes[0] == answer));
        std::fs::remove_dir_all(&dir).ok();
    }
}

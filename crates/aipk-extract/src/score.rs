//! Extraction quality against labels (E10-02): `fixtures/exports/expected.jsonl` (type, topics,
//! keywords, allowed quotes) vs `staging/candidates.jsonl`.
//!
//! A label is found when a candidate quotes it (one quote contains the other after normalization,
//! or they share ≥ 60 % of words) or names ≥ 60 % of its keywords. Precision is over candidates:
//! the share that match some label (on fixtures every real piece of knowledge is labelled).

use crate::candidate::{norm, Candidate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub quotes: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

pub fn read_labels(text: &str) -> anyhow::Result<Vec<Label>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

#[derive(Debug, Default, Serialize)]
pub struct Score {
    pub labels: usize,
    pub candidates: usize,
    pub found: usize,
    pub matched_candidates: usize,
    pub same_type: usize,
    pub recall: f32,
    pub precision: f32,
    pub missed: Vec<String>,
}

fn wordset(s: &str) -> BTreeSet<String> {
    norm(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(String::from)
        .collect()
}

fn quote_match(a: &str, b: &str) -> bool {
    let (x, y) = (norm(a), norm(b));
    if x.len() >= 10 && y.len() >= 10 && (x.contains(&y) || y.contains(&x)) {
        return true;
    }
    let (wx, wy) = (wordset(a), wordset(b));
    let common = wx.intersection(&wy).count() as f32;
    common / wx.len().min(wy.len()).max(1) as f32 >= 0.6 && common >= 3.0
}

pub fn matches(c: &Candidate, l: &Label) -> bool {
    let mut quotes: Vec<&str> = l.quotes.iter().map(String::as_str).collect();
    if quotes.is_empty() && !l.quote.is_empty() {
        quotes.push(&l.quote);
    }
    if c.sources
        .iter()
        .any(|s| quotes.iter().any(|q| quote_match(&s.quote, q)))
    {
        return true;
    }
    if l.keywords.is_empty() {
        return false;
    }
    let hay = norm(&format!(
        "{} {}",
        c.text,
        c.sources
            .iter()
            .map(|s| s.quote.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    ));
    let hit = l.keywords.iter().filter(|k| hay.contains(&norm(k))).count();
    hit as f32 / l.keywords.len() as f32 >= 0.6
}

pub fn score(cands: &[Candidate], labels: &[Label]) -> Score {
    let mut s = Score {
        labels: labels.len(),
        candidates: cands.len(),
        ..Default::default()
    };
    for l in labels {
        let hits: Vec<&Candidate> = cands.iter().filter(|c| matches(c, l)).collect();
        if hits.is_empty() {
            s.missed.push(format!("{} {}", l.id, l.quote));
        } else {
            s.found += 1;
            let t = serde_json::to_value(hits[0].kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from));
            if t.as_deref() == Some(l.kind.as_str()) {
                s.same_type += 1;
            }
        }
    }
    s.matched_candidates = cands
        .iter()
        .filter(|c| labels.iter().any(|l| matches(c, l)))
        .count();
    s.recall = s.found as f32 / s.labels.max(1) as f32;
    s.precision = s.matched_candidates as f32 / s.candidates.max(1) as f32;
    s
}

//! Candidates: what extract proposes and review decides on (`staging/candidates.jsonl`).

use aipk_core::model::{ClaimType, Severity, SourceRef, Visibility};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const RAW: &str = "raw_candidates.jsonl";
pub const CANDIDATES: &str = "candidates.jsonl";

/// One item as the model gave it, after its quote was found in the thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Raw {
    #[serde(rename = "type")]
    pub kind: ClaimType,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub do_instead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    pub source: SourceRef,
    pub confidence: f32,
    /// The quote is from the senior's own message.
    pub from_senior: bool,
    pub thread: String,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Approved as is → canonical claim.
    Approved,
    /// Approved after editing → canonical claim.
    Edited,
    /// Approved as a draft.
    Draft,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub decision: Decision,
    pub ts: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The claim written to `claims.jsonl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    /// Approved in a "whole topic" batch after a sample was checked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub batch: bool,
    /// Seconds spent on the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f32>,
}

/// A deduplicated candidate, ready for review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// `cand_<hash>`: stable across re-runs, so review decisions survive.
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ClaimType,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub do_instead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    /// Topics not in the template taxonomy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    pub sources: Vec<SourceRef>,
    pub confidence: f32,
    pub from_senior: bool,
    pub threads: Vec<String>,
    pub latest: DateTime<Utc>,
    /// Review order: frequency × severity × freshness × confidence.
    pub priority: f32,
    /// Raw items folded into this one.
    pub merged: usize,
    /// Candidates that say the opposite (same topic).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    /// Chosen in review; by default `team`, `restricted` when a source is a personal chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
}

/// Lowercase, `ё`→`е`, dashes, quotes and whitespace unified: "verbatim" up to typography.
fn norm_char(c: char) -> Option<char> {
    Some(match c {
        'ё' | 'Ё' => 'е',
        '—' | '–' | '‑' | '−' => '-',
        '«' | '»' | '“' | '”' | '„' => '"',
        '’' | '‘' | '`' => '\'',
        '\u{a0}' => ' ',
        c if c.is_whitespace() => ' ',
        c => return Some(c.to_lowercase().next().unwrap_or(c)),
    })
}

/// Normalized text and, for each of its chars, the byte offset in the original.
fn normalize(s: &str) -> (Vec<char>, Vec<usize>) {
    let mut out = Vec::new();
    let mut pos = Vec::new();
    for (i, c) in s.char_indices() {
        let Some(n) = norm_char(c) else { continue };
        if n == ' ' && out.last() == Some(&' ') {
            continue;
        }
        out.push(n);
        pos.push(i);
    }
    (out, pos)
}

pub fn norm(s: &str) -> String {
    normalize(s)
        .0
        .into_iter()
        .collect::<String>()
        .trim()
        .to_string()
}

/// Finds `quote` in `text` up to typography; returns the original span, so the stored quote is
/// a true substring of the source.
pub fn find_quote<'a>(text: &'a str, quote: &str) -> Option<&'a str> {
    let try_one = |q: &str| -> Option<&'a str> {
        let qn: Vec<char> = norm(q).chars().collect();
        if qn.len() < 5 {
            return None;
        }
        let (hn, pos) = normalize(text);
        let start = hn.windows(qn.len()).position(|w| w == qn.as_slice())?;
        let end_char = start + qn.len();
        let b0 = pos[start];
        let b1 = if end_char < pos.len() {
            pos[end_char]
        } else {
            text.len()
        };
        Some(text[b0..b1].trim_end())
    };
    try_one(quote).or_else(|| {
        let t = quote
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '«' | '»' | '“' | '”' | '\''))
            .trim_end_matches(['.', ',', ';', '!', '…'])
            .trim();
        try_one(t)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_match_up_to_typography() {
        let t = "днём кафку не трогаем —  биллинг ляжет минут на 20.";
        assert_eq!(
            find_quote(t, "днем кафку не трогаем - биллинг ляжет"),
            Some("днём кафку не трогаем —  биллинг ляжет")
        );
        assert_eq!(
            find_quote(t, "«биллинг ляжет минут на 20.»"),
            Some("биллинг ляжет минут на 20")
        );
        assert_eq!(find_quote(t, "кафку трогаем"), None);
        assert_eq!(find_quote(t, "на 2"), None, "too short to prove anything");
    }
}

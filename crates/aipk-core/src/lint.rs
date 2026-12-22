//! `aipk lint` (E1-07): quality warnings for a twin source — things that load fine but make the
//! twin worse. Only the source's own files are checked, not its parent layers.

use crate::model::{Claim, ClaimType, Status};
use crate::twin::{TwinSource, CLAIMS, GUARDS};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
    /// `warning` or `error` (an error fails `aipk lint` even without `--strict`).
    pub level: &'static str,
    /// Short code, stable for CI filters: `no-source`, `review-overdue`…
    pub code: &'static str,
    pub file: &'static str,
    /// Claim or guard id, or topic.
    pub item: String,
    pub message: String,
}

fn issue(
    level: &'static str,
    code: &'static str,
    file: &'static str,
    item: &str,
    message: String,
) -> Issue {
    Issue {
        level,
        code,
        file,
        item: item.to_string(),
        message,
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 2)
        .map(|w| w.to_lowercase())
        .collect()
}

/// Jaccard similarity of the word sets.
fn similar(a: &str, b: &str) -> f32 {
    let a: HashSet<String> = words(a).into_iter().collect();
    let b: HashSet<String> = words(b).into_iter().collect();
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(&b).count() as f32 / a.union(&b).count() as f32
}

/// What the parent layers bring: a guard may cite their claims, and a topic is not lonely if
/// a parent has it too or the taxonomy (`topics.yaml` of any layer) knows it.
#[derive(Debug, Default, Clone)]
pub struct Inherited {
    pub claim_ids: HashSet<String>,
    pub topics: HashSet<String>,
}

impl Inherited {
    /// From the flattened layers of the source at `root` (empty if they do not resolve).
    pub fn of(root: &std::path::Path) -> Self {
        let Ok(flat) = crate::layers::resolve(root).and_then(|l| crate::layers::flatten(&l)) else {
            return Self::default();
        };
        let mut topics: HashSet<String> = flat.topics.keys().cloned().collect();
        for c in flat
            .claims
            .iter()
            .filter(|c| c.layer != Some(crate::model::Layer::Person))
        {
            topics.extend(c.topics.iter().cloned());
        }
        Self {
            claim_ids: flat.claims.into_iter().map(|c| c.id).collect(),
            topics,
        }
    }
}

/// Checks a loaded source; `today` is `YYYY-MM-DD`.
pub fn lint(src: &TwinSource, inherited: &Inherited, today: &str) -> Vec<Issue> {
    let mut out = Vec::new();
    let live: Vec<&Claim> = src
        .claims
        .iter()
        .filter(|c| c.status != Status::Deprecated)
        .collect();
    let ids: HashSet<&str> = src.claims.iter().map(|c| c.id.as_str()).collect();
    let sources: HashSet<&str> = src.sources.iter().map(|s| s.id.as_str()).collect();

    for c in &live {
        if matches!(
            c.kind,
            ClaimType::Pitfall | ClaimType::Prohibition | ClaimType::Rule
        ) && c.why.as_deref().is_none_or(|w| words(w).len() < 3)
        {
            out.push(issue(
                "warning",
                "weak-why",
                CLAIMS,
                &c.id,
                format!(
                    "{} without a real `why` — the agent cannot explain the rule; say what breaks",
                    type_name(c.kind)
                ),
            ));
        }
        if c.kind == ClaimType::Prohibition && c.do_instead.is_none() {
            out.push(issue("warning", "no-do-instead", CLAIMS, &c.id,
                "prohibition without `do_instead` — the engineer is stopped but not told what to do".into()));
        }
        if c.sources.is_empty() {
            out.push(issue(
                "warning",
                "no-source",
                CLAIMS,
                &c.id,
                "no source: nobody can check where this came from".into(),
            ));
        }
        for s in &c.sources {
            if !sources.contains(s.src.as_str()) && !src.sources.is_empty() {
                out.push(issue(
                    "warning",
                    "unknown-source",
                    CLAIMS,
                    &c.id,
                    format!("source `{}` is not in sources.jsonl", s.src),
                ));
            }
        }
        if let Some(d) = &c.review_by {
            if d.as_str() < today {
                out.push(issue(
                    "warning",
                    "review-overdue",
                    CLAIMS,
                    &c.id,
                    format!("review_by {d} has passed — confirm it is still true or deprecate it"),
                ));
            }
        }
        if c.topics.is_empty() && !matches!(c.kind, ClaimType::PersonRef | ClaimType::Boundary) {
            out.push(issue(
                "warning",
                "no-topics",
                CLAIMS,
                &c.id,
                "no topics: hard to find by topic and never hinted".into(),
            ));
        }
    }

    // topics with one claim (in this source)
    let mut per_topic: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for c in &live {
        for t in &c.topics {
            per_topic.entry(t).or_default().push(&c.id);
        }
    }
    let lonely: Vec<String> = per_topic
        .iter()
        .filter(|(t, cs)| cs.len() == 1 && !inherited.topics.contains(**t))
        .map(|(t, _)| t.to_string())
        .collect();
    if !lonely.is_empty() {
        // one line, not one per topic: a single claim on a topic is normal for a fresh twin
        out.push(issue(
            "warning",
            "lonely-topics",
            CLAIMS,
            &format!("{} topics", lonely.len()),
            format!(
                "one claim each (typos? worth a second claim?): {}",
                lonely.join(", ")
            ),
        ));
    }

    // duplicates: same words (Jaccard ≥ 0.85) among live claims
    for (i, a) in live.iter().enumerate() {
        for b in &live[i + 1..] {
            if similar(&a.text, &b.text) >= 0.85 {
                out.push(issue(
                    "warning",
                    "duplicate",
                    CLAIMS,
                    &a.id,
                    format!(
                        "says the same as {}: merge them (keep the sources of both)",
                        b.id
                    ),
                ));
            }
        }
    }

    // guards
    let mut guard_ids: HashMap<&str, usize> = HashMap::new();
    for g in &src.guards.0 {
        *guard_ids.entry(&g.id).or_default() += 1;
        if g.claims.is_empty() {
            out.push(issue(
                "warning",
                "guard-no-claims",
                GUARDS,
                &g.id,
                "guard without claims: the engineer sees the block, not the experience behind it"
                    .into(),
            ));
        }
        for c in &g.claims {
            if !ids.contains(c.as_str()) && !inherited.claim_ids.contains(c) {
                out.push(issue(
                    "error",
                    "guard-unknown-claim",
                    GUARDS,
                    &g.id,
                    format!("refers to `{c}`, which is neither here nor in a parent layer"),
                ));
            }
        }
    }
    for (id, n) in guard_ids {
        if n > 1 {
            out.push(issue(
                "error",
                "guard-duplicate-id",
                GUARDS,
                id,
                format!("id used {n} times"),
            ));
        }
    }
    out
}

fn type_name(t: ClaimType) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture() -> TwinSource {
        TwinSource::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan"))
            .unwrap()
    }

    fn inherited() -> Inherited {
        Inherited::of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan"))
    }

    #[test]
    fn fixture_is_clean_enough_and_each_check_fires() {
        let mut src = fixture();
        let base: Vec<&str> = lint(&src, &inherited(), "2026-12-11")
            .iter()
            .map(|i| i.code)
            .collect();
        assert!(!base.contains(&"duplicate"), "{base:?}");
        assert!(!base.iter().any(|c| c.starts_with("guard-")), "{base:?}");

        let mut dup = src.claims[0].clone();
        dup.id = "clm_01JF3K9Q2VZZZZZZZZZZZZZZZZ".into();
        dup.sources.clear();
        dup.review_by = Some("2020-01-01".into());
        dup.topics = vec!["very-unique-topic".into()];
        src.claims.push(dup);
        src.guards.0[0].claims = vec!["clm_01JF3K9Q2VNOTHEREXXXXXXXXX".into()];
        let codes: Vec<&str> = lint(&src, &inherited(), "2026-12-11")
            .iter()
            .map(|i| i.code)
            .collect();
        for want in [
            "duplicate",
            "no-source",
            "review-overdue",
            "lonely-topics",
            "guard-unknown-claim",
        ] {
            assert!(codes.contains(&want), "{want} missing: {codes:?}");
        }
    }
}

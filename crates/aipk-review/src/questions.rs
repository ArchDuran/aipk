//! Interview questions (docs/v2/ARCHITECTURE.md §9.4, E7-03): what the twin does not know yet,
//! most useful first — questions the team asked (`report_gap`), contradictions, candidates the
//! model was unsure about, template topics with no knowledge of the senior's own.

use aipk_core::model::{Extends, Status};
use aipk_extract::candidate::Candidate;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Gap,
    Conflict,
    Unsure,
    Topic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    pub kind: Kind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// What prompted it: the gap id, the candidate ids.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

/// Canon topics of the templates the twin extends.
pub fn template_topics(root: &Path) -> Result<Vec<String>> {
    let src = aipk_core::twin::TwinSource::load(root).map_err(|e| anyhow!("{e}"))?;
    let mut out = BTreeSet::new();
    for e in &src.manifest.twin.extends {
        if let Ok(Extends::Template { id, .. }) = Extends::parse(e) {
            if let Some(t) = aipk_core::templates::file(&id, "topics.yaml") {
                let tax = aipk_extract::post::Taxonomy::from_yaml(&[t.to_string()]);
                out.extend(tax.canon);
            }
        }
    }
    Ok(out.into_iter().collect())
}

pub fn build(
    root: &Path,
    gaps: &[aipk_core::ports::Gap],
    limit_topics: usize,
) -> Result<Vec<Question>> {
    let src = aipk_core::twin::TwinSource::load(root).map_err(|e| anyhow!("{e}"))?;
    let cands: Vec<Candidate> = aipk_extract::post::read_candidates(root)?;
    let mut out = Vec::new();
    for g in gaps {
        out.push(Question {
            kind: Kind::Gap,
            text: g.question.clone(),
            topic: None,
            refs: vec![g.id.clone()],
        });
    }
    let open = |c: &&Candidate| c.review.is_none();
    let mut seen = BTreeSet::new();
    for c in cands
        .iter()
        .filter(open)
        .filter(|c| !c.conflicts.is_empty())
    {
        for o in cands.iter().filter(|o| c.conflicts.contains(&o.id)) {
            let key = if c.id < o.id {
                (c.id.clone(), o.id.clone())
            } else {
                (o.id.clone(), c.id.clone())
            };
            if seen.insert(key) {
                out.push(Question {
                    kind: Kind::Conflict,
                    text: format!(
                        "Which one is right: \"{}\" or \"{}\"? Or are both right in different cases, and in which?",
                        c.text, o.text
                    ),
                    topic: c.topics.first().cloned(),
                    refs: vec![c.id.clone(), o.id.clone()],
                });
            }
        }
    }
    for c in cands
        .iter()
        .filter(open)
        .filter(|c| c.confidence < 0.5 && c.conflicts.is_empty())
    {
        out.push(Question {
            kind: Kind::Unsure,
            text: format!(
                "Is this right: \"{}\"? If so, why, and what should people do instead?",
                c.text
            ),
            topic: c.topics.first().cloned(),
            refs: vec![c.id.clone()],
        });
    }
    // topics the senior has said nothing about (own claims or approved candidates)
    let mut covered: BTreeSet<String> = src
        .claims
        .iter()
        .filter(|c| c.status != Status::Deprecated)
        .flat_map(|c| c.topics.clone())
        .collect();
    covered.extend(
        cands
            .iter()
            .filter(|c| c.review.is_some())
            .flat_map(|c| c.topics.clone()),
    );
    for t in template_topics(root)?
        .into_iter()
        .filter(|t| !covered.contains(t))
        .take(limit_topics)
    {
        out.push(Question {
            kind: Kind::Topic,
            text: format!(
                "Topic \"{t}\": what works differently here than in the textbook? What has broken, what must never be done, who to ask?"
            ),
            topic: Some(t),
            refs: vec![],
        });
    }
    Ok(out)
}

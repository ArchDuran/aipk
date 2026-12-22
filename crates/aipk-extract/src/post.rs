//! Extract stages 4–6 and 8 (docs/v2/ARCHITECTURE.md §9.2, E6-09): raw items → candidates.
//!
//! - **Dedupe** (lexical): word shingles with a crude stem (first 5 letters) and Jaccard; items with
//!   the same quote or similar text fold into one; the best wording wins (senior's own words, higher
//!   confidence, more fields), sources, topics and threads are united.
//! - **Conflicts**: within a shared topic, similar candidates of opposite polarity («можно» / «нельзя»)
//!   or with the same wording but different numbers are linked both ways for review.
//! - **Topics**: names folded to the template taxonomy (`topics.yaml`: canon and synonyms); the rest
//!   stay as new topics and are listed in `new_topics`.
//! - **Priority** = √(threads) × severity × freshness × confidence: the review order.
//!
//! Earlier review decisions are kept: candidate ids come from the best quote, which does not move
//! when more exports are added.

use crate::candidate::{norm, Candidate, Raw, CANDIDATES};
use aipk_core::model::{ClaimType, Severity, SourceRef};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// `topics.yaml` texts → synonym (lowercase) → canon.
#[derive(Debug, Default, Clone)]
pub struct Taxonomy {
    pub canon: BTreeSet<String>,
    syn: HashMap<String, String>,
}

impl Taxonomy {
    pub fn from_yaml(texts: &[String]) -> Taxonomy {
        let mut t = Taxonomy::default();
        for text in texts {
            let Ok(map) = serde_yaml_ng::from_str::<BTreeMap<String, Vec<String>>>(text) else {
                continue;
            };
            for (canon, syns) in map {
                let c = canon.to_lowercase();
                t.canon.insert(c.clone());
                t.syn.insert(c.clone(), c.clone());
                for s in syns {
                    t.syn.entry(s.to_lowercase()).or_insert_with(|| c.clone());
                }
            }
        }
        t
    }

    /// (canon topic, known).
    pub fn fold(&self, topic: &str) -> (String, bool) {
        let t = topic.trim().to_lowercase().replace(' ', "-");
        if let Some(c) = self.syn.get(&t) {
            return (c.clone(), true);
        }
        // Russian forms: «кафки» → кафка, by a common stem of 5+ letters
        let stem: String = t.chars().take(5).collect();
        if t.chars().count() >= 5 {
            if let Some((_, c)) = self.syn.iter().find(|(s, _)| {
                s.chars().count() >= 5 && s.chars().take(5).collect::<String>() == stem
            }) {
                return (c.clone(), true);
            }
        }
        (t, false)
    }

    pub fn names(&self) -> Vec<String> {
        self.canon.iter().cloned().collect()
    }
}

fn shingles(s: &str) -> BTreeSet<String> {
    norm(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(|w| w.chars().take(5).collect())
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f32 / a.union(b).count() as f32
}

/// Whole words that negate; stems that negate in any form.
const NEG: &[&str] = &[
    "не",
    "нет",
    "ни",
    "без",
    "никогда",
    "never",
    "not",
    "don't",
    "no",
    "without",
];
const NEG_STEMS: &[&str] = &["нельз", "запрещ"];

fn negative(s: &str) -> bool {
    let n = norm(s);
    let words: Vec<&str> = n
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .collect();
    words
        .iter()
        .filter(|w| NEG.contains(w) || NEG_STEMS.iter().any(|x| w.starts_with(x)))
        .count()
        % 2
        == 1
}

fn numbers(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_ascii_digit() && c != ':' && c != '.')
        .map(|x| x.trim_matches(['.', ':']))
        .filter(|x| x.chars().any(|c| c.is_ascii_digit()))
        .map(String::from)
        .collect()
}

fn severity_weight(c: &Candidate) -> f32 {
    match c.severity {
        Some(Severity::Critical) => 4.0,
        Some(Severity::High) => 3.0,
        Some(Severity::Medium) => 2.0,
        Some(Severity::Low) => 1.2,
        None if c.kind == ClaimType::Prohibition => 2.5,
        None => 1.5,
    }
}

fn completeness(r: &Raw) -> usize {
    [&r.why, &r.do_instead, &r.condition]
        .iter()
        .filter(|x| x.is_some())
        .count()
}

fn id_for(quote: &str, kind: ClaimType) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(format!("{kind:?}\0{}", norm(quote)).as_bytes());
    format!("cand_{:x}", h)[..21].to_string()
}

/// Raw items → candidates (sorted by priority).
pub fn build(raws: Vec<Raw>, tax: &Taxonomy) -> Vec<Candidate> {
    // clusters by union-find over pairs
    let n = raws.len();
    let sh: Vec<BTreeSet<String>> = raws.iter().map(|r| shingles(&r.text)).collect();
    let qn: Vec<String> = raws.iter().map(|r| norm(&r.source.quote)).collect();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while p[r] != r {
            r = p[r];
        }
        let mut y = x;
        while p[y] != r {
            let nx = p[y];
            p[y] = r;
            y = nx;
        }
        r
    }
    for i in 0..n {
        for j in i + 1..n {
            let same_quote = qn[i] == qn[j]
                || (qn[i].len() > 20 && (qn[i].contains(&qn[j]) || qn[j].contains(&qn[i])));
            let similar = jaccard(&sh[i], &sh[j])
                >= if raws[i].kind == raws[j].kind {
                    0.5
                } else {
                    0.65
                };
            let (ni, nj) = (numbers(&raws[i].text), numbers(&raws[j].text));
            let other_figures = !ni.is_empty() && !nj.is_empty() && ni != nj;
            if (same_quote || (similar && !other_figures))
                && negative(&raws[i].text) == negative(&raws[j].text)
            {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[b.max(a)] = a.min(b);
                }
            }
        }
    }
    let mut clusters: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        clusters.entry(r).or_default().push(i);
    }
    let newest = raws.iter().map(|r| r.ts).max();
    let mut out: Vec<Candidate> = Vec::new();
    for (_, members) in clusters {
        let best = *members
            .iter()
            .max_by(|a, b| {
                let (x, y) = (&raws[**a], &raws[**b]);
                (
                    x.from_senior,
                    completeness(x),
                    x.confidence,
                    std::cmp::Reverse(x.text.len()),
                )
                    .partial_cmp(&(
                        y.from_senior,
                        completeness(y),
                        y.confidence,
                        std::cmp::Reverse(y.text.len()),
                    ))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();
        let b = &raws[best];
        let mut sources: Vec<SourceRef> = vec![b.source.clone()];
        let mut threads: BTreeSet<String> = BTreeSet::new();
        let mut topics: Vec<String> = Vec::new();
        let mut new_topics: BTreeSet<String> = BTreeSet::new();
        let mut confidence: f32 = 0.0;
        let mut from_senior = false;
        let mut severity = b.severity;
        let mut latest = b.ts;
        for &m in &members {
            let r = &raws[m];
            if !sources
                .iter()
                .any(|s| norm(&s.quote) == norm(&r.source.quote))
            {
                sources.push(r.source.clone());
            }
            threads.insert(r.thread.clone());
            for t in &r.topics {
                let (c, known) = tax.fold(t);
                if !topics.contains(&c) {
                    topics.push(c.clone());
                }
                if !known {
                    new_topics.insert(c);
                }
            }
            confidence = confidence.max(r.confidence);
            from_senior |= r.from_senior;
            severity = severity.max(r.severity);
            latest = latest.max(r.ts);
        }
        // the senior's own quotes first
        let mut c = Candidate {
            id: id_for(&b.source.quote, b.kind),
            kind: b.kind,
            text: b.text.clone(),
            why: b.why.clone(),
            do_instead: b.do_instead.clone(),
            condition: b.condition.clone(),
            topics,
            new_topics: new_topics.into_iter().collect(),
            severity,
            sources,
            confidence,
            from_senior,
            threads: threads.into_iter().collect(),
            latest,
            priority: 0.0,
            merged: members.len(),
            conflicts: vec![],
            visibility: None,
            review: None,
        };
        // fill missing why/do_instead/condition from other members
        for &m in &members {
            let r = &raws[m];
            if c.why.is_none() {
                c.why = r.why.clone();
            }
            if c.do_instead.is_none() {
                c.do_instead = r.do_instead.clone();
            }
            if c.condition.is_none() {
                c.condition = r.condition.clone();
            }
        }
        let fresh = newest
            .map(|n| 0.5f32.powf((n - latest).num_days().max(0) as f32 / 365.0))
            .unwrap_or(1.0);
        c.priority = (c.threads.len() as f32).sqrt()
            * severity_weight(&c)
            * (0.5 + 0.5 * fresh)
            * c.confidence.max(0.1);
        out.push(c);
    }
    // conflicts: shared topic, similar wording, opposite polarity or different numbers
    let sh: Vec<BTreeSet<String>> = out.iter().map(|c| shingles(&c.text)).collect();
    let mut links: Vec<(usize, usize)> = Vec::new();
    for i in 0..out.len() {
        for j in i + 1..out.len() {
            if !out[i].topics.iter().any(|t| out[j].topics.contains(t)) {
                continue;
            }
            let sim = jaccard(&sh[i], &sh[j]);
            let polarity = sim >= 0.35 && negative(&out[i].text) != negative(&out[j].text);
            let (ni, nj) = (numbers(&out[i].text), numbers(&out[j].text));
            let figures = sim >= 0.5 && !ni.is_empty() && !nj.is_empty() && ni != nj;
            if polarity || figures {
                links.push((i, j));
            }
        }
    }
    for (i, j) in links {
        let (a, b) = (out[i].id.clone(), out[j].id.clone());
        out[i].conflicts.push(b);
        out[j].conflicts.push(a);
    }
    out.sort_by(|a, b| {
        b.priority
            .partial_cmp(&a.priority)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

pub fn read_candidates(root: &Path) -> Result<Vec<Candidate>> {
    let p = aipk_ingest::staging(root).join(CANDIDATES);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return Ok(vec![]);
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

pub fn write_candidates(root: &Path, cs: &[Candidate]) -> Result<()> {
    let p = aipk_ingest::staging(root).join(CANDIDATES);
    let mut s = String::new();
    for c in cs {
        s.push_str(&serde_json::to_string(c)?);
        s.push('\n');
    }
    let tmp = p.with_extension("jsonl.tmp");
    std::fs::write(&tmp, s)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Rebuilds `candidates.jsonl` from the raw items, keeping review decisions.
pub fn rebuild(root: &Path, tax: &Taxonomy) -> Result<Vec<Candidate>> {
    let old: HashMap<String, Candidate> = read_candidates(root)?
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect();
    let mut cs = build(crate::pipeline::read_raw(root)?, tax);
    for c in &mut cs {
        if let Some(o) = old.get(&c.id) {
            c.review = o.review.clone();
            c.visibility = o.visibility;
        }
    }
    write_candidates(root, &cs)?;
    Ok(cs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: ClaimType, text: &str, quote: &str, thread: &str, topics: &[&str]) -> Raw {
        Raw {
            kind,
            text: text.into(),
            why: None,
            do_instead: None,
            condition: None,
            topics: topics.iter().map(|s| s.to_string()).collect(),
            severity: None,
            source: SourceRef {
                src: "src_tg_x".into(),
                quote: quote.into(),
                loc: None,
            },
            confidence: 0.8,
            from_senior: true,
            thread: thread.into(),
            ts: chrono::Utc::now(),
        }
    }

    #[test]
    fn dedupe_topics_conflicts_priority() {
        let tax = Taxonomy::from_yaml(&["kafka: [кафка, брокер]\nbackup: [бэкап]\n".into()]);
        let cs = build(
            vec![
                raw(
                    ClaimType::Pitfall,
                    "Рестарт Kafka днём роняет биллинг на 20 минут",
                    "днём кафку не трогаем",
                    "t1",
                    &["кафка"],
                ),
                raw(
                    ClaimType::Pitfall,
                    "Рестарт кафки днём роняет биллинг минут на 20",
                    "кафку днём не трогаем, биллинг ляжет",
                    "t2",
                    &["kafka", "billing"],
                ),
                raw(
                    ClaimType::Fact,
                    "Бэкапы постгреса идут в 03:00 через wal-g",
                    "бэкапы в 03:00",
                    "t3",
                    &["бэкап"],
                ),
                raw(
                    ClaimType::Fact,
                    "Бэкапы постгреса идут в 04:00 через wal-g",
                    "бэкапы в 04:00",
                    "t4",
                    &["backup"],
                ),
            ],
            &tax,
        );
        assert_eq!(cs.len(), 3, "{cs:#?}");
        let kafka = cs
            .iter()
            .find(|c| c.topics.contains(&"kafka".into()))
            .unwrap();
        assert_eq!(
            (kafka.merged, kafka.sources.len(), kafka.threads.len()),
            (2, 2, 2)
        );
        assert_eq!(kafka.new_topics, vec!["billing".to_string()]);
        assert_eq!(cs[0].id, kafka.id, "seen twice → reviewed first");
        let backups: Vec<&Candidate> = cs
            .iter()
            .filter(|c| c.topics == vec!["backup".to_string()])
            .collect();
        assert_eq!(backups.len(), 2);
        assert_eq!(backups[0].conflicts, vec![backups[1].id.clone()]);
    }

    #[test]
    fn polarity() {
        assert!(negative("в пятницу в прод не катим"));
        assert!(!negative("в пятницу в прод катим"));
        assert!(!negative("не значит не")); // two negations
        assert!(!negative("к Ане из безопасности"));
        assert!(negative("FLUSHALL там нельзя"));
    }
}

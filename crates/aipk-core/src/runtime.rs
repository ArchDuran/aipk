//! A loaded twin package and the knowledge queries the MCP server, the hook and the skill
//! generator share (docs/v2/ARCHITECTURE.md §7.1, §7.3).
//!
//! Nothing here generates text (P2): queries return claims, sources and a coverage verdict,
//! and the harness model writes the answer.

use crate::build::{PackageMeta, PersonaSection};
use crate::model::{
    from_jsonl, Anchor, Claim, ClaimType, DraftClaims, Guard, Layer, Policy, Severity, Source,
    Status,
};
use crate::package::{self, Package};
use crate::retrieval::{Analyzer, Hit, Index};
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Coverage of a question by approved knowledge (§7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Covered,
    Partial,
    Uncovered,
}

/// Context the agent passes along with a question.
#[derive(Debug, Clone, Default)]
pub struct AskContext {
    pub paths: Vec<String>,
    pub command: Option<String>,
    pub text: Option<String>,
}

/// One scored claim.
#[derive(Debug, Clone)]
pub struct Scored<'a> {
    pub claim: &'a Claim,
    pub score: f32,
    /// Distinct query terms the claim matched.
    pub matched: usize,
    /// Matched through an anchor (file or command), not only through words.
    pub anchored: bool,
}

pub struct Twin {
    pub meta: PackageMeta,
    pub persona: PersonaSection,
    pub claims: Vec<Claim>,
    pub sources: Vec<Source>,
    pub guards: Vec<Guard>,
    pub policy: Policy,
    index: Index,
    analyzer: Analyzer,
    anchors: Vec<Vec<CompiledAnchor>>,
    /// Highest visibility the current reader may see (E2-04); the policy default until
    /// [`Twin::set_viewer`] is called with the reader's identity.
    viewer: crate::model::Visibility,
    /// Why the person layer is switched off (expired consent, E7-06); `None` — it works.
    pub person_off: Option<String>,
}

/// Verdict for one sentence of an answer (E2-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SentenceVerdict {
    /// An approved claim says this.
    Supported,
    /// Some words match a claim, but not enough to say it is grounded.
    Weak,
    /// No claim says this.
    Unsupported,
    /// The sentence cites `[clm_…]` that does not say this (or does not exist).
    Miscited,
    /// Nothing to check (a greeting, a heading, a sentence of one word).
    Neutral,
}

/// One checked sentence.
#[derive(Debug, Clone, Serialize)]
pub struct SentenceCheck {
    pub text: String,
    pub verdict: SentenceVerdict,
    /// The claim that supports the sentence best.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cited: Vec<String>,
    pub score: f32,
}

enum CompiledAnchor {
    File(globset::GlobMatcher),
    Command(regex::Regex),
    Service(String),
}

impl Twin {
    /// Reads a whole package, checking its signature against `trust` (E1-06).
    pub fn open(path: &Path, trust: &crate::trust::Trust) -> Result<Self> {
        let (pkg, _) = crate::trust::open(path, None, trust)?;
        Self::from_package(&pkg).with_context(|| path.display().to_string())
    }

    pub fn from_package(pkg: &Package) -> Result<Self> {
        let text = |tag: &str| -> Result<String> {
            pkg.text(tag)?
                .with_context(|| format!("package has no {tag} section"))
        };
        let meta: PackageMeta = toml::from_str(&text(package::META)?).context("META")?;
        let persona: PersonaSection =
            serde_json::from_str(&text(package::PRSN)?).context("PRSN")?;
        let claims: Vec<Claim> =
            from_jsonl(&text(package::CLMS)?, "CLMS").map_err(|e| anyhow::anyhow!("{e}"))?;
        // the hook reads a package without SRCS (citations only; the biggest text section)
        let sources: Vec<Source> = match pkg.text(package::SRCS)? {
            Some(t) => from_jsonl(&t, "SRCS").map_err(|e| anyhow::anyhow!("{e}"))?,
            None => Vec::new(),
        };
        let mut guards: Vec<Guard> = serde_json::from_str(&text(package::GRDS)?).context("GRDS")?;
        let person_off = crate::consent::person_layer_active(pkg, chrono::Utc::now())?.err();
        if person_off.is_some() {
            guards.retain(|g| g.layer != Some(Layer::Person));
        }
        let policy: Policy = serde_json::from_str(&text(package::PLCY)?).context("PLCY")?;
        let policy_for_viewer = policy.visibility.clone();
        let index = Index::from_bytes(
            &pkg.content(package::INDX)?
                .context("package has no INDX section")?,
        )
        .map_err(anyhow::Error::msg)?;
        if index.len() != claims.len() {
            anyhow::bail!(
                "INDX covers {} claims, CLMS has {}; rebuild the package",
                index.len(),
                claims.len()
            );
        }
        let anchors = claims
            .iter()
            .map(|c| {
                c.anchors
                    .iter()
                    .filter_map(|a| match a {
                        Anchor::File { path } => globset::Glob::new(path)
                            .ok()
                            .map(|g| CompiledAnchor::File(g.compile_matcher())),
                        Anchor::Command { pattern } => {
                            regex::Regex::new(pattern).ok().map(CompiledAnchor::Command)
                        }
                        Anchor::Service { name } => {
                            Some(CompiledAnchor::Service(name.to_lowercase()))
                        }
                    })
                    .collect()
            })
            .collect();
        Ok(Twin {
            meta,
            persona,
            claims,
            sources,
            guards,
            policy,
            index,
            analyzer: Analyzer::default(),
            anchors,
            viewer: policy_default_max(&policy_for_viewer),
            person_off,
        })
    }

    pub fn id(&self) -> &str {
        &self.meta.twin.id
    }

    /// Sets who is reading: claims above `max` are not given out (E2-04).
    pub fn set_viewer(&mut self, max: crate::model::Visibility) {
        self.viewer = max;
    }

    pub fn viewer(&self) -> crate::model::Visibility {
        self.viewer
    }

    /// Claims visible in answers: within the reader's visibility; drafts only when the policy
    /// says `draft_claims: mark` (they are flagged in the answer), never with `hide`.
    pub fn visible(&self, c: &Claim) -> bool {
        !(self.person_off.is_some() && c.layer == Some(Layer::Person))
            && c.visibility <= self.viewer
            && (c.status == Status::Canonical
                || (c.status == Status::Draft
                    && self.policy.answers.draft_claims == DraftClaims::Mark))
    }

    /// Checks an answer sentence by sentence against the approved claims (§7.1 `verify`, E2-03;
    /// the v1 `verify.rs` idea on the v2 index). Citations `[clm_…]` are checked too: a cited
    /// claim must exist, be visible and say what the sentence says.
    pub fn verify_answer(&self, answer: &str) -> Vec<SentenceCheck> {
        let cite = regex::Regex::new(r"\[?(clm_[0-9A-Za-z]+)\]?").expect("static regex");
        let mut out = Vec::new();
        for sentence in crate::verify::sentences(answer) {
            let cited: Vec<String> = cite
                .captures_iter(&sentence)
                .map(|c| c[1].to_string())
                .collect();
            let plain = cite.replace_all(&sentence, " ").to_string();
            let terms = self.index.query_terms(&plain, &self.analyzer).len();
            let hits = self.search(&plain, &AskContext::default(), 3);
            let best = hits.first();
            let supported_by =
                |h: &Scored| h.matched >= 2 && h.matched as f32 / terms.max(1) as f32 >= 0.4;
            let mut verdict = match best {
                _ if terms < 2 && cited.is_empty() => SentenceVerdict::Neutral,
                Some(h) if supported_by(h) => SentenceVerdict::Supported,
                Some(h) if h.matched as f32 / terms.max(1) as f32 >= 0.25 => SentenceVerdict::Weak,
                _ => SentenceVerdict::Unsupported,
            };
            if !cited.is_empty() {
                let ok = cited.iter().all(|id| {
                    self.claims.iter().any(|c| &c.id == id && self.visible(c))
                        && hits.iter().any(|h| &h.claim.id == id && h.matched >= 1)
                });
                if !ok {
                    verdict = SentenceVerdict::Miscited;
                }
            }
            out.push(SentenceCheck {
                text: sentence.trim().to_string(),
                verdict,
                claim: best.filter(|h| h.matched >= 1).map(|h| h.claim.id.clone()),
                cited,
                score: best.map(|h| h.score).unwrap_or(0.0),
            });
        }
        out
    }

    fn anchored(&self, doc: usize, ctx: &AskContext) -> bool {
        self.anchors[doc].iter().any(|a| match a {
            CompiledAnchor::File(g) => ctx.paths.iter().any(|p| g.is_match(p)),
            CompiledAnchor::Command(r) => ctx.command.as_deref().is_some_and(|c| r.is_match(c)),
            CompiledAnchor::Service(s) => {
                let hay = format!(
                    "{} {}",
                    ctx.command.as_deref().unwrap_or(""),
                    ctx.paths.join(" ")
                )
                .to_lowercase();
                hay.contains(s.as_str())
            }
        })
    }

    /// BM25 plus boosts: severity, layer (person > company > base), anchors that match the context.
    pub fn search(&self, query: &str, ctx: &AskContext, k: usize) -> Vec<Scored<'_>> {
        let mut text = query.to_string();
        for extra in [ctx.command.as_deref(), ctx.text.as_deref()]
            .into_iter()
            .flatten()
        {
            text.push(' ');
            text.push_str(extra);
        }
        let mut by_doc: HashMap<usize, Scored> = HashMap::new();
        for Hit {
            doc,
            score,
            matched,
            ..
        } in self.index.search(&text, k.max(1) * 4, &self.analyzer)
        {
            let c = &self.claims[doc];
            if !self.visible(c) {
                continue;
            }
            by_doc.insert(
                doc,
                Scored {
                    claim: c,
                    score,
                    matched,
                    anchored: false,
                },
            );
        }
        for doc in 0..self.claims.len() {
            if (!ctx.paths.is_empty() || ctx.command.is_some())
                && self.visible(&self.claims[doc])
                && self.anchored(doc, ctx)
            {
                let e = by_doc.entry(doc).or_insert(Scored {
                    claim: &self.claims[doc],
                    score: 0.0,
                    matched: 0,
                    anchored: false,
                });
                e.anchored = true;
            }
        }
        let mut out: Vec<Scored> = by_doc
            .into_values()
            .map(|mut s| {
                let sev = match s.claim.severity {
                    Some(Severity::Critical) => 1.3,
                    Some(Severity::High) => 1.2,
                    Some(Severity::Medium) => 1.1,
                    _ => 1.0,
                };
                let layer = match s.claim.layer {
                    Some(Layer::Person) => 1.2,
                    Some(Layer::Company) => 1.1,
                    _ => 1.0,
                };
                s.score = s.score * sev * layer + if s.anchored { 2.0 } else { 0.0 };
                s
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.claim.id.cmp(&b.claim.id))
        });
        out.truncate(k);
        out
    }

    /// Coverage verdict (thresholds are calibrated on evals in E2-02).
    pub fn coverage(&self, query: &str, hits: &[Scored]) -> Coverage {
        let terms = self.index.query_terms(query, &self.analyzer).len().max(1);
        let Some(best) = hits.first() else {
            return Coverage::Uncovered;
        };
        let ratio = best.matched as f32 / terms as f32;
        // a referral ("ask Petr") answers "who" questions, and only part of any other question
        let referral = matches!(best.claim.kind, ClaimType::PersonRef | ClaimType::Boundary);
        let asks_who = {
            let q = query.to_lowercase();
            [
                "кто ",
                "кого",
                "кому",
                "к кому",
                "who ",
                "whom",
                "owner",
                "отвечает",
            ]
            .iter()
            .any(|w| q.starts_with(w.trim_end()) || q.contains(w))
        };
        if referral && !asks_who && best.matched >= 1 {
            Coverage::Partial
        } else if best.anchored
            || (best.matched >= 2 && ratio >= 0.4)
            || best.matched >= 3
            || (terms == 1 && best.matched == 1)
        {
            Coverage::Covered
        } else if best.matched >= 2 || (best.matched == 1 && ratio >= 0.25) {
            Coverage::Partial
        } else {
            Coverage::Uncovered
        }
    }

    pub fn source(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }

    /// Claims of the given types matching a topic: exact topic, synonym-folded topic, or text search.
    pub fn by_topic(&self, topic: &str, types: &[ClaimType], k: usize) -> Vec<&Claim> {
        let folded = self.index.query_terms(topic, &self.analyzer);
        let mut out: Vec<&Claim> = self
            .claims
            .iter()
            .filter(|c| types.contains(&c.kind) && self.visible(c))
            .filter(|c| {
                c.topics.iter().any(|t| {
                    t.eq_ignore_ascii_case(topic)
                        || self.index.query_terms(t, &self.analyzer) == folded
                })
            })
            .collect();
        if out.is_empty() {
            out = self
                .search(topic, &AskContext::default(), k * 3)
                .into_iter()
                .filter(|s| types.contains(&s.claim.kind))
                .map(|s| s.claim)
                .collect();
        }
        out.truncate(k);
        out
    }

    /// Topic → number of visible claims.
    pub fn topics(&self) -> BTreeMap<String, usize> {
        let mut m = BTreeMap::new();
        for c in self.claims.iter().filter(|c| self.visible(c)) {
            for t in &c.topics {
                *m.entry(t.clone()).or_default() += 1;
            }
        }
        m
    }

    /// Short description of how the twin speaks, for the harness model.
    pub fn persona_brief(&self) -> String {
        let p = &self.persona.persona;
        let mut parts = Vec::new();
        if !p.disclosure.is_empty() {
            parts.push(p.disclosure.clone());
        }
        let mut style = Vec::new();
        if let Some(f) = p.style.formality {
            style.push(format!("formality {}", lower(f)));
        }
        if let Some(d) = p.style.directness {
            style.push(format!("directness {}", lower(d)));
        }
        if let Some(h) = &p.style.humor {
            style.push(format!("humor {h}"));
        }
        if let Some(e) = p.style.emoji {
            style.push(format!("emoji {}", lower(e)));
        }
        if !style.is_empty() {
            parts.push(format!("Style: {}.", style.join(", ")));
        }
        if !p.style.signature_phrases.is_empty() {
            parts.push(format!(
                "Signature phrases: «{}».",
                p.style.signature_phrases.join("», «")
            ));
        }
        parts.push(format!("Teaching: {}.", lower(p.teaching.mode)));
        if let Some(j) = &p.teaching.with_juniors {
            parts.push(format!("With juniors: {j}."));
        }
        if !p.risk.says_no_when.is_empty() {
            parts.push(format!("Says no when: {}.", p.risk.says_no_when.join("; ")));
        }
        parts.join(" ")
    }

    /// Who to send an uncovered question to.
    pub fn escalate_to(&self) -> Vec<String> {
        if self.policy.escalation.is_empty() {
            self.meta
                .owner
                .as_ref()
                .map(|o| vec![o.name.clone()])
                .unwrap_or_default()
        } else {
            self.policy.escalation.clone()
        }
    }

    /// What the hook may put into the agent's context unasked: approved knowledge only, and no
    /// more private than the default visibility (the hook does not know who is reading).
    fn hintable(&self, c: &Claim) -> bool {
        !(self.person_off.is_some() && c.layer == Some(Layer::Person))
            && c.status == Status::Canonical
            && c.visibility <= self.policy.visibility.default_max
    }

    /// Terms of a short text (a topic, a path) after analysis and synonym folding.
    fn terms(&self, text: &str) -> Vec<String> {
        self.index.query_terms(text, &self.analyzer)
    }

    /// A topic is named when every one of its terms is among `terms`.
    fn names_topic(&self, c: &Claim, terms: &HashSet<String>) -> usize {
        c.topics
            .iter()
            .filter(|t| {
                let tt = self.terms(t);
                !tt.is_empty() && tt.iter().all(|x| terms.contains(x))
            })
            .count()
    }

    /// Prohibitions for the SessionStart memo (E4-08), best first: anchored to the repository's
    /// files, then by how many of their topics its paths name, then by severity. A repository
    /// none of them concerns gets the critical ones.
    pub fn repo_prohibitions(&self, paths: &[String], k: usize) -> Vec<&Claim> {
        let ctx = AskContext {
            paths: paths.to_vec(),
            ..Default::default()
        };
        let names: HashSet<String> = paths.iter().flat_map(|p| self.terms(p)).collect();
        let mut ranked: Vec<(usize, &Claim)> = Vec::new();
        for (doc, c) in self.claims.iter().enumerate() {
            if c.kind != ClaimType::Prohibition || !self.hintable(c) {
                continue;
            }
            let anchored = !paths.is_empty() && self.anchored(doc, &ctx);
            let score = if anchored { 100 } else { 0 } + self.names_topic(c, &names);
            if score > 0 {
                ranked.push((score, c));
            }
        }
        if ranked.is_empty() {
            ranked = self
                .claims
                .iter()
                .filter(|c| {
                    c.kind == ClaimType::Prohibition
                        && self.hintable(c)
                        && c.severity == Some(Severity::Critical)
                })
                .map(|c| (0, c))
                .collect();
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.severity.cmp(&a.1.severity)));
        ranked.into_iter().take(k).map(|(_, c)| c).collect()
    }

    /// Pitfalls worth interrupting a user's prompt for (E4-08). Strict on purpose — a hint that
    /// is not to the point teaches people to ignore the twin. A pitfall or prohibition of
    /// severity ≥ medium qualifies when the prompt names one of its topics in full and at least
    /// two distinct things its statement is about: a multi-word topic (`orders-service`) is one
    /// thing, and environment names (`stage`, `prod`) are where, not what.
    pub fn prompt_hints(&self, prompt: &str, k: usize) -> Vec<&Claim> {
        let terms: HashSet<String> = self.terms(prompt).into_iter().collect();
        let envs: HashSet<String> = self
            .policy
            .envs
            .keys()
            .flat_map(|e| self.terms(e))
            .collect();
        let mut out = Vec::new();
        for h in self.index.search(prompt, 20, &self.analyzer) {
            let c = &self.claims[h.doc];
            if !(matches!(c.kind, ClaimType::Pitfall | ClaimType::Prohibition)
                && self.hintable(c)
                && c.severity.is_some_and(|s| s >= Severity::Medium)
                && self.names_topic(c, &terms) > 0)
            {
                continue;
            }
            let topics: Vec<Vec<String>> = c.topics.iter().map(|t| self.terms(t)).collect();
            let mut things: HashSet<String> = HashSet::new();
            for t in self.terms(&c.text) {
                if !terms.contains(&t) || envs.contains(&t) {
                    continue;
                }
                match topics.iter().position(|tt| tt.len() > 1 && tt.contains(&t)) {
                    Some(i) => things.insert(format!("topic:{i}")),
                    None => things.insert(t),
                };
            }
            if things.len() >= 2 {
                out.push(c);
                if out.len() == k {
                    break;
                }
            }
        }
        out
    }
}

fn policy_default_max(v: &crate::model::VisibilityPolicy) -> crate::model::Visibility {
    v.default_max
}

fn lower(v: impl Serialize) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::build::{build, BuildOptions};

    pub fn ivan() -> Twin {
        fixture("ivan")
    }

    fn fixture(id: &str) -> Twin {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/twins")
            .join(id);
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
        Twin::from_package(&package::read_bytes(&r.bytes).unwrap()).unwrap()
    }

    #[test]
    fn finds_the_kafka_pitfall() {
        let t = ivan();
        let q = "можно рестартить kafka днём?";
        let hits = t.search(q, &AskContext::default(), 5);
        assert!(
            hits[0].claim.text.contains("kafka"),
            "{:?}",
            hits.iter().map(|h| &h.claim.text).collect::<Vec<_>>()
        );
        assert_eq!(hits[0].claim.kind, ClaimType::Pitfall);
        assert_eq!(t.coverage(q, &hits), Coverage::Covered);
    }

    #[test]
    fn unrelated_question_is_uncovered() {
        let t = ivan();
        let q = "как приготовить борщ";
        let hits = t.search(q, &AskContext::default(), 5);
        assert_eq!(t.coverage(q, &hits), Coverage::Uncovered);
    }

    #[test]
    fn who_knows_billing() {
        let t = ivan();
        let refs = t.by_topic("billing", &[ClaimType::PersonRef, ClaimType::Boundary], 5);
        assert!(refs.iter().any(|c| c.text.contains("Петр")), "{refs:?}");
        let net = t.by_topic("network", &[ClaimType::PersonRef, ClaimType::Boundary], 5);
        assert!(net.iter().any(|c| c.text.contains("Сергею")), "{net:?}");
    }

    #[test]
    fn persona_brief_mentions_the_disclosure() {
        let b = ivan().persona_brief();
        assert!(
            b.contains("цифровой двойник") && b.contains("socratic"),
            "{b}"
        );
    }

    /// E4-08 acceptance: on 50 ordinary prompts the twin speaks up at most 5 times, always to
    /// the point (the file says where and with what).
    fn hints_are_rare_and_to_the_point(t: &Twin, file: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/prompts")
            .join(file);
        let text = std::fs::read_to_string(path).unwrap();
        let (mut prompts, mut shown, mut wrong) = (0, 0, Vec::new());
        for line in text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let (want, prompt) = line.split_once('\t').unwrap();
            prompts += 1;
            let got = t.prompt_hints(prompt, 3);
            if !got.is_empty() {
                shown += 1;
            }
            let ok = if want == "-" {
                got.is_empty()
            } else {
                want.split('|')
                    .all(|w| got.iter().any(|c| c.text.contains(w)))
            };
            if !ok {
                wrong.push(format!(
                    "{prompt} → {:?}",
                    got.iter().map(|c| &c.text).collect::<Vec<_>>()
                ));
            }
        }
        assert_eq!(prompts, 50);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert!(shown <= 5, "{shown} of 50 prompts got a hint");
    }

    #[test]
    fn prompt_hints_are_rare_and_to_the_point() {
        hints_are_rare_and_to_the_point(&ivan(), "ordinary.tsv");
    }

    #[test]
    fn prompt_hints_are_rare_and_to_the_point_in_english() {
        hints_are_rare_and_to_the_point(&fixture("john"), "ordinary.en.tsv");
    }

    #[test]
    fn repo_prohibitions_follow_the_repository() {
        let t = ivan();
        let redis = t.repo_prohibitions(&["charts/redis-cache/values.yaml".into()], 3);
        assert!(redis[0].text.contains("FLUSHALL"), "{:?}", redis[0].text);
        // nothing concerns an unrelated repository: the critical ones
        let other = t.repo_prohibitions(&["src/main.rs".into()], 3);
        assert!(!other.is_empty());
        assert!(other.iter().all(|c| c.severity == Some(Severity::Critical)));
    }

    /// E2-04: a reader sees claims up to their visibility; drafts follow `answers.draft_claims`.
    #[test]
    fn visibility_and_drafts_follow_the_reader() {
        use crate::model::Visibility;
        let mut t = ivan();
        let q = "можно рестартить kafka днём?";
        let kafka = "clm_01JF3K9Q2VRP9K45FFHMWE0MNE";
        let i = t.claims.iter().position(|c| c.id == kafka).unwrap();
        t.claims[i].visibility = Visibility::Restricted;
        let ids = |t: &Twin| -> Vec<String> {
            t.search(q, &AskContext::default(), 6)
                .iter()
                .map(|h| h.claim.id.clone())
                .collect()
        };
        assert!(!ids(&t).contains(&kafka.to_string()), "team reader");
        t.set_viewer(Visibility::Restricted);
        assert!(ids(&t).contains(&kafka.to_string()), "platform reader");

        t.claims[i].status = Status::Draft;
        t.policy.answers.draft_claims = DraftClaims::Hide;
        assert!(!ids(&t).contains(&kafka.to_string()), "hidden draft");
        t.policy.answers.draft_claims = DraftClaims::Mark;
        assert!(ids(&t).contains(&kafka.to_string()), "marked draft");
    }

    /// E2-03: sentences are checked against claims, citations included.
    #[test]
    fn verify_answer_by_sentence() {
        let t = ivan();
        let kafka = "clm_01JF3K9Q2VRP9K45FFHMWE0MNE";
        let checks = t.verify_answer(&format!(
            "Привет!\n- Рестарт kafka в рабочее время вызывает ребаланс, биллинг недоступен [{kafka}].\n\
             - Кластер Cassandra лучше чинить через перезагрузку стойки.\n\
             - Обед в столовой начинается ровно в полдень.\n\
             - Рестарт kafka днём безопасен [clm_01JF3K9Q2VNOTEXIST0000000].\n\
             - Kafka днём лучше не рестартить: ребаланс."
        ));
        let v: Vec<SentenceVerdict> = checks.iter().map(|c| c.verdict).collect();
        assert_eq!(
            v,
            vec![
                SentenceVerdict::Neutral,
                SentenceVerdict::Supported,
                SentenceVerdict::Unsupported, // one word of six in common is not grounding
                SentenceVerdict::Unsupported,
                SentenceVerdict::Miscited,
                SentenceVerdict::Supported,
            ],
            "{checks:#?}"
        );
        assert_eq!(checks[1].claim.as_deref(), Some(kafka));
    }
}

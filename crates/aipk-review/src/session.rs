//! Review state and actions (docs/v2/ARCHITECTURE.md §9.3, E7-01, E7-02), without a terminal:
//! the TUI only draws a [`Session`] and maps keys to its methods, so everything here is tested
//! directly.
//!
//! Queues: candidates (by priority), conflicts, persona (phrases and priorities), guard drafts,
//! excluded (whole chats from ingest, personal threads from extract). Every action is saved at
//! once: approved candidates become claims in `claims.jsonl` (their quotes are recorded in
//! `sources.jsonl`), persona items go to `persona.yaml`, guards to `guards.yaml`, decisions to
//! `staging/candidates.jsonl` and `staging/review.json`. Undo restores the files as they were
//! before the action.

use aipk_core::model::{
    AuditEntry, Claim, ClaimType, Persona, Priority, Severity, Status, Validate, Visibility,
};
use aipk_extract::candidate::{Candidate, Decision, Review};
use aipk_extract::guards::Proposal;
use aipk_extract::{guards, persona, pipeline, post};
use aipk_ingest::privacy::Excluded;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const REVIEW_STATE: &str = "review.json";
/// Chats returned from `excluded.jsonl`: ingest keeps them next time.
pub const INCLUDE: &str = aipk_ingest::INCLUDE;
pub const SAMPLE: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queue {
    Candidates,
    Conflicts,
    Persona,
    Guards,
    Excluded,
}

impl Queue {
    pub const ALL: [Queue; 5] = [
        Queue::Candidates,
        Queue::Conflicts,
        Queue::Persona,
        Queue::Guards,
        Queue::Excluded,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Queue::Candidates => "Knowledge",
            Queue::Conflicts => "Conflicts",
            Queue::Persona => "Persona",
            Queue::Guards => "Rules",
            Queue::Excluded => "Excluded",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Cand(usize),
    Phrase(String),
    Priority(usize),
    Guard(usize),
    Chat(usize),
    Thread(String, String),
}

/// Decisions that live outside `candidates.jsonl`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Decisions {
    #[serde(default)]
    pub persona: BTreeMap<String, String>,
    #[serde(default)]
    pub guards: BTreeMap<String, String>,
    #[serde(default)]
    pub excluded: BTreeMap<String, String>,
    /// Seconds per decided card.
    #[serde(default)]
    pub seconds: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct Batch {
    pub topic: String,
    pub sample: Vec<String>,
}

pub struct Session {
    pub root: PathBuf,
    pub owner: String,
    pub cands: Vec<Candidate>,
    pub proposals: Vec<Proposal>,
    pub persona: Persona,
    pub excluded: Vec<Excluded>,
    pub personal: Vec<(String, String)>,
    source_vis: HashMap<String, Visibility>,
    pub dec: Decisions,
    pub queue: Queue,
    pub cursor: usize,
    pub filter: Option<String>,
    pub batch: Option<Batch>,
    pub status: String,
    undo: Vec<Vec<(PathBuf, Option<Vec<u8>>)>>,
    shown: Instant,
}

fn staging(root: &Path) -> PathBuf {
    aipk_ingest::staging(root)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Session {
    pub fn open(root: &Path) -> Result<Session> {
        let src = aipk_core::twin::TwinSource::load(root).map_err(|e| anyhow!("{e}"))?;
        let st = staging(root);
        let cands = post::read_candidates(root)?;
        let proposals: Vec<Proposal> = std::fs::read_to_string(st.join(guards::GUARDS_YAML))
            .ok()
            .and_then(|t| serde_yaml_ng::from_str(&t).ok())
            .unwrap_or_default();
        let persona: Persona = std::fs::read_to_string(st.join(persona::PERSONA_YAML))
            .ok()
            .and_then(|t| serde_yaml_ng::from_str(&t).ok())
            .unwrap_or_default();
        let dec: Decisions = std::fs::read_to_string(st.join(REVIEW_STATE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let state = pipeline::load_state(root);
        Ok(Session {
            root: root.to_path_buf(),
            owner: src.manifest.twin.id.clone(),
            source_vis: src
                .sources
                .iter()
                .map(|s| (s.id.clone(), s.visibility))
                .collect(),
            cands,
            proposals,
            persona,
            excluded: aipk_ingest::read_excluded(root)?,
            personal: state.personal.into_iter().collect(),
            dec,
            queue: Queue::Candidates,
            cursor: 0,
            filter: None,
            batch: None,
            status: String::new(),
            undo: Vec::new(),
            shown: Instant::now(),
        })
    }

    fn undecided(&self, c: &Candidate) -> bool {
        c.review.is_none()
    }

    pub fn items(&self, q: Queue) -> Vec<Item> {
        match q {
            Queue::Candidates => self
                .cands
                .iter()
                .enumerate()
                .filter(|(_, c)| self.undecided(c) && c.conflicts.iter().all(|id| self.decided(id)))
                .filter(|(_, c)| match &self.batch {
                    Some(b) => b.sample.contains(&c.id),
                    None => self
                        .filter
                        .as_ref()
                        .is_none_or(|f| c.topics.iter().any(|t| t.contains(f.as_str()))),
                })
                .map(|(i, _)| Item::Cand(i))
                .collect(),
            Queue::Conflicts => self
                .cands
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    self.undecided(c) && c.conflicts.iter().any(|id| !self.decided(id))
                })
                .map(|(i, _)| Item::Cand(i))
                .collect(),
            Queue::Persona => {
                let mut v: Vec<Item> = self
                    .persona
                    .priorities
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !self.dec.persona.contains_key(&format!("priority:{i}")))
                    .map(|(i, _)| Item::Priority(i))
                    .collect();
                v.extend(
                    self.persona
                        .style
                        .signature_phrases
                        .iter()
                        .filter(|p| !self.dec.persona.contains_key(&format!("phrase:{p}")))
                        .map(|p| Item::Phrase(p.clone())),
                );
                v
            }
            Queue::Guards => self
                .proposals
                .iter()
                .enumerate()
                .filter(|(_, p)| !self.dec.guards.contains_key(&p.guard.id))
                .map(|(i, _)| Item::Guard(i))
                .collect(),
            Queue::Excluded => {
                let mut v: Vec<Item> = self
                    .excluded
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| !self.dec.excluded.contains_key(&format!("chat:{}", e.chat)))
                    .map(|(i, _)| Item::Chat(i))
                    .collect();
                v.extend(
                    self.personal
                        .iter()
                        .filter(|(id, _)| !self.dec.excluded.contains_key(&format!("thread:{id}")))
                        .map(|(id, r)| Item::Thread(id.clone(), r.clone())),
                );
                v
            }
        }
    }

    fn decided(&self, id: &str) -> bool {
        self.cands
            .iter()
            .find(|c| c.id == id)
            .is_none_or(|c| c.review.is_some())
    }

    pub fn current(&self) -> Option<Item> {
        let items = self.items(self.queue);
        if items.is_empty() {
            return None;
        }
        items.get(self.cursor % items.len()).cloned()
    }

    pub fn total_left(&self) -> usize {
        Queue::ALL.iter().map(|q| self.items(*q).len()).sum()
    }

    /// Median seconds per card.
    pub fn median(&self) -> Option<f32> {
        let mut v = self.dec.seconds.clone();
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Some(v[v.len() / 2])
    }

    pub fn visibility_of(&self, c: &Candidate) -> Visibility {
        c.visibility.unwrap_or_else(|| {
            if c.sources
                .iter()
                .any(|s| self.source_vis.get(&s.src) == Some(&Visibility::Restricted))
            {
                Visibility::Restricted
            } else {
                Visibility::Team
            }
        })
    }

    // ── persistence and undo ──

    fn files(&self) -> Vec<PathBuf> {
        let st = staging(&self.root);
        vec![
            self.root.join(aipk_core::twin::CLAIMS),
            self.root.join(aipk_core::twin::SOURCES),
            self.root.join(aipk_core::twin::PERSONA_YAML),
            self.root.join(aipk_core::twin::GUARDS),
            st.join(aipk_extract::candidate::CANDIDATES),
            st.join(REVIEW_STATE),
            st.join(INCLUDE),
            st.join(pipeline::STATE),
        ]
    }

    fn snapshot(&mut self) {
        let snap = self.files().into_iter().map(|p| {
            let b = std::fs::read(&p).ok();
            (p, b)
        });
        self.undo.push(snap.collect());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }

    fn save(&mut self) -> Result<()> {
        post::write_candidates(&self.root, &self.cands)?;
        std::fs::write(
            staging(&self.root).join(REVIEW_STATE),
            serde_json::to_string_pretty(&self.dec)?,
        )?;
        Ok(())
    }

    fn timed(&mut self) {
        let s = self.shown.elapsed().as_secs_f32();
        self.dec.seconds.push(s.min(600.0));
        self.shown = Instant::now();
    }

    pub fn card_shown(&mut self) {
        self.shown = Instant::now();
    }

    /// Runs an action with a snapshot for undo; on error the files are restored.
    fn act(&mut self, f: impl FnOnce(&mut Session) -> Result<String>) -> Result<()> {
        self.snapshot();
        match f(self).and_then(|msg| {
            self.save()?;
            Ok(msg)
        }) {
            Ok(msg) => {
                self.timed();
                self.status = msg;
                Ok(())
            }
            Err(e) => {
                self.restore_last()?;
                self.status = format!("{e:#}");
                Err(e)
            }
        }
    }

    fn restore_last(&mut self) -> Result<()> {
        let Some(snap) = self.undo.pop() else {
            return Ok(());
        };
        for (p, b) in snap {
            match b {
                Some(b) => std::fs::write(&p, b)?,
                None => {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let fresh = Session::open(&self.root)?;
        self.cands = fresh.cands;
        self.persona = fresh.persona;
        self.proposals = fresh.proposals;
        self.dec = fresh.dec;
        self.personal = fresh.personal;
        Ok(())
    }

    pub fn undo(&mut self) -> Result<()> {
        if self.undo.is_empty() {
            self.status = "Nothing to undo.".into();
            return Ok(());
        }
        self.restore_last()?;
        self.dec.seconds.pop();
        self.save()?;
        self.status = "Undone.".into();
        Ok(())
    }

    // ── candidates ──

    pub fn claim_from(&self, c: &Candidate, status: Status, action: &str, reason: &str) -> Claim {
        let severity = c.severity.or(match c.kind {
            ClaimType::Prohibition => Some(Severity::High),
            _ => None,
        });
        Claim {
            id: Claim::new_id(),
            kind: c.kind,
            text: c.text.clone(),
            why: c.why.clone(),
            do_instead: c.do_instead.clone(),
            condition: c.condition.clone(),
            topics: c
                .topics
                .iter()
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect(),
            severity,
            sources: c.sources.clone(),
            status,
            visibility: self.visibility_of(c),
            layer: None,
            owner: Some(self.owner.clone()),
            anchors: vec![],
            review_by: None,
            confidence: Some(c.confidence),
            audit: vec![AuditEntry {
                ts: now(),
                action: action.into(),
                by: self.owner.clone(),
                reason: reason.into(),
            }],
        }
    }

    fn approve_cand(&mut self, i: usize, d: Decision, batch: Option<&str>) -> Result<String> {
        let c = &self.cands[i];
        let (status, action) = match d {
            Decision::Draft => (Status::Draft, "review: draft".to_string()),
            Decision::Edited => (Status::Canonical, "review: edit".to_string()),
            _ => (
                Status::Canonical,
                match batch {
                    Some(t) => {
                        format!("review: batch approve (topic {t}, sample {SAMPLE}/{SAMPLE} ok)")
                    }
                    None => "review: approve".to_string(),
                },
            ),
        };
        let claim = self.claim_from(c, status, &action, "");
        if let Err(e) = claim.validate() {
            bail!("Some fields are missing ({e}): press e and fill them in.");
        }
        aipk_core::twin::append_claim(&self.root, &claim)?;
        for s in &claim.sources {
            aipk_core::twin::add_source_quote(&self.root, &s.src, &s.quote)?;
        }
        self.cands[i].review = Some(Review {
            decision: d,
            ts: chrono::Utc::now(),
            reason: String::new(),
            claim: Some(claim.id.clone()),
            batch: batch.is_some(),
            seconds: Some(self.shown.elapsed().as_secs_f32()),
        });
        Ok(format!("Saved claim {}.", claim.id))
    }

    fn after_batch_step(&mut self) {
        if let Some(b) = &self.batch {
            let left = b.sample.iter().filter(|id| !self.decided(id)).count();
            let bad = b.sample.iter().any(|id| {
                self.cands
                    .iter()
                    .find(|c| &c.id == id)
                    .and_then(|c| c.review.as_ref())
                    .is_some_and(|r| !matches!(r.decision, Decision::Approved))
            });
            if bad {
                self.status = format!(
                    "The sample for topic \"{}\" has a mistake: the topic goes card by card.",
                    b.topic
                );
                self.batch = None;
            } else if left == 0 {
                self.status = format!(
                    "The sample for topic \"{}\" is right. Enter: approve the other {} in the topic, Esc: no.",
                    b.topic,
                    self.topic_rest(&b.topic).len()
                );
            }
        }
    }

    pub fn batch_ready(&self) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|b| b.sample.iter().all(|id| self.decided(id)))
    }

    fn topic_rest(&self, topic: &str) -> Vec<usize> {
        self.cands
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.review.is_none() && c.conflicts.is_empty() && c.topics.iter().any(|t| t == topic)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// `t`: a sample of 5 cards of the current card's topic.
    pub fn start_batch(&mut self) {
        let Some(Item::Cand(i)) = self.current() else {
            self.status = "Batch mode works in the knowledge queue.".into();
            return;
        };
        let Some(topic) = self
            .filter
            .clone()
            .or_else(|| self.cands[i].topics.first().cloned())
        else {
            self.status = "The card has no topic.".into();
            return;
        };
        let rest = self.topic_rest(&topic);
        if rest.len() <= SAMPLE {
            self.status = format!(
                "Topic \"{topic}\" has only {} cards: go one by one.",
                rest.len()
            );
            return;
        }
        let sample = rest
            .iter()
            .take(SAMPLE)
            .map(|i| self.cands[*i].id.clone())
            .collect();
        self.batch = Some(Batch {
            topic: topic.clone(),
            sample,
        });
        self.cursor = 0;
        self.status = format!("Topic \"{topic}\": check {SAMPLE} cards. If all are right, the other {} are approved at once.", rest.len() - SAMPLE);
    }

    pub fn cancel_batch(&mut self) {
        if self.batch.take().is_some() {
            self.status = "Batch mode is off.".into();
        }
    }

    /// Enter after a correct sample: approve the rest of the topic.
    pub fn confirm_batch(&mut self) -> Result<()> {
        let Some(b) = self.batch.clone() else {
            return Ok(());
        };
        if !self.batch_ready() {
            return Ok(());
        }
        let rest = self.topic_rest(&b.topic);
        let topic = b.topic.clone();
        self.act(|s| {
            let mut ok = 0;
            let mut left = 0;
            for i in rest {
                match s.approve_cand(i, Decision::Approved, Some(&topic)) {
                    Ok(_) => ok += 1,
                    Err(_) => left += 1,
                }
            }
            Ok(format!(
                "Topic \"{topic}\": approved {ok} in a batch{}.",
                if left > 0 {
                    format!(", {left} need an edit and stay in the queue")
                } else {
                    String::new()
                }
            ))
        })?;
        self.batch = None;
        Ok(())
    }

    // ── actions on the current item ──

    pub fn approve(&mut self) -> Result<()> {
        let Some(item) = self.current() else {
            return Ok(());
        };
        let r = match item {
            Item::Cand(i) => self.act(|s| s.approve_cand(i, Decision::Approved, None)),
            Item::Priority(i) => self.act(|s| s.persona_add(Some(i), None)),
            Item::Phrase(p) => self.act(|s| s.persona_add(None, Some(p))),
            Item::Guard(i) => self.act(|s| s.guard_add(i)),
            Item::Chat(i) => self.act(|s| s.restore_chat(i)),
            Item::Thread(id, _) => self.act(|s| s.restore_thread(&id)),
        };
        self.after_batch_step();
        r
    }

    pub fn draft(&mut self) -> Result<()> {
        match self.current() {
            Some(Item::Cand(i)) => self.act(|s| s.approve_cand(i, Decision::Draft, None)),
            _ => {
                self.status = "Drafts are only for knowledge.".into();
                Ok(())
            }
        }
    }

    pub fn reject(&mut self, reason: &str) -> Result<()> {
        let Some(item) = self.current() else {
            return Ok(());
        };
        let reason = reason.trim().to_string();
        let r = self.act(|s| {
            Ok(match item {
                Item::Cand(i) => {
                    s.cands[i].review = Some(Review {
                        decision: Decision::Rejected,
                        ts: chrono::Utc::now(),
                        reason,
                        claim: None,
                        batch: false,
                        seconds: Some(s.shown.elapsed().as_secs_f32()),
                    });
                    "Rejected.".into()
                }
                Item::Priority(i) => {
                    s.dec
                        .persona
                        .insert(format!("priority:{i}"), "rejected".into());
                    "Profile point rejected.".into()
                }
                Item::Phrase(p) => {
                    s.dec
                        .persona
                        .insert(format!("phrase:{p}"), "rejected".into());
                    "Phrase rejected.".into()
                }
                Item::Guard(i) => {
                    s.dec
                        .guards
                        .insert(s.proposals[i].guard.id.clone(), "rejected".into());
                    "Rule rejected.".into()
                }
                Item::Chat(i) => {
                    s.dec
                        .excluded
                        .insert(format!("chat:{}", s.excluded[i].chat), "kept".into());
                    "Stays excluded.".into()
                }
                Item::Thread(id, _) => {
                    s.dec.excluded.insert(format!("thread:{id}"), "kept".into());
                    "Stays excluded.".into()
                }
            })
        });
        self.after_batch_step();
        r
    }

    pub fn skip(&mut self) {
        self.cursor += 1;
        self.shown = Instant::now();
        self.status.clear();
    }

    pub fn cycle_visibility(&mut self) -> Result<()> {
        let Some(Item::Cand(i)) = self.current() else {
            return Ok(());
        };
        let next = match self.visibility_of(&self.cands[i]) {
            Visibility::Public => Visibility::Team,
            Visibility::Team => Visibility::Restricted,
            Visibility::Restricted => Visibility::Secret,
            Visibility::Secret => Visibility::Public,
        };
        self.cands[i].visibility = Some(next);
        self.save()?;
        self.status = format!("Visibility: {}.", vis_name(next));
        Ok(())
    }

    pub fn next_queue(&mut self) {
        let i = Queue::ALL
            .iter()
            .position(|q| *q == self.queue)
            .unwrap_or(0);
        self.set_queue(Queue::ALL[(i + 1) % Queue::ALL.len()]);
    }

    pub fn set_queue(&mut self, q: Queue) {
        self.queue = q;
        self.cursor = 0;
        self.batch = None;
        self.shown = Instant::now();
        self.status.clear();
    }

    pub fn set_filter(&mut self, f: &str) {
        let f = f.trim().to_lowercase();
        self.filter = (!f.is_empty()).then_some(f);
        self.cursor = 0;
        self.status = match &self.filter {
            Some(f) => format!("Topic filter: {f}"),
            None => "Filter cleared.".into(),
        };
    }

    // ── editing ──

    /// The current card as YAML for `$EDITOR`.
    pub fn edit_text(&self) -> Option<String> {
        match self.current()? {
            Item::Cand(i) => {
                let c = &self.cands[i];
                let e = Editable {
                    kind: c.kind,
                    text: c.text.clone(),
                    why: c.why.clone(),
                    do_instead: c.do_instead.clone(),
                    condition: c.condition.clone(),
                    topics: c.topics.clone(),
                    severity: c.severity,
                    visibility: self.visibility_of(c),
                };
                Some(format!(
                    "# Editing a claim. Save and close the editor; an empty file cancels.\n# type: fact | rule | pitfall | prohibition | person_ref | boundary\n{}",
                    serde_yaml_ng::to_string(&e).ok()?
                ))
            }
            Item::Guard(i) => Some(format!(
                "# Editing a guard rule. An empty file cancels.\n{}",
                serde_yaml_ng::to_string(&self.proposals[i].guard).ok()?
            )),
            Item::Priority(i) => Some(self.persona.priorities[i].text.clone()),
            Item::Phrase(p) => Some(p),
            _ => None,
        }
    }

    /// Applies the edited text and approves the item.
    pub fn apply_edit(&mut self, text: &str) -> Result<()> {
        if text
            .lines()
            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        {
            self.status = "Edit cancelled.".into();
            return Ok(());
        }
        let Some(item) = self.current() else {
            return Ok(());
        };
        let r = match item {
            Item::Cand(i) => {
                let e: Editable = serde_yaml_ng::from_str(text)
                    .map_err(|e| anyhow!("cannot parse the edit: {e}"))?;
                self.act(|s| {
                    let c = &mut s.cands[i];
                    c.kind = e.kind;
                    c.text = e.text;
                    c.why = e.why.filter(|x| !x.trim().is_empty());
                    c.do_instead = e.do_instead.filter(|x| !x.trim().is_empty());
                    c.condition = e.condition.filter(|x| !x.trim().is_empty());
                    c.topics = e.topics;
                    c.severity = e.severity;
                    c.visibility = Some(e.visibility);
                    s.approve_cand(i, Decision::Edited, None)
                })
            }
            Item::Guard(i) => {
                let g: aipk_core::model::Guard = serde_yaml_ng::from_str(text)
                    .map_err(|e| anyhow!("cannot parse the edit: {e}"))?;
                self.act(|s| {
                    s.proposals[i].guard = g;
                    s.guard_add(i)
                })
            }
            Item::Priority(i) => {
                let t = text.trim().to_string();
                self.act(|s| {
                    s.persona.priorities[i].text = t;
                    s.persona_add(Some(i), None)
                })
            }
            Item::Phrase(p) => {
                let t = text.trim().to_string();
                self.act(|s| {
                    s.dec.persona.insert(format!("phrase:{p}"), "edited".into());
                    s.persona_add(None, Some(t))
                })
            }
            _ => Ok(()),
        };
        self.after_batch_step();
        r
    }

    // ── persona, guards, excluded ──

    fn persona_add(&mut self, priority: Option<usize>, phrase: Option<String>) -> Result<String> {
        let path = self.root.join(aipk_core::twin::PERSONA_YAML);
        let mut p: Persona = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_yaml_ng::from_str(&t).ok())
            .unwrap_or_default();
        // the measured style comes along with the first approved item
        let st = &self.persona.style;
        p.style.language = p.style.language.or(st.language.clone());
        p.style.avg_message_len = p.style.avg_message_len.or(st.avg_message_len);
        p.style.formality = p.style.formality.or(st.formality);
        p.style.directness = p.style.directness.or(st.directness);
        p.style.emoji = p.style.emoji.or(st.emoji);
        if p.disclosure.is_empty() {
            p.disclosure = self.persona.disclosure.clone();
        }
        let msg = if let Some(i) = priority {
            let pr = self.persona.priorities[i].clone();
            if !p.priorities.iter().any(|x| x.text == pr.text) {
                p.priorities.push(Priority {
                    text: pr.text,
                    evidence: pr.evidence,
                });
            }
            self.dec
                .persona
                .insert(format!("priority:{i}"), "approved".into());
            "Priority added to persona.yaml."
        } else {
            let ph = phrase.unwrap_or_default();
            if !p.style.signature_phrases.contains(&ph) {
                p.style.signature_phrases.push(ph.clone());
            }
            self.dec
                .persona
                .entry(format!("phrase:{ph}"))
                .or_insert_with(|| "approved".into());
            "Phrase added to persona.yaml."
        };
        std::fs::write(&path, serde_yaml_ng::to_string(&p)?)?;
        Ok(msg.into())
    }

    fn guard_add(&mut self, i: usize) -> Result<String> {
        let p = self.proposals[i].clone();
        // the guard cites a claim: the candidate behind it is approved first
        let ci = self
            .cands
            .iter()
            .position(|c| c.id == p.candidate)
            .ok_or_else(|| anyhow!("no candidate {}", p.candidate))?;
        if self.cands[ci].review.is_none() {
            self.approve_cand(ci, Decision::Approved, None)?;
        }
        let r = self.cands[ci].review.clone().unwrap();
        let claim = match (r.decision, r.claim) {
            (Decision::Rejected, _) | (_, None) => {
                bail!("the claim behind this rule was rejected: bring it back first")
            }
            (_, Some(c)) => c,
        };
        let mut g = p.guard.clone();
        g.claims = vec![claim];
        let path = self.root.join(aipk_core::twin::GUARDS);
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut list: Vec<aipk_core::model::Guard> =
            serde_yaml_ng::from_str(&text).unwrap_or_default();
        if list.iter().any(|x| x.id == g.id) {
            g.id = format!("{}_{}", g.id, list.len() + 1);
        }
        list.push(g.clone());
        // append as text, so the senior's comments in guards.yaml stay
        let item = serde_yaml_ng::to_string(&vec![g.clone()])?;
        if text.trim() == "[]" || text.trim().is_empty() {
            text = String::new();
        } else if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&item);
        let parsed: Vec<aipk_core::model::Guard> = serde_yaml_ng::from_str(&text)?;
        if parsed.len() != list.len() {
            bail!("could not add to guards.yaml");
        }
        std::fs::write(&path, text)?;
        self.dec
            .guards
            .insert(p.guard.id.clone(), "approved".into());
        Ok(format!("Rule {} added to guards.yaml.", g.id))
    }

    fn restore_chat(&mut self, i: usize) -> Result<String> {
        let path = staging(&self.root).join(INCLUDE);
        let mut list: Vec<String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let chat = self.excluded[i].chat.clone();
        if !list.contains(&chat) {
            list.push(chat.clone());
        }
        std::fs::write(&path, serde_json::to_string_pretty(&list)?)?;
        self.dec
            .excluded
            .insert(format!("chat:{chat}"), "restored".into());
        Ok(format!(
            "\"{chat}\" comes back with the next `aipk ingest`, then `aipk extract`."
        ))
    }

    fn restore_thread(&mut self, id: &str) -> Result<String> {
        let mut st = pipeline::load_state(&self.root);
        st.personal.remove(id);
        st.done.remove(id);
        std::fs::write(
            staging(&self.root).join(pipeline::STATE),
            serde_json::to_string_pretty(&st)?,
        )?;
        self.dec
            .excluded
            .insert(format!("thread:{id}"), "restored".into());
        Ok("The next `aipk extract` will process this conversation again.".into())
    }
}

pub fn vis_name(v: Visibility) -> &'static str {
    match v {
        Visibility::Public => "public",
        Visibility::Team => "team",
        Visibility::Restricted => "restricted",
        Visibility::Secret => "secret (never goes into a package)",
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Editable {
    #[serde(rename = "type")]
    kind: ClaimType,
    text: String,
    why: Option<String>,
    do_instead: Option<String>,
    condition: Option<String>,
    topics: Vec<String>,
    severity: Option<Severity>,
    visibility: Visibility,
}

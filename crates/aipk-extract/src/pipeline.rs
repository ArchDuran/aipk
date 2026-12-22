//! `aipk extract` stages 1–3 (docs/v2/ARCHITECTURE.md §9.2, E6-08): estimate → per batch of
//! threads one call that classifies each thread (work or personal) and extracts candidates with
//! verbatim quotes → each quote is looked up in the thread; a candidate whose quote is not there
//! is dropped and counted. Results are appended after every batch (`raw_candidates.jsonl`,
//! `state.json`), so an interrupted run continues where it stopped.

use crate::candidate::{find_quote, Raw, RAW};
use crate::llm::{self, LlmBackend, Meter, Req};
use crate::prompts;
use aipk_core::model::{ClaimType, Severity, SourceRef};
use aipk_ingest::StagedThread;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const STATE: &str = "state.json";

#[derive(Debug, Clone)]
pub struct Options {
    /// Characters of transcript per call.
    pub batch_chars: usize,
    pub workers: usize,
    /// Topic names offered to the model (template taxonomy).
    pub topics: Vec<String>,
    /// Start over even if a state for the same prompt exists.
    pub restart: bool,
    /// Stop after this many batches (trial runs).
    pub limit: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            batch_chars: 12_000,
            workers: 4,
            topics: vec![],
            restart: false,
            limit: None,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct State {
    pub prompt: String,
    pub backend: String,
    pub done: BTreeSet<String>,
    /// Threads the model called personal: id → reason.
    #[serde(default)]
    pub personal: BTreeMap<String, String>,
    pub items: usize,
    /// Candidates dropped because their quote is not in the thread.
    pub bad_quotes: usize,
    #[serde(default)]
    pub failed_batches: usize,
}

#[derive(Debug, Clone)]
pub struct Estimate {
    pub threads: usize,
    pub remaining: usize,
    pub batches: usize,
    pub input_tokens: u64,
    pub minutes: f64,
}

fn staging(root: &Path) -> PathBuf {
    aipk_ingest::staging(root)
}

pub fn load_state(root: &Path) -> State {
    std::fs::read_to_string(staging(root).join(STATE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(root: &Path, s: &State) -> Result<()> {
    let p = staging(root).join(STATE);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(s)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Thread transcript as the model sees it.
fn render(t: &StagedThread, n: usize) -> String {
    let kind = match t.channel {
        aipk_ingest::model::Channel::Telegram => "Telegram",
        aipk_ingest::model::Channel::Slack => "Slack",
        aipk_ingest::model::Channel::Mail => "mail",
    };
    format!("### T{n} — {kind} \"{}\"\n{}\n", t.chat, t.transcript())
}

/// Groups threads into calls of about `chars` characters.
pub fn batches(threads: &[StagedThread], chars: usize) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut size = 0;
    for (i, t) in threads.iter().enumerate() {
        let len = t.transcript().chars().count() + 60;
        if out.is_empty() || size + len > chars {
            out.push(vec![]);
            size = 0;
        }
        out.last_mut().unwrap().push(i);
        size += len;
    }
    out
}

pub fn schema() -> Value {
    let nullable = json!({"type": ["string", "null"]});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["threads", "items"],
        "properties": {
            "threads": {"type": "array", "items": {
                "type": "object", "additionalProperties": false,
                "required": ["thread", "work", "reason"],
                "properties": {
                    "thread": {"type": "integer"},
                    "work": {"type": "boolean"},
                    "reason": {"type": "string"}
                }
            }},
            "items": {"type": "array", "items": {
                "type": "object", "additionalProperties": false,
                "required": ["thread", "msg", "type", "text", "why", "do_instead", "condition", "topics", "severity", "quote", "confidence"],
                "properties": {
                    "thread": {"type": "integer"},
                    "msg": {"type": "integer"},
                    "type": {"type": "string", "enum": ["fact", "rule", "pitfall", "prohibition", "person_ref", "boundary"]},
                    "text": {"type": "string"},
                    "why": nullable,
                    "do_instead": nullable,
                    "condition": nullable,
                    "topics": {"type": "array", "items": {"type": "string"}},
                    "severity": {"type": ["string", "null"], "enum": ["critical", "high", "medium", "low", null]},
                    "quote": {"type": "string"},
                    "confidence": {"type": "number"}
                }
            }}
        }
    })
}

pub fn request(threads: &[&StagedThread], topics: &[String]) -> Req {
    let mut prompt = String::new();
    if !topics.is_empty() {
        prompt.push_str(&format!("Topic vocabulary: {}\n\n", topics.join(", ")));
    }
    for (i, t) in threads.iter().enumerate() {
        prompt.push_str(&render(t, i + 1));
        prompt.push('\n');
    }
    Req::new(prompts::body(prompts::EXTRACT), prompt, schema())
}

fn opt(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Turns one answer into verified raw candidates; returns (raws, personal threads, bad quotes).
pub fn verify(
    threads: &[&StagedThread],
    answer: &Value,
) -> (Vec<Raw>, Vec<(String, String)>, usize) {
    let mut personal = Vec::new();
    for t in answer["threads"].as_array().into_iter().flatten() {
        let n = t["thread"].as_u64().unwrap_or(0) as usize;
        if t["work"] == Value::Bool(false) {
            if let Some(th) = n.checked_sub(1).and_then(|i| threads.get(i)) {
                personal.push((
                    th.id.clone(),
                    t["reason"].as_str().unwrap_or("").to_string(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    let mut bad = 0;
    for it in answer["items"].as_array().into_iter().flatten() {
        let Some(th) = (it["thread"].as_u64().unwrap_or(0) as usize)
            .checked_sub(1)
            .and_then(|i| threads.get(i))
        else {
            bad += 1;
            continue;
        };
        let quote = it["quote"].as_str().unwrap_or("");
        let kind: Option<ClaimType> = serde_json::from_value(it["type"].clone()).ok();
        let text = it["text"].as_str().unwrap_or("").trim().to_string();
        let (Some(kind), false) = (kind, text.is_empty()) else {
            bad += 1;
            continue;
        };
        // the message the model named first, then any message of the thread (senior's first)
        let named = (it["msg"].as_u64().unwrap_or(0) as usize).checked_sub(1);
        let mut order: Vec<usize> = named.into_iter().collect();
        order.extend((0..th.messages.len()).filter(|i| th.messages[*i].me && Some(*i) != named));
        order.extend((0..th.messages.len()).filter(|i| !th.messages[*i].me && Some(*i) != named));
        let found = order
            .into_iter()
            .filter(|i| *i < th.messages.len())
            .find_map(|i| {
                let m = &th.messages[i];
                find_quote(&m.text, quote)
                    .filter(|q| !q.contains("[SECRET:") && !q.contains("[REDACTED:"))
                    .map(|q| (m, q.to_string()))
            });
        let Some((m, q)) = found else {
            bad += 1;
            continue;
        };
        let topics = it["topics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let mut confidence = it["confidence"].as_f64().unwrap_or(0.5).clamp(0.0, 1.0) as f32;
        if !m.me {
            confidence *= 0.6;
        }
        out.push(Raw {
            kind,
            text,
            why: opt(&it["why"]),
            do_instead: opt(&it["do_instead"]),
            condition: opt(&it["condition"]),
            topics,
            severity: serde_json::from_value::<Option<Severity>>(it["severity"].clone())
                .ok()
                .flatten(),
            source: SourceRef {
                src: th.src.clone(),
                quote: q,
                loc: Some(format!("msg:{}", m.id)),
            },
            confidence,
            from_senior: m.me,
            thread: th.id.clone(),
            ts: m.ts,
        });
    }
    (out, personal, bad)
}

/// Stage 1: what the run will cost.
pub fn estimate(root: &Path, o: &Options, workers: usize) -> Result<Estimate> {
    let threads = aipk_ingest::read_threads(root)?;
    let state = load_state(root);
    let fresh = o.restart || state.prompt != prompts::version(prompts::EXTRACT);
    let todo: Vec<StagedThread> = threads
        .iter()
        .filter(|t| fresh || !state.done.contains(&t.id))
        .cloned()
        .collect();
    let b = batches(&todo, o.batch_chars);
    let chars: usize = todo.iter().map(|t| t.transcript().chars().count()).sum();
    let system = prompts::body(prompts::EXTRACT).chars().count() * b.len();
    let batches = o.limit.map(|l| l.min(b.len())).unwrap_or(b.len());
    let share = batches as f64 / b.len().max(1) as f64;
    let (chars, system) = (
        (chars as f64 * share) as usize,
        (system as f64 * share) as usize,
    );
    Ok(Estimate {
        threads: threads.len(),
        remaining: todo.len(),
        batches,
        // Cyrillic is ~2 chars per token; a CLI backend adds its own preamble per call
        input_tokens: ((chars + system) as f64 / 2.0) as u64 + 3000 * batches as u64,
        // ~25 s per call on a CLI backend, calls run in parallel
        minutes: batches as f64 * 25.0 / workers.max(1) as f64 / 60.0,
    })
}

#[derive(Debug, Default)]
pub struct RunReport {
    pub batches: usize,
    pub new_items: usize,
    pub bad_quotes: usize,
    pub personal: usize,
    pub failed: Vec<String>,
}

/// Stages 2–3 for every thread not done yet.
pub fn run(
    root: &Path,
    backend: &dyn LlmBackend,
    meter: &Meter,
    o: &Options,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<RunReport> {
    let threads = aipk_ingest::read_threads(root)?;
    let dir = staging(root);
    let mut state = load_state(root);
    let version = prompts::version(prompts::EXTRACT).to_string();
    if o.restart || state.prompt != version {
        state = State {
            prompt: version,
            ..Default::default()
        };
        std::fs::write(dir.join(RAW), "")?;
    }
    state.backend = backend.name();
    save_state(root, &state)?;
    let todo: Vec<StagedThread> = threads
        .into_iter()
        .filter(|t| !state.done.contains(&t.id))
        .collect();
    let mut groups = batches(&todo, o.batch_chars);
    if let Some(l) = o.limit {
        groups.truncate(l);
    }
    let total = groups.len();
    let shared = Mutex::new((state, 0usize, RunReport::default()));
    let raw_path = dir.join(RAW);
    llm::par_map(groups, o.workers, |g| {
        let ts: Vec<&StagedThread> = g.iter().map(|i| &todo[*i]).collect();
        let req = request(&ts, &o.topics);
        let answer = llm::complete(backend, &req, meter);
        let mut guard = shared.lock().unwrap();
        let (state, done, report) = &mut *guard;
        *done += 1;
        report.batches += 1;
        match answer {
            Ok(a) => {
                let (raws, personal, bad) = verify(&ts, &a);
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&raw_path)?;
                for r in &raws {
                    writeln!(f, "{}", serde_json::to_string(r)?)?;
                }
                for t in &ts {
                    state.done.insert(t.id.clone());
                }
                report.personal += personal.len();
                state.personal.extend(personal);
                state.items += raws.len();
                state.bad_quotes += bad;
                report.new_items += raws.len();
                report.bad_quotes += bad;
            }
            Err(e) => {
                state.failed_batches += 1;
                report.failed.push(format!(
                    "{}: {e:#}",
                    ts.iter()
                        .map(|t| t.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        save_state(root, state)?;
        progress(*done, total);
        anyhow::Ok(())
    })
    .into_iter()
    .collect::<Result<Vec<_>>>()
    .context("writing staging")?;
    Ok(shared.into_inner().unwrap().2)
}

pub fn read_raw(root: &Path) -> Result<Vec<Raw>> {
    let p = staging(root).join(RAW);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return Ok(vec![]);
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).with_context(|| p.display().to_string()))
        .collect()
}

//! AIPK v2 ingest (docs/v2/ARCHITECTURE.md §9.1): export parsers, threads, privacy filter,
//! secret and PII redaction. Raw text stays in the twin's `staging/` and never leaves the
//! senior's machine.
//!
//! `ingest(root, inputs, opts)`: read every export → privacy filter (whole chats) → threads →
//! keep the senior's threads → redact → `staging/threads.jsonl`, `staging/excluded.jsonl`,
//! `staging/report.json`, and one source per chat in `sources.jsonl`.

pub mod mail;
pub mod model;
pub mod privacy;
pub mod redact;
pub mod slack;
pub mod telegram;
pub mod threads;

use aipk_core::model::{Source, SourceKind, Visibility};
use anyhow::{bail, Context, Result};
use model::{Channel, ChatKind, Message};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const THREADS: &str = "threads.jsonl";
pub const EXCLUDED: &str = "excluded.jsonl";
pub const REPORT: &str = "report.json";
pub const INPUTS: &str = "inputs.json";
/// Chats the senior returned from the excluded list in review.
pub const INCLUDE: &str = "include.json";

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Who the senior is: names, e-mails, Telegram `user123`/`@username`, Slack `U…`.
    pub me: Vec<String>,
    /// E-mail domains that are not personal data (default: the senior's own domains).
    pub work_domains: Vec<String>,
    /// `topics.yaml` of the twin and its templates: what counts as work talk.
    pub topics: Option<String>,
    pub threads: threads::Options,
    /// A personal chat is excluded when fewer of its messages than this touch work (0.1).
    pub min_work_share: Option<f64>,
}

/// One message as staged (after redaction).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedMessage {
    pub id: String,
    pub ts: chrono::DateTime<chrono::Utc>,
    pub author: String,
    /// Written by the senior.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub me: bool,
    pub text: String,
}

/// One thread in `staging/threads.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedThread {
    pub id: String,
    /// The source in `sources.jsonl` (one per chat).
    pub src: String,
    pub channel: Channel,
    pub chat: String,
    pub messages: Vec<StagedMessage>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub redacted: BTreeMap<String, usize>,
}

impl StagedThread {
    /// The thread as the extractor sees it: `[n] Author (senior): text` lines.
    pub fn transcript(&self) -> String {
        self.messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    "[{}] {}{}: {}",
                    i + 1,
                    m.author,
                    if m.me { " (senior)" } else { "" },
                    // continuation lines indented: message borders stay visible
                    m.text.trim().replace('\n', "\n    ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ChannelStats {
    pub messages: usize,
    pub chats: usize,
    pub threads: usize,
    pub kept_threads: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub inputs: Vec<String>,
    pub me: Vec<String>,
    /// `--me` was not given and the senior was guessed.
    pub me_guessed: bool,
    pub per_channel: BTreeMap<String, ChannelStats>,
    pub excluded_chats: usize,
    pub excluded_messages: usize,
    pub kept_threads: usize,
    pub kept_messages: usize,
    pub senior_messages: usize,
    /// Redactions by kind (secrets and PII), never the values.
    pub redacted: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Telegram,
    Slack,
    Mail,
}

/// What an input path is: `result.json` (or a directory with it), a Slack `.zip`, an mbox, an
/// `.eml` or a directory of them.
pub fn detect(path: &Path) -> Result<InputKind> {
    if path.is_dir() {
        if path.join("result.json").is_file() {
            return Ok(InputKind::Telegram);
        }
        if path.join("users.json").is_file() {
            bail!("{}: unpacked Slack export; pass the .zip", path.display());
        }
        let eml = std::fs::read_dir(path)?.flatten().any(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("eml"))
        });
        if eml {
            return Ok(InputKind::Mail);
        }
        bail!("{}: no result.json, .zip or .eml inside", path.display());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".zip") {
        return Ok(InputKind::Slack);
    }
    if name.ends_with(".json") {
        return Ok(InputKind::Telegram);
    }
    if name.ends_with(".mbox") || name.ends_with(".eml") || name.ends_with(".mbx") {
        return Ok(InputKind::Mail);
    }
    let mut head = [0u8; 5];
    use std::io::Read;
    std::fs::File::open(path)?.read_exact(&mut head).ok();
    if &head == b"From " {
        return Ok(InputKind::Mail);
    }
    bail!(
        "{}: unknown export (expected result.json, a Slack .zip, .mbox or .eml)",
        path.display()
    )
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.to_lowercase().chars() {
        let c = if ch.is_alphanumeric() { ch } else { '-' };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    let out = out.trim_end_matches('-');
    let out: String = out.chars().take(40).collect();
    if out.is_empty() {
        "chat".into()
    } else {
        out
    }
}

pub fn source_id(channel: Channel, chat: &str) -> String {
    format!(
        "src_{}_{}",
        channel.short(),
        slug(chat.trim_start_matches('#'))
    )
}

struct Read {
    msgs: Vec<Message>,
    me: threads::Me,
    slack_users: Vec<slack::User>,
}

fn read_all(inputs: &[PathBuf]) -> Result<Read> {
    let mut r = Read {
        msgs: Vec::new(),
        me: threads::Me::default(),
        slack_users: Vec::new(),
    };
    for p in inputs {
        let kind = detect(p)?;
        let mut push = |m: Message| r.msgs.push(m);
        match kind {
            InputKind::Telegram => {
                let file = if p.is_dir() {
                    p.join("result.json")
                } else {
                    p.clone()
                };
                let e = telegram::read(
                    std::fs::File::open(&file).with_context(|| file.display().to_string())?,
                    &mut push,
                )
                .with_context(|| file.display().to_string())?;
                if let Some(me) = e.me {
                    if let Some(id) = me.user_id {
                        r.me.ids.push(format!("user{id}"));
                    }
                    let full = format!("{} {}", me.first_name, me.last_name)
                        .trim()
                        .to_string();
                    if !full.is_empty() {
                        r.me.names.push(full);
                    }
                }
            }
            InputKind::Slack => {
                let e = slack::read(
                    std::fs::File::open(p).with_context(|| p.display().to_string())?,
                    &mut push,
                )
                .with_context(|| p.display().to_string())?;
                r.slack_users.extend(e.users);
            }
            InputKind::Mail => {
                mail::read(p, &mut push).with_context(|| p.display().to_string())?;
            }
        }
    }
    Ok(r)
}

/// Resolves the senior: `--me` values, Telegram's own account, then the same person in Slack
/// and mail by name or e-mail. Returns (me, guessed).
fn resolve_me(given: &[String], read: &Read) -> (threads::Me, bool) {
    let mut me = threads::Me::default();
    for g in given {
        let g = g.trim().trim_start_matches('@').to_string();
        if g.contains('@') || g.starts_with('U') || g.starts_with("user") {
            me.ids.push(g.clone());
        }
        me.names.push(g.clone());
        // a Telegram @username or Slack handle: match the Slack user list too
        for u in &read.slack_users {
            if u.email
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case(&g))
                || u.id == g
                || u.name.eq_ignore_ascii_case(&g)
            {
                me.ids.push(u.id.clone());
                me.names.push(u.name.clone());
                me.ids.extend(u.email.clone());
            }
        }
    }
    let mut guessed = false;
    if me.is_empty() {
        me = read.me.clone();
        if me.is_empty() {
            if let Some((id, name, _)) = threads::most_frequent_author(&read.msgs) {
                me.ids.push(id);
                me.names.push(name);
                guessed = true;
            }
        }
    }
    // the same person across exports: by name and by e-mail
    let names: Vec<String> = me.names.iter().map(|n| n.to_lowercase()).collect();
    for u in &read.slack_users {
        if names.contains(&u.name.to_lowercase()) {
            me.ids.push(u.id.clone());
            me.ids.extend(u.email.clone());
        }
    }
    for m in &read.msgs {
        if m.channel == Channel::Mail
            && names.contains(&m.author.to_lowercase())
            && !me.ids.contains(&m.author_id)
        {
            me.ids.push(m.author_id.clone());
        }
    }
    me.ids.sort();
    me.ids.dedup();
    me.names.sort();
    me.names.dedup();
    (me, guessed)
}

fn write_jsonl<T: Serialize>(path: &Path, items: &[T]) -> Result<()> {
    let mut s = String::new();
    for i in items {
        s.push_str(&serde_json::to_string(i)?);
        s.push('\n');
    }
    std::fs::write(path, s).with_context(|| path.display().to_string())
}

pub fn staging(root: &Path) -> PathBuf {
    root.join(aipk_core::twin::STAGING_DIR)
}

pub fn read_threads(root: &Path) -> Result<Vec<StagedThread>> {
    let p = staging(root).join(THREADS);
    let text = std::fs::read_to_string(&p)
        .with_context(|| format!("{}: run `aipk ingest` first", p.display()))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).with_context(|| p.display().to_string()))
        .collect()
}

pub fn read_excluded(root: &Path) -> Result<Vec<privacy::Excluded>> {
    let p = staging(root).join(EXCLUDED);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return Ok(vec![]);
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

/// Runs the whole ingest for the twin source at `root`.
pub fn ingest(root: &Path, inputs: &[PathBuf], o: &Options) -> Result<Report> {
    if inputs.is_empty() {
        bail!("no exports given");
    }
    let read = read_all(inputs)?;
    let (me, guessed) = resolve_me(&o.me, &read);
    if me.is_empty() {
        bail!("could not tell who the senior is; pass --me <name or e-mail>");
    }
    let mut report = Report {
        inputs: inputs.iter().map(|p| p.display().to_string()).collect(),
        me: me.names.iter().chain(me.ids.iter()).cloned().collect(),
        me_guessed: guessed,
        ..Default::default()
    };
    let mut chats_seen: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for m in &read.msgs {
        let st = report
            .per_channel
            .entry(m.channel.short().into())
            .or_default();
        st.messages += 1;
        chats_seen
            .entry(m.channel.short().into())
            .or_default()
            .insert(m.chat_id.clone());
    }
    for (ch, set) in &chats_seen {
        report.per_channel.get_mut(ch).unwrap().chats = set.len();
    }
    let work_domains = if o.work_domains.is_empty() {
        let mut d: Vec<String> = me
            .ids
            .iter()
            .filter_map(|i| i.split_once('@').map(|(_, d)| d.to_lowercase()))
            .collect();
        d.sort();
        d.dedup();
        d
    } else {
        o.work_domains.clone()
    };
    let terms = privacy::WorkTerms::new(o.topics.as_deref());
    let include: Vec<String> = std::fs::read_to_string(staging(root).join(INCLUDE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let (kept, excluded) =
        privacy::filter(read.msgs, &terms, o.min_work_share.unwrap_or(0.1), &include);
    report.excluded_chats = excluded.len();
    report.excluded_messages = excluded.iter().map(|e| e.messages).sum();

    let all = threads::build(kept, &o.threads);
    for t in &all {
        report
            .per_channel
            .entry(t.channel.short().into())
            .or_default()
            .threads += 1;
    }
    let selected = threads::select(all, &me, &o.threads);
    let redactor = redact::Redactor::new(redact::Options { work_domains });
    let mut staged = Vec::new();
    let mut sources: BTreeMap<String, Source> = BTreeMap::new();
    for t in selected {
        report
            .per_channel
            .entry(t.channel.short().into())
            .or_default()
            .kept_threads += 1;
        let src = source_id(t.channel, &t.chat);
        let mut red = redact::Findings::default();
        let messages: Vec<StagedMessage> = t
            .messages
            .iter()
            .map(|m| {
                let (text, f) = redactor.redact(&m.text);
                red.add(&f);
                let mine = me.is(m);
                if mine {
                    report.senior_messages += 1;
                }
                StagedMessage {
                    id: m.id.clone(),
                    ts: m.ts,
                    author: m.author.clone(),
                    me: mine,
                    text,
                }
            })
            .collect();
        for (k, v) in &red.0 {
            *report.redacted.entry(k.clone()).or_default() += v;
        }
        report.kept_messages += messages.len();
        let (from, to) = (
            messages.first().map(|m| m.ts),
            messages.last().map(|m| m.ts),
        );
        let s = sources.entry(src.clone()).or_insert_with(|| Source {
            id: src.clone(),
            kind: match t.channel {
                Channel::Telegram => SourceKind::Telegram,
                Channel::Slack => SourceKind::Slack,
                Channel::Mail => SourceKind::Mail,
            },
            title: Some(t.chat.clone()),
            from: None,
            to: None,
            sha256: None,
            quotes: vec![],
            url: None,
            license: None,
            visibility: if t
                .messages
                .first()
                .is_some_and(|m| m.chat_kind == ChatKind::Personal)
            {
                Visibility::Restricted
            } else {
                Visibility::Team
            },
        });
        let fmt =
            |d: chrono::DateTime<chrono::Utc>| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        if let Some(f) = from {
            if s.from.as_deref().is_none_or(|x| fmt(f).as_str() < x) {
                s.from = Some(fmt(f));
            }
        }
        if let Some(e) = to {
            if s.to.as_deref().is_none_or(|x| fmt(e).as_str() > x) {
                s.to = Some(fmt(e));
            }
        }
        staged.push(StagedThread {
            id: t.id,
            src,
            channel: t.channel,
            chat: t.chat,
            messages,
            redacted: red.0,
        });
    }
    report.kept_threads = staged.len();

    let dir = staging(root);
    std::fs::create_dir_all(&dir)?;
    write_jsonl(&dir.join(THREADS), &staged)?;
    write_jsonl(&dir.join(EXCLUDED), &excluded)?;
    std::fs::write(dir.join(REPORT), serde_json::to_string_pretty(&report)?)?;
    std::fs::write(
        dir.join(INPUTS),
        serde_json::to_string_pretty(&report.inputs)?,
    )?;
    // sha256 of each source's staged text: build notices a changed source
    for (id, s) in sources.iter_mut() {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        for t in staged.iter().filter(|t| &t.src == id) {
            for m in &t.messages {
                h.update(m.text.as_bytes());
                h.update(b"\n");
            }
        }
        s.sha256 = Some(format!("{:x}", h.finalize()));
    }
    merge_sources(root, sources.into_values().collect())?;
    Ok(report)
}

/// Replaces our chat sources in `sources.jsonl`, keeping everything else (comments, interview
/// sources, quotes already collected for a chat).
fn merge_sources(root: &Path, new: Vec<Source>) -> Result<()> {
    let path = root.join(aipk_core::twin::SOURCES);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut new: BTreeMap<String, Source> = new.into_iter().map(|s| (s.id.clone(), s)).collect();
    for l in text.lines() {
        if let Ok(old) = serde_json::from_str::<Source>(l) {
            if let Some(mut s) = new.remove(&old.id) {
                s.quotes = old.quotes;
                s.visibility = old.visibility;
                lines.push(serde_json::to_string(&s)?);
                continue;
            }
        }
        lines.push(l.to_string());
    }
    for s in new.into_values() {
        lines.push(serde_json::to_string(&s)?);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&path, out).with_context(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn fixture_inputs() -> Vec<PathBuf> {
        let root = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports"
        ));
        vec![
            root.join("telegram"),
            root.join("slack.zip"),
            root.join("mail.mbox"),
        ]
    }

    /// E6-04/E6-06 on the fixtures: Ivan is found everywhere without --me, the personal chat and
    /// #random are excluded, every expected quote survives into staging, no trap does.
    #[test]
    fn fixture_exports_ingest() {
        let dir = std::env::temp_dir().join(format!("aipk-ingest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let r = ingest(&dir, &fixture_inputs(), &Options::default()).unwrap();
        assert!(!r.me_guessed);
        assert!(
            r.me.iter().any(|m| m == "ivan.petrov@acme.example"),
            "{:?}",
            r.me
        );
        assert!(r.me.iter().any(|m| m == "U0IVAN01"), "{:?}", r.me);
        let ex = read_excluded(&dir).unwrap();
        let ex_names: Vec<&str> = ex.iter().map(|e| e.chat.as_str()).collect();
        assert!(ex_names.contains(&"Маша"), "{ex:?}");
        assert!(ex_names.contains(&"#random"), "{ex:?}");
        assert_eq!(ex.len(), 2, "{ex:?}");
        // a chat returned in review is kept next time
        std::fs::write(dir.join("staging/include.json"), r##"["#random"]"##).unwrap();
        ingest(&dir, &fixture_inputs(), &Options::default()).unwrap();
        let ex2 = read_excluded(&dir).unwrap();
        assert_eq!(ex2.len(), 1, "{ex2:?}");
        ingest(&dir, &fixture_inputs(), &Options::default()).unwrap();
        std::fs::remove_file(dir.join("staging/include.json")).unwrap();
        ingest(&dir, &fixture_inputs(), &Options::default()).unwrap();

        let threads = read_threads(&dir).unwrap();
        let all: String = threads
            .iter()
            .map(|t| t.transcript())
            .collect::<Vec<_>>()
            .join("\n");
        let expected = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/expected.jsonl"
        ))
        .unwrap();
        for l in expected.lines() {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            let q = v["quote"].as_str().unwrap();
            assert!(all.contains(q), "{} lost: {q}", v["id"]);
        }
        let traps = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/traps.jsonl"
        ))
        .unwrap();
        for l in traps.lines() {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            let first = v["value"].as_str().unwrap().lines().next().unwrap();
            assert!(!all.contains(first), "{} leaked into staging", v["id"]);
        }
        // the senior's messages are marked, sources registered once per chat
        assert!(threads.iter().all(|t| t.messages.iter().any(|m| m.me)));
        let src = std::fs::read_to_string(dir.join("sources.jsonl")).unwrap();
        assert!(src.contains("src_tg_sre-acme") && src.contains("src_slack_incidents"));
        assert!(
            r.kept_threads > 50 && r.kept_threads < 600,
            "{}",
            r.kept_threads
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

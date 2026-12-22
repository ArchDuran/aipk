//! Threads and the senior's part in them (E6-04).
//!
//! Explicit threads first (Slack `thread_ts`, mail `References`/`In-Reply-To`), then, per chat,
//! time windows (a gap longer than `window` starts a new one) joined by reply links (Telegram
//! `reply_to`). A thread is kept when the senior wrote at least one substantive message in it
//! (≥ `min_words` words); long windows are cut to `context` messages before the senior's first
//! word and everything after.

use crate::model::{words, Channel, Message};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone)]
pub struct Options {
    pub window: chrono::Duration,
    pub min_words: usize,
    pub context: usize,
    /// At most this many messages per thread (the rest of a very long thread is cut).
    pub max_len: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            window: chrono::Duration::minutes(30),
            min_words: 4,
            context: 8,
            max_len: 60,
        }
    }
}

/// Who the senior is in the exports.
#[derive(Debug, Clone, Default)]
pub struct Me {
    pub ids: Vec<String>,
    pub names: Vec<String>,
}

impl Me {
    pub fn is(&self, m: &Message) -> bool {
        self.ids
            .iter()
            .any(|i| i.eq_ignore_ascii_case(&m.author_id))
            || self
                .names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(m.author.trim()))
    }
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.names.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct Thread {
    pub id: String,
    pub channel: Channel,
    pub chat: String,
    pub chat_id: String,
    pub messages: Vec<Message>,
}

struct Dsu(Vec<usize>);

impl Dsu {
    fn find(&mut self, x: usize) -> usize {
        let p = self.0[x];
        if p == x {
            return x;
        }
        let r = self.find(p);
        self.0[x] = r;
        r
    }
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b)] = a.min(b);
        }
    }
}

/// Groups messages into threads (all of them; selection is [`select`]).
pub fn build(mut msgs: Vec<Message>, o: &Options) -> Vec<Thread> {
    msgs.sort_by(|a, b| {
        (a.channel.short(), &a.chat_id, a.ts).cmp(&(b.channel.short(), &b.chat_id, b.ts))
    });
    let mut by_chat: BTreeMap<(Channel, String), Vec<Message>> = BTreeMap::new();
    for m in msgs {
        // explicit threads are their own "chat" for grouping
        let key = match &m.thread {
            Some(t) => (m.channel, format!("{}#{t}", m.chat_id)),
            None => (m.channel, m.chat_id.clone()),
        };
        by_chat.entry(key).or_default().push(m);
    }
    let mut out = Vec::new();
    for ((channel, key), list) in by_chat {
        if key.contains('#') {
            let first = &list[0];
            out.push(Thread {
                id: format!("{}:{}", channel.short(), key),
                channel,
                chat: first.chat.clone(),
                chat_id: first.chat_id.clone(),
                messages: list,
            });
            continue;
        }
        // windows + reply links
        let n = list.len();
        let mut dsu = Dsu((0..n).collect());
        for i in 1..n {
            if list[i].ts - list[i - 1].ts <= o.window {
                dsu.union(i - 1, i);
            }
        }
        let index: HashMap<&str, usize> = list
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.as_str(), i))
            .collect();
        for (i, m) in list.iter().enumerate() {
            if let Some(j) = m.reply_to.as_deref().and_then(|r| index.get(r)) {
                dsu.union(i, *j);
            }
        }
        let mut groups: BTreeMap<usize, Vec<Message>> = BTreeMap::new();
        for (i, m) in list.into_iter().enumerate() {
            groups.entry(dsu.find(i)).or_default().push(m);
        }
        for (_, g) in groups {
            let first = &g[0];
            out.push(Thread {
                id: format!("{}:{}", channel.short(), first.id),
                channel,
                chat: first.chat.clone(),
                chat_id: first.chat_id.clone(),
                messages: g,
            });
        }
    }
    out
}

/// Keeps threads where the senior said something substantive, trimmed around it.
pub fn select(threads: Vec<Thread>, me: &Me, o: &Options) -> Vec<Thread> {
    threads
        .into_iter()
        .filter_map(|mut t| {
            let first = t
                .messages
                .iter()
                .position(|m| me.is(m) && words(&m.text) >= o.min_words)?;
            let start = first.saturating_sub(o.context);
            let end = (start + o.max_len).max(first + 1).min(t.messages.len());
            t.messages = t.messages[start..end].to_vec();
            Some(t)
        })
        .collect()
}

/// The most frequent author: the senior's best guess when `--me` is not given.
pub fn most_frequent_author(msgs: &[Message]) -> Option<(String, String, usize)> {
    let mut c: HashMap<(&str, &str), usize> = HashMap::new();
    for m in msgs {
        if !m.author_id.is_empty() {
            *c.entry((m.author_id.as_str(), m.author.as_str()))
                .or_default() += 1;
        }
    }
    c.into_iter()
        .max_by_key(|(k, n)| (*n, std::cmp::Reverse(k.0)))
        .map(|((id, name), n)| (id.to_string(), name.to_string(), n))
}

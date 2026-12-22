//! The privacy filter (E6-06): personal chats without work talk and chit-chat channels are
//! excluded before anything else happens to them; each exclusion is written with its reason.

use crate::model::{ChatKind, Message};
use std::collections::BTreeMap;

/// Work vocabulary: the template taxonomy (canon topics and synonyms) plus common terms.
#[derive(Debug, Clone)]
pub struct WorkTerms(Vec<String>);

const BUILTIN: &[&str] = &[
    "прод",
    "prod",
    "stage",
    "деплой",
    "релиз",
    "кластер",
    "сервер",
    "нода",
    "под",
    "база",
    "бэкап",
    "инцидент",
    "алерт",
    "мониторинг",
    "логи",
    "конфиг",
    "докер",
    "docker",
    "kubectl",
    "k8s",
    "helm",
    "terraform",
    "postgres",
    "redis",
    "kafka",
    "nginx",
    "ingress",
    "миграция",
    "дежурство",
    "pr",
    "мр",
    "ревью",
    "тикет",
    "jira",
    "pipeline",
    "ci",
    "rollback",
    "откат",
    "latency",
    "api",
    "production",
    "staging",
    "deploy",
    "release",
    "cluster",
    "server",
    "node",
    "database",
    "backup",
    "incident",
    "alert",
    "monitoring",
    "logs",
    "config",
    "migration",
    "on-call",
    "oncall",
    "review",
    "ticket",
    "outage",
    "postmortem",
    "replica",
    "service",
];

impl WorkTerms {
    /// `topics.yaml` text (`canon: [syn, …]` lines) adds to the built-in list.
    pub fn new(topics_yaml: Option<&str>) -> WorkTerms {
        let mut v: Vec<String> = BUILTIN.iter().map(|s| s.to_string()).collect();
        if let Some(t) = topics_yaml {
            for line in t.lines().filter(|l| !l.trim_start().starts_with('#')) {
                if let Some((k, rest)) = line.split_once(':') {
                    v.push(k.trim().to_lowercase());
                    for w in rest
                        .trim()
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .split(',')
                    {
                        let w = w.trim().trim_matches('"').to_lowercase();
                        if w.chars().count() >= 3 {
                            v.push(w);
                        }
                    }
                }
            }
        }
        v.sort();
        v.dedup();
        WorkTerms(v)
    }

    pub fn hits(&self, text: &str) -> bool {
        let lower = text.to_lowercase();
        lower
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .any(|w| {
                !w.is_empty()
                    && self
                        .0
                        .iter()
                        .any(|t| w == t || (t.chars().count() >= 5 && w.starts_with(t.as_str())))
            })
    }
}

const NOISE_CHANNELS: &[&str] = &[
    "random",
    "offtopic",
    "off-topic",
    "flood",
    "fun",
    "болталка",
    "флуд",
    "оффтоп",
    "watercooler",
    "kitchen",
    "food",
];

/// A whole chat that goes to `excluded.jsonl`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Excluded {
    pub channel: crate::model::Channel,
    pub chat: String,
    pub messages: usize,
    pub reason: String,
}

/// Splits messages into kept and excluded chats.
/// `include`: chats the senior returned in review (`staging/include.json`); never excluded.
pub fn filter(
    msgs: Vec<Message>,
    terms: &WorkTerms,
    min_work_share: f64,
    include: &[String],
) -> (Vec<Message>, Vec<Excluded>) {
    let mut by_chat: BTreeMap<(String, String), Vec<Message>> = BTreeMap::new();
    for m in msgs {
        by_chat
            .entry((m.channel.short().to_string(), m.chat_id.clone()))
            .or_default()
            .push(m);
    }
    let mut kept = Vec::new();
    let mut excluded = Vec::new();
    for (_, list) in by_chat {
        let first = &list[0];
        let name = first.chat.trim_start_matches('#').to_lowercase();
        let reason = if include.contains(&first.chat) {
            None
        } else if first.chat_kind == ChatKind::Channel || first.chat_kind == ChatKind::Group {
            NOISE_CHANNELS
                .contains(&name.as_str())
                .then(|| format!("channel \"{}\" has no work topics", first.chat))
        } else if first.chat_kind == ChatKind::Personal {
            let work = list.iter().filter(|m| terms.hits(&m.text)).count();
            let share = work as f64 / list.len() as f64;
            (share < min_work_share).then(|| {
                format!(
                    "personal chat: {:.0}% work messages (threshold {:.0}%)",
                    share * 100.0,
                    min_work_share * 100.0
                )
            })
        } else {
            None
        };
        match reason {
            Some(reason) => excluded.push(Excluded {
                channel: first.channel,
                chat: first.chat.clone(),
                messages: list.len(),
                reason,
            }),
            None => kept.extend(list),
        }
    }
    (kept, excluded)
}

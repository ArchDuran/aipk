//! Slack workspace export (zip) (E6-02).
//!
//! Layout (Slack "Export data", standard export): `users.json` (`id`, `name`, `real_name`,
//! `profile.{real_name, display_name, email}`), `channels.json` / `groups.json` / `mpims.json` /
//! `dms.json` (`id`, `name` or `members`), and one directory per conversation with a file per day
//! `<name>/<YYYY-MM-DD>.json`: `[{type: "message", subtype?, user, text, ts, thread_ts?,
//! user_profile?}]`. Replies carry the root's `thread_ts`. Markup: `<@U123>` → `@name`,
//! `<#C1|name>` → `#name`, `<https://x|label>` → `label (https://x)`, `&lt; &gt; &amp;`.
//! Join/leave and bot noise subtypes are skipped.

use crate::model::{Channel, ChatKind, Message};
use anyhow::{Context, Result};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek};

#[derive(Debug, Clone, Default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug, Default)]
pub struct Export {
    pub users: Vec<User>,
    pub messages: usize,
    pub conversations: usize,
    pub skipped: usize,
}

const SKIP_SUBTYPES: &[&str] = &[
    "channel_join",
    "channel_leave",
    "group_join",
    "group_leave",
    "channel_topic",
    "channel_purpose",
    "channel_name",
    "pinned_item",
    "bot_add",
    "bot_remove",
    "tombstone",
];

fn read_json<R: Read + Seek>(z: &mut zip::ZipArchive<R>, name: &str) -> Option<Value> {
    let mut f = z.by_name(name).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    serde_json::from_str(&s).ok()
}

fn ts(v: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let (secs, frac) = v.split_once('.').unwrap_or((v, "0"));
    let micros: u32 = format!("{frac:0<6}")[..6].parse().ok()?;
    chrono::DateTime::from_timestamp(secs.parse().ok()?, micros * 1000)
}

struct Markup {
    user: Regex,
    chan: Regex,
    link: Regex,
    special: Regex,
}

impl Markup {
    fn new() -> Markup {
        Markup {
            user: Regex::new(r"<@([UW][A-Z0-9]+)(?:\|[^>]*)?>").unwrap(),
            chan: Regex::new(r"<#[CG][A-Z0-9]+\|([^>]*)>").unwrap(),
            link: Regex::new(r"<((?:https?|mailto):[^>|]+)(?:\|([^>]*))?>").unwrap(),
            special: Regex::new(r"<!(here|channel|everyone)[^>]*>").unwrap(),
        }
    }

    fn plain(&self, text: &str, names: &HashMap<String, String>) -> String {
        let t = self.user.replace_all(text, |c: &regex::Captures| {
            format!("@{}", names.get(&c[1]).map(String::as_str).unwrap_or(&c[1]))
        });
        let t = self.chan.replace_all(&t, "#$1");
        let t = self
            .link
            .replace_all(&t, |c: &regex::Captures| match c.get(2) {
                Some(l) if l.as_str() != &c[1] => format!("{} ({})", l.as_str(), &c[1]),
                _ => c[1].to_string(),
            });
        let t = self.special.replace_all(&t, "@$1");
        t.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    }
}

/// Streams every message of the export into `on`.
pub fn read<R: Read + Seek>(r: R, on: &mut dyn FnMut(Message)) -> Result<Export> {
    let mut z = zip::ZipArchive::new(r).context("not a zip archive (Slack export)")?;
    let mut export = Export::default();
    let users =
        read_json(&mut z, "users.json").context("users.json missing: not a Slack export")?;
    for u in users.as_array().into_iter().flatten() {
        let id = u["id"].as_str().unwrap_or_default().to_string();
        let p = &u["profile"];
        let name = [
            p["real_name"].as_str(),
            u["real_name"].as_str(),
            p["display_name"].as_str(),
            u["name"].as_str(),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_string();
        export.users.push(User {
            id,
            name,
            email: p["email"].as_str().map(String::from),
        });
    }
    let names: HashMap<String, String> = export
        .users
        .iter()
        .map(|u| (u.id.clone(), u.name.clone()))
        .collect();

    // conversation directory → (name, id, kind)
    let mut convs: HashMap<String, (String, String, ChatKind)> = HashMap::new();
    for (file, kind) in [
        ("channels.json", ChatKind::Channel),
        ("groups.json", ChatKind::Group),
        ("mpims.json", ChatKind::Group),
        ("dms.json", ChatKind::Personal),
    ] {
        for c in read_json(&mut z, file)
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let id = c["id"].as_str().unwrap_or_default().to_string();
            let display = match c["name"].as_str() {
                Some(n) => n.to_string(),
                None => c["members"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|m| names.get(m).cloned().unwrap_or_else(|| m.to_string()))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            // DM directories are named by id, channels by name
            let dir = c["name"].as_str().unwrap_or(&id).to_string();
            convs.insert(dir, (display, id, kind));
        }
    }

    let entries = z
        .file_names()
        .map(|n| n.map(|n| n.into_owned()))
        .collect::<Result<Vec<String>, _>>()
        .context("the archive has an unreadable file name")?;
    let mut files: Vec<String> = entries
        .into_iter()
        .filter(|n| n.ends_with(".json") && n.contains('/'))
        .collect();
    files.sort();
    let markup = Markup::new();
    let mut seen_dirs = std::collections::HashSet::new();
    for f in files {
        let dir = f.rsplit_once('/').map(|(d, _)| d).unwrap_or("").to_string();
        let dir_name = dir.rsplit('/').next().unwrap_or(&dir).to_string();
        let (chat, chat_id, kind) = convs
            .get(&dir_name)
            .cloned()
            .unwrap_or_else(|| (dir_name.clone(), dir_name.clone(), ChatKind::Channel));
        if seen_dirs.insert(dir.clone()) {
            export.conversations += 1;
        }
        let Some(day) = read_json(&mut z, &f) else {
            continue;
        };
        for m in day.as_array().into_iter().flatten() {
            let subtype = m["subtype"].as_str().unwrap_or("");
            if m["type"].as_str() != Some("message") || SKIP_SUBTYPES.contains(&subtype) {
                export.skipped += 1;
                continue;
            }
            let Some(when) = m["ts"].as_str().and_then(ts) else {
                export.skipped += 1;
                continue;
            };
            let user = m["user"]
                .as_str()
                .or(m["bot_id"].as_str())
                .unwrap_or_default()
                .to_string();
            let author = names
                .get(&user)
                .cloned()
                .or_else(|| m["user_profile"]["real_name"].as_str().map(String::from))
                .unwrap_or_else(|| user.clone());
            let mut text = markup.plain(m["text"].as_str().unwrap_or(""), &names);
            for file in m["files"].as_array().into_iter().flatten() {
                let n = file["name"].as_str().unwrap_or("файл");
                text.push_str(&format!(" [файл: {n}]"));
            }
            let msg_ts = m["ts"].as_str().unwrap_or_default();
            let thread = m["thread_ts"].as_str().map(|t| format!("{chat_id}/{t}"));
            export.messages += 1;
            on(Message {
                id: format!("{chat_id}/{msg_ts}"),
                channel: Channel::Slack,
                chat: format!("#{chat}"),
                chat_id: chat_id.clone(),
                chat_kind: kind,
                ts: when,
                author,
                author_id: user,
                text: text.trim().to_string(),
                reply_to: None,
                thread,
            });
        }
    }
    Ok(export)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_export_reads() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/slack.zip"
        );
        let mut msgs = Vec::new();
        let e = read(std::fs::File::open(p).unwrap(), &mut |m| msgs.push(m)).unwrap();
        assert_eq!(e.messages, 1000);
        assert_eq!(e.conversations, 5);
        assert!(e
            .users
            .iter()
            .any(|u| u.email.as_deref() == Some("ivan.petrov@acme.example")));
        assert!(
            msgs.iter().all(|m| !m.author.starts_with('U')),
            "names resolved"
        );
        assert!(msgs.iter().filter(|m| m.thread.is_some()).count() > 100);
        assert!(msgs.iter().any(|m| m.chat == "#random"));
    }

    #[test]
    fn markup_becomes_plain_text() {
        let m = Markup::new();
        let names = HashMap::from([("U1".to_string(), "Пётр".to_string())]);
        assert_eq!(
            m.plain(
                "<@U1> глянь <#C9|incidents> и <https://grafana.example/d/x|дашборд> &amp; <!here>",
                &names
            ),
            "@Пётр глянь #incidents и дашборд (https://grafana.example/d/x) & @here"
        );
    }
}

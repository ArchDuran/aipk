//! Telegram Desktop export `result.json` (E6-01), read as a stream: chats and messages are
//! visited one at a time, so a multi-gigabyte export never sits in memory as a JSON tree.
//!
//! Format (Telegram Desktop "Export chat history", JSON): `{"personal_information": {user_id,
//! first_name, last_name, username}, "chats": {"list": [{name, type, id, messages: [{id, type,
//! date_unixtime, from, from_id, text, text_entities, reply_to_message_id, photo, file,
//! media_type, sticker_emoji, …}]}]}}`; a single-chat export is `{name, type, id, messages}`.
//! `text` is a string or a list of strings and entities `{type, text}`; `text_entities` is the
//! same as a flat list. Service messages (`type: "service"`) are skipped. Media become
//! placeholders (`[photo]`, `[file: name]`). Chat fields must come before `messages`, as
//! Telegram writes them.

use crate::model::{Channel, ChatKind, Message};
use anyhow::{Context, Result};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::fmt;
use std::io::Read;

/// The exporting user (`personal_information`): who "me" is in this export.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Me {
    #[serde(default)]
    pub user_id: Option<i64>,
    #[serde(default)]
    pub first_name: String,
    #[serde(default)]
    pub last_name: String,
    #[serde(default)]
    pub username: String,
}

#[derive(Debug, Default)]
pub struct Export {
    pub me: Option<Me>,
    pub messages: usize,
    pub chats: usize,
    pub skipped_service: usize,
}

#[derive(Deserialize)]
struct Raw {
    id: Value,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    date_unixtime: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    from_id: Option<String>,
    #[serde(default)]
    text: Value,
    #[serde(default)]
    text_entities: Option<Vec<Value>>,
    #[serde(default)]
    reply_to_message_id: Option<Value>,
    #[serde(default)]
    photo: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    sticker_emoji: Option<String>,
}

fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `text` as plain text: entity texts concatenated (code blocks kept as they are).
fn flatten(text: &Value, entities: Option<&Vec<Value>>) -> String {
    if let Some(e) = entities {
        if !e.is_empty() {
            return e
                .iter()
                .filter_map(|x| x.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("");
        }
    }
    match text {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p {
                Value::String(s) => s.clone(),
                o => o
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn chat_kind(t: &str) -> ChatKind {
    match t {
        "personal_chat" | "bot_chat" | "saved_messages" => ChatKind::Personal,
        "public_channel" | "private_channel" => ChatKind::Channel,
        _ => ChatKind::Group,
    }
}

struct ChatMeta {
    name: String,
    kind: String,
    id: String,
}

fn convert(r: Raw, chat: &ChatMeta) -> Option<Message> {
    if r.kind != "message" {
        return None;
    }
    let ts = r
        .date_unixtime
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .or_else(|| {
            r.date.as_deref().and_then(|d| {
                chrono::NaiveDateTime::parse_from_str(d, "%Y-%m-%dT%H:%M:%S")
                    .ok()
                    .map(|n| n.and_utc())
            })
        })?;
    let mut text = flatten(&r.text, r.text_entities.as_ref());
    let media = if r.photo.is_some() {
        Some("[photo]".to_string())
    } else if let Some(e) = &r.sticker_emoji {
        Some(format!("[sticker {e}]"))
    } else if r.file.is_some() || r.media_type.is_some() {
        Some(format!(
            "[{}{}]",
            r.media_type.as_deref().unwrap_or("file"),
            r.file_name
                .as_deref()
                .map(|n| format!(": {n}"))
                .unwrap_or_default()
        ))
    } else {
        None
    };
    if let Some(m) = media {
        text = if text.is_empty() {
            m
        } else {
            format!("{m} {text}")
        };
    }
    let name = if chat.name.is_empty() {
        format!("chat {}", chat.id)
    } else {
        chat.name.clone()
    };
    Some(Message {
        id: format!("{}/{}", chat.id, id_str(&r.id)),
        channel: Channel::Telegram,
        chat: name,
        chat_id: chat.id.clone(),
        chat_kind: chat_kind(&chat.kind),
        ts,
        author: r.from.unwrap_or_default(),
        author_id: r.from_id.unwrap_or_default(),
        text,
        reply_to: r
            .reply_to_message_id
            .as_ref()
            .map(|v| format!("{}/{}", chat.id, id_str(v))),
        thread: None,
    })
}

struct Sink<'a> {
    on: &'a mut dyn FnMut(Message),
    export: &'a mut Export,
}

/// `messages: [...]` of one chat.
struct MessagesSeed<'a, 'b> {
    sink: &'b mut Sink<'a>,
    chat: &'b ChatMeta,
}

impl<'de> DeserializeSeed<'de> for MessagesSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for MessagesSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of messages")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(r) = seq.next_element::<Raw>()? {
            match convert(r, self.chat) {
                Some(m) => {
                    self.sink.export.messages += 1;
                    (self.sink.on)(m);
                }
                None => self.sink.export.skipped_service += 1,
            }
        }
        Ok(())
    }
}

/// One chat object: `{name, type, id, messages}`.
struct ChatSeed<'a, 'b> {
    sink: &'b mut Sink<'a>,
}

impl<'de> DeserializeSeed<'de> for ChatSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ChatSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a chat")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut meta = ChatMeta {
            name: String::new(),
            kind: String::new(),
            id: String::new(),
        };
        self.sink.export.chats += 1;
        while let Some(k) = map.next_key::<String>()? {
            match k.as_str() {
                "name" => meta.name = map.next_value::<Option<String>>()?.unwrap_or_default(),
                "type" => meta.kind = map.next_value()?,
                "id" => meta.id = id_str(&map.next_value::<Value>()?),
                "messages" => map.next_value_seed(MessagesSeed {
                    sink: self.sink,
                    chat: &meta,
                })?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// `{"list": [chat…]}`.
struct ChatsSeed<'a, 'b> {
    sink: &'b mut Sink<'a>,
}

impl<'de> DeserializeSeed<'de> for ChatsSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ChatsSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("chats")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(k) = map.next_key::<String>()? {
            if k == "list" {
                map.next_value_seed(ListSeed { sink: self.sink })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct ListSeed<'a, 'b> {
    sink: &'b mut Sink<'a>,
}

impl<'de> DeserializeSeed<'de> for ListSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for ListSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of chats")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq
            .next_element_seed(ChatSeed {
                sink: &mut *self.sink,
            })?
            .is_some()
        {}
        Ok(())
    }
}

/// The top level: a full export or a single chat.
struct RootSeed<'a, 'b> {
    sink: &'b mut Sink<'a>,
}

impl<'de> DeserializeSeed<'de> for RootSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RootSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Telegram export")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        // a single-chat export has the chat fields at the top
        let mut meta = ChatMeta {
            name: String::new(),
            kind: String::new(),
            id: String::new(),
        };
        while let Some(k) = map.next_key::<String>()? {
            match k.as_str() {
                "personal_information" => self.sink.export.me = map.next_value()?,
                "chats" => map.next_value_seed(ChatsSeed {
                    sink: &mut *self.sink,
                })?,
                "name" => meta.name = map.next_value::<Option<String>>()?.unwrap_or_default(),
                "type" => meta.kind = map.next_value()?,
                "id" => meta.id = id_str(&map.next_value::<Value>()?),
                "messages" => {
                    self.sink.export.chats += 1;
                    map.next_value_seed(MessagesSeed {
                        sink: &mut *self.sink,
                        chat: &meta,
                    })?
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// Streams every message of the export into `on`.
pub fn read(r: impl Read, on: &mut dyn FnMut(Message)) -> Result<Export> {
    let mut export = Export::default();
    let mut sink = Sink {
        on,
        export: &mut export,
    };
    let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::new(r));
    RootSeed { sink: &mut sink }
        .deserialize(&mut de)
        .context("not a Telegram Desktop JSON export (result.json)")?;
    Ok(export)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_export_streams() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/telegram/result.json"
        );
        let mut msgs = Vec::new();
        let e = read(std::fs::File::open(p).unwrap(), &mut |m| msgs.push(m)).unwrap();
        assert_eq!(e.chats, 5);
        assert_eq!(e.skipped_service, 1);
        assert_eq!(msgs.len(), 1497);
        assert_eq!(e.me.unwrap().user_id, Some(1000001));
        // the code block (`pre` entity) is part of the text
        assert!(msgs
            .iter()
            .any(|m| m.text.contains("git clone https://ghp_")));
        let replies = msgs.iter().filter(|m| m.reply_to.is_some()).count();
        assert_eq!(replies, 60);
        assert!(msgs
            .iter()
            .any(|m| m.chat == "Маша" && m.chat_kind == ChatKind::Personal));
    }

    #[test]
    fn single_chat_and_media() {
        let j = r#"{"name":"Ops","type":"private_group","id":7,"messages":[
            {"id":1,"type":"message","date":"2024-01-01T10:00:00","from":"A","from_id":"user1","photo":"photos/1.jpg","text":"схема"},
            {"id":2,"type":"message","date_unixtime":"1704103300","from":"B","from_id":"user2","text":[{"type":"bold","text":"важно"}," дальше"],"reply_to_message_id":1}
        ]}"#;
        let mut msgs = Vec::new();
        read(j.as_bytes(), &mut |m| msgs.push(m)).unwrap();
        assert_eq!(msgs[0].text, "[photo] схема");
        assert_eq!(msgs[1].text, "важно дальше");
        assert_eq!(msgs[1].reply_to.as_deref(), Some("7/1"));
    }
}

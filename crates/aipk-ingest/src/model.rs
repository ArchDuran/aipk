//! One message from any export (docs/v2/ARCHITECTURE.md §9.1).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Telegram,
    Slack,
    Mail,
}

impl Channel {
    pub fn short(self) -> &'static str {
        match self {
            Channel::Telegram => "tg",
            Channel::Slack => "slack",
            Channel::Mail => "mail",
        }
    }
}

/// What kind of conversation a message is in: personal chats get the privacy filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Personal,
    Group,
    Channel,
    Mail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Unique within the source: `<chat id>/<message id>` (Telegram), `ts` (Slack), Message-ID (mail).
    pub id: String,
    pub channel: Channel,
    /// Chat, channel or mail subject.
    pub chat: String,
    pub chat_id: String,
    pub chat_kind: ChatKind,
    pub ts: DateTime<Utc>,
    pub author: String,
    /// Telegram `user123`, Slack `U…`, mail address.
    pub author_id: String,
    pub text: String,
    /// Telegram `reply_to_message_id`, mail In-Reply-To (as message ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Explicit thread: Slack `thread_ts`, mail References root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

/// Counts in a word sense (for "substantive message").
pub fn words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count()
}

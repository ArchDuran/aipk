//! Source registry (`sources.jsonl`, §5): metadata of each export or interview and the quotes
//! claims refer to. Raw text stays in `staging/` and never leaves the senior's machine.

use super::{is_timestamp, Problems, Validate, Visibility};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Unique id referenced from `claims[].sources[].src`, e.g. `src_tg_0042`.
    pub id: String,
    pub kind: SourceKind,
    /// Human-readable: chat or channel name, mail subject, interview topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// RFC 3339 of the first and last message in the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// sha256 of the normalized thread text in staging; lets `build` notice a changed source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Verbatim excerpts that claims quote. The build checks every claim quote against these
    /// when the raw source is not available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<String>,
    /// Public page the quotes come from (templates: official docs, postmortems, advisories).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// SPDX id of the license the page is published under (`CC-BY-4.0`, `PostgreSQL`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default)]
    pub visibility: Visibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Telegram,
    Slack,
    Mail,
    Interview,
    Document,
    Manual,
}

impl Validate for Source {
    fn validate_into(&self, p: &mut Problems) {
        p.check(
            self.id.starts_with("src_")
                && self.id.len() > 4
                && !self.id.contains(char::is_whitespace),
            "id",
            format!("`{}` must start with `src_` and contain no spaces", self.id),
        );
        for (field, v) in [("from", &self.from), ("to", &self.to)] {
            if let Some(ts) = v {
                p.check(is_timestamp(ts), field, format!("`{ts}` must be RFC 3339"));
            }
        }
        if let Some(h) = &self.sha256 {
            p.check(
                h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()),
                "sha256",
                "must be 64 hex chars",
            );
        }
        if let Some(u) = &self.url {
            p.check(
                u.starts_with("https://") || u.starts_with("http://"),
                "url",
                format!("`{u}` must be an http(s) URL"),
            );
        }
        for (i, q) in self.quotes.iter().enumerate() {
            p.check(
                !q.trim().is_empty(),
                &format!("quotes[{i}]"),
                "must not be empty",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{from_jsonl, to_jsonl};

    const EXAMPLE: &str = r#"{"id":"src_tg_0042","kind":"telegram","title":"Дмитрий Орлов","from":"2024-01-12T09:15:52+03:00","to":"2024-03-22T16:59:06+03:00","sha256":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","quotes":["днём кафку не трогаем, биллинг ляжет минут на 20"],"visibility":"team"}"#;

    #[test]
    fn round_trip() {
        let s: Vec<Source> = from_jsonl(EXAMPLE, "sources.jsonl").unwrap();
        assert_eq!(to_jsonl(&s).trim(), EXAMPLE);
    }

    #[test]
    fn rejects_bad_values() {
        let bad = EXAMPLE
            .replace("src_tg_0042", "tg 42")
            .replace("\"sha256\":\"9f86", "\"sha256\":\"zz86");
        let err = from_jsonl::<Source>(&bad, "sources.jsonl")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sources.jsonl:1: id:"), "{err}");
        assert!(err.contains("sha256: must be 64 hex chars"), "{err}");
        let err = from_jsonl::<Source>(&EXAMPLE.replace("telegram", "whatsapp"), "s")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown variant `whatsapp`"), "{err}");
    }
}

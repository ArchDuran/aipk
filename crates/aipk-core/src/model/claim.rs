//! Claim v2 (`claims.jsonl`, §5.2).

use super::{
    is_date, is_slug, is_timestamp, is_ulid, Layer, Problems, Severity, Validate, Visibility,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    /// `clm_` + ULID.
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ClaimType,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub do_instead: Option<String>,
    /// "If X" of a rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
    pub status: Status,
    #[serde(default)]
    pub visibility: Visibility,
    /// Set by the build when layers are flattened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<Layer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<Anchor>,
    /// `YYYY-MM-DD`: after this date the claim is queued for re-review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audit: Vec<AuditEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimType {
    Fact,
    Rule,
    Pitfall,
    Prohibition,
    PersonRef,
    Boundary,
}

/// `extracted → reviewed → canonical → deprecated`, plus `draft` (partly approved).
/// Only `canonical` is served as fact; packages contain `canonical` and `draft`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Extracted,
    Reviewed,
    Draft,
    Canonical,
    Deprecated,
}

impl Status {
    pub fn goes_into_package(self) -> bool {
        matches!(self, Status::Canonical | Status::Draft)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    /// Id in `sources.jsonl`.
    pub src: String,
    /// Verbatim substring of the source.
    pub quote: String,
    /// Location inside the source, e.g. `msg:4512`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loc: Option<String>,
}

/// Where a claim becomes relevant without being asked: a file being edited, a command being run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Anchor {
    /// Glob relative to the repository root.
    File { path: String },
    /// Regex over the normalized shell command.
    Command { pattern: String },
    /// Service or component name.
    Service { name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    /// RFC 3339.
    pub ts: String,
    pub action: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl Claim {
    /// A fresh claim id: `clm_` + ULID.
    pub fn new_id() -> String {
        format!("clm_{}", ulid::Ulid::new())
    }
}

fn filled(s: &Option<String>) -> bool {
    s.as_deref().is_some_and(|v| !v.trim().is_empty())
}

impl Validate for Claim {
    fn validate_into(&self, p: &mut Problems) {
        p.check(
            self.id.strip_prefix("clm_").is_some_and(is_ulid),
            "id",
            format!("`{}` must be `clm_` followed by a ULID", self.id),
        );
        p.check(!self.text.trim().is_empty(), "text", "must not be empty");
        let need = |p: &mut Problems, ok: bool, field: &str| {
            p.check(
                ok,
                field,
                format!("required for type {}", type_name(self.kind)),
            );
        };
        match self.kind {
            ClaimType::Fact => {}
            ClaimType::Rule => {
                need(p, filled(&self.condition), "condition");
                need(p, filled(&self.why), "why");
            }
            ClaimType::Pitfall => need(p, filled(&self.why), "why"),
            ClaimType::Prohibition => {
                need(p, filled(&self.why), "why");
                need(p, self.severity.is_some(), "severity");
            }
            ClaimType::PersonRef | ClaimType::Boundary => {
                need(p, !self.topics.is_empty(), "topics")
            }
        }
        for (i, t) in self.topics.iter().enumerate() {
            p.check(
                !t.trim().is_empty() && t.to_lowercase() == *t,
                &format!("topics[{i}]"),
                format!("`{t}` must be a non-empty lowercase topic"),
            );
        }
        for (i, s) in self.sources.iter().enumerate() {
            p.nested(format!("sources[{i}]"), |p| {
                p.check(!s.src.trim().is_empty(), "src", "must not be empty");
                p.check(!s.quote.trim().is_empty(), "quote", "must not be empty");
            });
        }
        if let Some(c) = self.confidence {
            p.check(
                (0.0..=1.0).contains(&c),
                "confidence",
                "must be between 0 and 1",
            );
        }
        if let Some(d) = &self.review_by {
            p.check(is_date(d), "review_by", format!("`{d}` must be YYYY-MM-DD"));
        }
        if let Some(o) = &self.owner {
            p.check(is_slug(o), "owner", format!("`{o}` must be a twin id"));
        }
        for (i, a) in self.anchors.iter().enumerate() {
            match a {
                Anchor::File { path } => p.check(
                    !path.is_empty(),
                    &format!("anchors[{i}].path"),
                    "must not be empty",
                ),
                Anchor::Command { pattern } => {
                    if let Err(e) = regex::Regex::new(pattern) {
                        p.add(
                            &format!("anchors[{i}].pattern"),
                            format!("invalid regex: {e}"),
                        );
                    }
                }
                Anchor::Service { name } => p.check(
                    !name.is_empty(),
                    &format!("anchors[{i}].name"),
                    "must not be empty",
                ),
            }
        }
        for (i, a) in self.audit.iter().enumerate() {
            p.check(
                is_timestamp(&a.ts),
                &format!("audit[{i}].ts"),
                format!("`{}` must be RFC 3339", a.ts),
            );
        }
    }
}

fn type_name(t: ClaimType) -> &'static str {
    match t {
        ClaimType::Fact => "fact",
        ClaimType::Rule => "rule",
        ClaimType::Pitfall => "pitfall",
        ClaimType::Prohibition => "prohibition",
        ClaimType::PersonRef => "person_ref",
        ClaimType::Boundary => "boundary",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{from_jsonl, to_jsonl};

    pub const EXAMPLE: &str = r#"{"id":"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7C","type":"pitfall","text":"Рестарт kafka в рабочее время вызывает ребаланс, биллинг недоступен ~20 минут.","why":"Consumer group биллинга не переживает ребаланс без лага.","do_instead":"Рестартить после 22:00 по одному брокеру, предварительно проверив ISR.","topics":["kafka","restart","billing"],"severity":"high","sources":[{"src":"src_tg_0042","quote":"днём кафку не трогаем, биллинг ляжет минут на 20","loc":"msg:4512"}],"status":"canonical","visibility":"team","layer":"person","owner":"ivan","anchors":[{"kind":"file","path":"k8s/kafka/**/*.yaml"},{"kind":"command","pattern":"kubectl .*kafka"}],"review_by":"2027-06-01","confidence":0.9,"audit":[{"ts":"2026-12-10T12:00:00Z","action":"promote","by":"ivan"}]}"#;

    fn with(field: &str, value: serde_json::Value) -> String {
        let mut v: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        if value.is_null() {
            v.as_object_mut().unwrap().remove(field);
        } else {
            v[field] = value;
        }
        v.to_string()
    }

    #[test]
    fn round_trip() {
        let claims: Vec<Claim> = from_jsonl(EXAMPLE, "claims.jsonl").unwrap();
        assert_eq!(claims[0].kind, ClaimType::Pitfall);
        let text = to_jsonl(&claims);
        assert_eq!(from_jsonl::<Claim>(&text, "claims.jsonl").unwrap(), claims);
        // optional fields are omitted, not written as null
        let minimal = r#"{"id":"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7C","type":"fact","text":"Логи в Loki хранятся 14 дней.","status":"draft"}"#;
        let c: Vec<Claim> = from_jsonl(minimal, "claims.jsonl").unwrap();
        assert_eq!(
            to_jsonl(&c).trim(),
            r#"{"id":"clm_01JF3K9Q2VZ8N4T6W0XHB5RM7C","type":"fact","text":"Логи в Loki хранятся 14 дней.","status":"draft","visibility":"team"}"#
        );
    }

    #[test]
    fn new_ids_are_valid() {
        let c = Claim {
            id: Claim::new_id(),
            ..from_jsonl::<Claim>(EXAMPLE, "").unwrap().remove(0)
        };
        c.validate().unwrap();
    }

    #[test]
    fn required_fields_per_type() {
        let cases = [
            ("rule", vec!["condition", "why"]),
            ("pitfall", vec!["why"]),
            ("prohibition", vec!["why", "severity"]),
            ("person_ref", vec!["topics"]),
            ("boundary", vec!["topics"]),
        ];
        for (ty, fields) in cases {
            let mut v: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
            v["type"] = ty.into();
            for f in ["condition", "why", "severity", "topics"] {
                v.as_object_mut().unwrap().remove(f);
            }
            let err = from_jsonl::<Claim>(&v.to_string(), "claims.jsonl").unwrap_err();
            let got: Vec<&str> = err.0.iter().map(|e| e.field.as_str()).collect();
            assert_eq!(got, fields, "type {ty}: {err}");
            assert!(err.to_string().contains(&format!("required for type {ty}")));
        }
        let mut fact: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        fact["type"] = "fact".into();
        for f in ["why", "severity", "topics"] {
            fact.as_object_mut().unwrap().remove(f);
        }
        from_jsonl::<Claim>(&fact.to_string(), "").unwrap();
    }

    #[test]
    fn errors_name_the_line_and_field() {
        let text = format!(
            "{EXAMPLE}\n\n{}\n{}\n{}",
            with("id", "clm_123".into()),
            with("status", "approved".into()),
            with(
                "sources",
                serde_json::json!([{"src": "src_1", "quote": " "}])
            ),
        );
        let err = from_jsonl::<Claim>(&text, "claims.jsonl").unwrap_err();
        let msgs: Vec<String> = err.0.iter().map(|e| e.to_string()).collect();
        assert!(
            msgs[0].starts_with("claims.jsonl:3: id: `clm_123` must be `clm_` followed by a ULID"),
            "{msgs:?}"
        );
        assert!(
            msgs[1].starts_with("claims.jsonl:4: unknown variant `approved`"),
            "{msgs:?}"
        );
        assert_eq!(
            msgs[2],
            "claims.jsonl:5: sources[0].quote: must not be empty"
        );
    }

    #[test]
    fn rejects_bad_scalars() {
        for (field, value, expect) in [
            (
                "confidence",
                serde_json::json!(1.5),
                "confidence: must be between 0 and 1",
            ),
            (
                "review_by",
                "01.06.2027".into(),
                "review_by: `01.06.2027` must be YYYY-MM-DD",
            ),
            (
                "topics",
                serde_json::json!(["Kafka"]),
                "topics[0]: `Kafka` must be",
            ),
            (
                "anchors",
                serde_json::json!([{"kind": "command", "pattern": "("}]),
                "anchors[0].pattern: invalid regex",
            ),
            (
                "audit",
                serde_json::json!([{"ts": "yesterday", "action": "x", "by": "y"}]),
                "audit[0].ts",
            ),
            ("colour", "red".into(), "unknown field `colour`"),
        ] {
            let err = from_jsonl::<Claim>(&with(field, value), "c")
                .unwrap_err()
                .to_string();
            assert!(err.contains(expect), "{field}: {err}");
        }
    }

    #[test]
    fn package_statuses() {
        assert!(Status::Canonical.goes_into_package());
        assert!(Status::Draft.goes_into_package());
        assert!(!Status::Extracted.goes_into_package());
        assert!(!Status::Reviewed.goes_into_package());
        assert!(!Status::Deprecated.goes_into_package());
    }
}

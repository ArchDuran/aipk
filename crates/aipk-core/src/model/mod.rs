//! The v2 data model of a twin source (docs/v2/ARCHITECTURE.md §5): types, parsing with
//! located errors and semantic validation.
//!
//! Every type derives `serde` (round-trips through YAML/JSON/TOML) and `schemars::JsonSchema`
//! (published as `docs/v2/schemas/*.json` by `cargo xtask schemas`). Unknown fields are rejected:
//! a typo in a policy must fail loudly, not silently relax it.

mod claim;
mod error;
mod guard;
mod manifest;
mod persona;
mod policy;
mod source;

pub use claim::*;
pub use error::*;
pub use guard::*;
pub use manifest::*;
pub use persona::*;
pub use policy::*;
pub use source::*;

/// Visibility of a claim or source. Ordered: `Public < Team < Restricted < Secret`.
/// `Secret` is never written into a package (§5.2).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    #[default]
    Team,
    Restricted,
    Secret,
}

/// Layer a flattened element came from (§6.1). Ordered from general to specific.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Base,
    Company,
    Person,
}

/// Severity of a pitfall, prohibition or guard.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

/// `[a-z0-9-]`, starts with a letter or digit, 1–64 chars: twin ids, guard ids, group and env names.
pub(crate) fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Crockford base32 ULID: 26 chars, first char 0–7 (fits 128 bits).
pub(crate) fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.as_bytes()[0] <= b'7'
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'))
}

/// `YYYY-MM-DD`.
pub(crate) fn is_date(s: &str) -> bool {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// RFC 3339 timestamp.
pub(crate) fn is_timestamp(s: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_is_ordered() {
        assert!(Visibility::Public < Visibility::Team);
        assert!(Visibility::Team < Visibility::Restricted);
        assert!(Visibility::Restricted < Visibility::Secret);
    }

    #[test]
    fn ulid_check() {
        assert!(is_ulid(&ulid::Ulid::new().to_string()));
        assert!(!is_ulid("01JF3K9Q2V"));
        assert!(!is_ulid("01JF3K9Q2VZ8N4T6W0XHB5RMIC")); // I is not Crockford
        assert!(!is_ulid("81JF3K9Q2VZ8N4T6W0XHB5RM7C")); // overflows 128 bits
    }

    #[test]
    fn slug_check() {
        assert!(is_slug("ivan"));
        assert!(is_slug("sre-senior"));
        assert!(is_slug("g_kafka_day_restart"));
        assert!(!is_slug("Ivan"));
        assert!(!is_slug("-x"));
        assert!(!is_slug(""));
    }
}

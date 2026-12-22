//! Guard rules (`guards.yaml`, §5.4).

use super::{is_slug, Layer, Problems, Severity, Validate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The whole file: a list of rules.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Guards(pub Vec<Guard>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    pub id: String,
    pub when: When,
    pub decision: Decision,
    /// Shown to the engineer and the agent; explains why and what to do instead.
    pub message: String,
    /// Claims that justify the rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// Set by the build when layers are flattened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<Layer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct When {
    /// `shell | file_write | file_read | any | mcp:<server>/<tool>`.
    pub tool: String,
    /// Regex over the normalized command (shell only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Regex over the normalized command: when it matches, the rule does not apply
    /// (the `regex` crate has no look-around, so "without --atomic" is written as `unless: '--atomic'`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<String>,
    /// Globs for file tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Environment names from `policy.envs`; empty means any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<TimeWindow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimeWindow {
    /// `mon-fri`, `sat,sun`, `fri`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<String>,
    /// `HH:MM-HH:MM`; may wrap midnight (`22:00-06:00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<String>,
    /// IANA name, e.g. `Europe/Moscow`. Defaults to the local zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
}

/// Hook decision. Ordered by strictness: `Allow < Warn < Ask < Deny`; the strictest wins.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Warn,
    Ask,
    Deny,
}

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// Parses `mon-fri`, `sat,sun`, `fri,sat-sun` into a 7-bit mask (bit 0 = Monday).
pub fn parse_days(s: &str) -> Result<u8, String> {
    let idx = |d: &str| {
        DAYS.iter()
            .position(|x| *x == d.trim())
            .ok_or_else(|| format!("unknown day `{}`", d.trim()))
    };
    let mut mask = 0u8;
    for part in s.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (idx(a)?, idx(b)?);
                let mut d = a;
                loop {
                    mask |= 1 << d;
                    if d == b {
                        break;
                    }
                    d = (d + 1) % 7;
                }
            }
            None => mask |= 1 << idx(part)?,
        }
    }
    Ok(mask)
}

/// Parses `HH:MM-HH:MM` into minutes since midnight.
pub fn parse_hours(s: &str) -> Result<(u16, u16), String> {
    let hm = |t: &str| -> Result<u16, String> {
        let (h, m) = t
            .trim()
            .split_once(':')
            .ok_or_else(|| format!("`{t}` must be HH:MM"))?;
        let (h, m): (u16, u16) = (
            h.parse().map_err(|_| format!("`{t}` must be HH:MM"))?,
            m.parse().map_err(|_| format!("`{t}` must be HH:MM"))?,
        );
        if h > 24 || m > 59 || (h == 24 && m > 0) {
            return Err(format!("`{t}` is not a time of day"));
        }
        Ok(h * 60 + m)
    };
    let (a, b) = s
        .split_once('-')
        .ok_or_else(|| format!("`{s}` must be HH:MM-HH:MM"))?;
    Ok((hm(a)?, hm(b)?))
}

fn valid_tool(t: &str) -> bool {
    matches!(t, "shell" | "file_write" | "file_read" | "any")
        || t.strip_prefix("mcp:").is_some_and(|r| {
            r.split_once('/')
                .is_some_and(|(s, n)| !s.is_empty() && !n.is_empty())
        })
}

impl Validate for Guards {
    fn validate_into(&self, p: &mut Problems) {
        let mut seen = std::collections::HashSet::new();
        for (i, g) in self.0.iter().enumerate() {
            p.nested(format!("[{i}]"), |p| {
                p.check(
                    seen.insert(g.id.as_str()),
                    "id",
                    format!("duplicate id `{}`", g.id),
                );
                g.validate_into(p);
            });
        }
    }
}

impl Validate for Guard {
    fn validate_into(&self, p: &mut Problems) {
        p.check(
            is_slug(&self.id),
            "id",
            format!("`{}` must be [a-z0-9_-]", self.id),
        );
        p.check(
            !self.message.trim().is_empty(),
            "message",
            "must not be empty: say why and what to do instead",
        );
        let w = &self.when;
        p.check(
            valid_tool(&w.tool),
            "when.tool",
            format!(
                "`{}` must be shell, file_write, file_read, any or mcp:<server>/<tool>",
                w.tool
            ),
        );
        if let Some(c) = &w.command {
            if let Err(e) = regex::Regex::new(c) {
                p.add("when.command", format!("invalid regex: {e}"));
            }
            p.check(
                matches!(w.tool.as_str(), "shell" | "any"),
                "when.command",
                "only applies to tool shell",
            );
        }
        if let Some(u) = &w.unless {
            if let Err(e) = regex::Regex::new(u) {
                p.add("when.unless", format!("invalid regex: {e}"));
            }
            p.check(w.command.is_some(), "when.unless", "needs `command`");
        }
        for (i, g) in w.paths.iter().enumerate() {
            p.check(
                !g.trim().is_empty(),
                &format!("when.paths[{i}]"),
                "must not be empty",
            );
        }
        if let Some(t) = &w.time {
            if let Some(d) = &t.days {
                if let Err(e) = parse_days(d) {
                    p.add("when.time.days", e);
                }
            }
            if let Some(h) = &t.hours {
                if let Err(e) = parse_hours(h) {
                    p.add("when.time.hours", e);
                }
            }
        }
        p.check(
            w.command.is_some()
                || !w.paths.is_empty()
                || !w.env.is_empty()
                || w.time.is_some()
                || w.tool.starts_with("mcp:"),
            "when",
            "matches every call of the tool: add command, paths, env or time",
        );
        for (i, c) in self.claims.iter().enumerate() {
            p.check(
                c.starts_with("clm_"),
                &format!("claims[{i}]"),
                format!("`{c}` is not a claim id"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::from_yaml;

    const EXAMPLE: &str = r#"
- id: g_kafka_day_restart
  when:
    tool: shell
    command: '(kubectl|helm)\b.*\b(rollout restart|delete pod)\b.*kafka'
    paths: []
    env: [prod]
    time: { days: "mon-fri", hours: "09:00-21:00", tz: "Europe/Moscow" }
  decision: deny
  message: "Не рестарти kafka днём: ребаланс кладёт биллинг на ~20 минут. Делай после 22:00 по одному брокеру."
  claims: [clm_01JF3K9Q2VZ8N4T6W0XHB5RM7C]
  severity: high
- id: g_tf_prod_files
  when: { tool: file_write, paths: ["terraform/prod/**"] }
  decision: ask
  message: "Правка prod-терраформа: покажи план Ивану."
"#;

    #[test]
    fn round_trip() {
        let g: Guards = from_yaml(EXAMPLE, "guards.yaml").unwrap();
        assert_eq!(g.0.len(), 2);
        assert_eq!(g.0[0].decision, Decision::Deny);
        let back: Guards =
            from_yaml(&serde_yaml_ng::to_string(&g).unwrap(), "guards.yaml").unwrap();
        assert_eq!(g, back);
    }

    #[test]
    fn decisions_are_ordered_by_strictness() {
        let mut d = vec![
            Decision::Ask,
            Decision::Allow,
            Decision::Deny,
            Decision::Warn,
        ];
        d.sort();
        assert_eq!(
            d,
            vec![
                Decision::Allow,
                Decision::Warn,
                Decision::Ask,
                Decision::Deny
            ]
        );
        assert_eq!(
            [Decision::Warn, Decision::Ask].into_iter().max(),
            Some(Decision::Ask)
        );
    }

    #[test]
    fn days_and_hours() {
        assert_eq!(parse_days("mon-fri").unwrap(), 0b0011111);
        assert_eq!(parse_days("sat,sun").unwrap(), 0b1100000);
        assert_eq!(parse_days("fri-mon").unwrap(), 0b1110001);
        assert!(parse_days("weekdays").is_err());
        assert_eq!(parse_hours("09:00-21:00").unwrap(), (540, 1260));
        assert_eq!(parse_hours("22:00-06:00").unwrap(), (1320, 360));
        assert!(parse_hours("9-21").is_err());
        assert!(parse_hours("09:00-25:00").is_err());
    }

    #[test]
    fn rejects_bad_rules() {
        let bad = EXAMPLE
            .replace("g_kafka_day_restart", "Kafka Restart")
            .replace("'(kubectl|helm)", "'(kubectl|helm")
            .replace("mon-fri", "weekdays")
            .replace("tool: file_write", "tool: editor")
            .replace("decision: deny", "decision: block");
        let err = from_yaml::<Guards>(&bad, "guards.yaml").unwrap_err();
        assert!(err.to_string().contains("unknown variant `block`"), "{err}");
        let bad = bad.replace("decision: block", "decision: deny");
        let err = from_yaml::<Guards>(&bad, "guards.yaml")
            .unwrap_err()
            .to_string();
        for want in [
            "[0].id",
            "[0].when.command: invalid regex",
            "[0].when.time.days: unknown day",
            "[1].when.tool",
        ] {
            assert!(err.contains(want), "missing {want}: {err}");
        }
    }

    #[test]
    fn rejects_duplicates_and_catch_all() {
        let dup = format!(
            "{EXAMPLE}{}",
            &EXAMPLE[EXAMPLE.find("- id: g_tf").unwrap()..]
        );
        let err = from_yaml::<Guards>(&dup, "guards.yaml")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("[2].id: duplicate id `g_tf_prod_files`"),
            "{err}"
        );
        let all = "- { id: g_all, when: { tool: shell }, decision: deny, message: x }";
        let err = from_yaml::<Guards>(all, "guards.yaml")
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches every call"), "{err}");
    }
}

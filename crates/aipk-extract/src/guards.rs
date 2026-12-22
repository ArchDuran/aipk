//! Guard proposals (docs/v2/ARCHITECTURE.md §9.2 stage 9, E6-11): `prohibition` and `pitfall`
//! candidates with `severity: high|critical` that name a command become draft rules of the
//! action check. Each draft is run over the corpus of everyday commands
//! (`fixtures/benign`); a draft that stops any of them is marked for a closer look.
//! The senior confirms every draft in review; nothing here reaches `guards.yaml` by itself.

use crate::candidate::Candidate;
use aipk_core::model::{ClaimType, Decision, Guard, Severity, When};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const GUARDS_YAML: &str = "guards.candidate.yaml";
pub const BENIGN: &str = include_str!("../../../fixtures/benign/commands.txt");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub candidate: String,
    pub guard: Guard,
    /// Everyday commands the draft would stop.
    pub false_positives: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
}

const TOOLS: &str = r"kubectl|helm|terraform|psql|pg_dump|rm|git|docker|systemctl|redis-cli|argocd|etcdctl|clickhouse-client|aws|gcloud|nginx|mysql|ansible-playbook|kafka-[a-z-]+|vault|consul|iptables|reboot|shutdown|dd|mkfs";

fn tool_re() -> Regex {
    Regex::new(&format!(r"(?i)\b({TOOLS})\b((?:\s+[A-Za-z0-9_./:=*-]+)*)")).unwrap()
}

fn sql_re() -> Regex {
    Regex::new(r"(?i)\b(vacuum\s+full|alter\s+table\s+\S+\s+delete|alter\s+delete|drop\s+(?:table|database|partition|schema)|truncate|flushall|flushdb|delete\s+from)\b").unwrap()
}

fn without_re() -> Regex {
    Regex::new(r"(?i)\b(?:без|without)\s+(--?[a-z][a-z0-9-]*)").unwrap()
}

/// English words that end a command inside a sentence ("kubectl delete namespace in prod").
/// In Russian text the change of alphabet does it.
const PROSE: &[&str] = &[
    "a", "after", "against", "alone", "always", "an", "and", "are", "as", "at", "because",
    "before", "but", "by", "can", "cannot", "during", "for", "from", "if", "in", "into", "is",
    "it", "may", "must", "never", "not", "on", "only", "or", "over", "should", "since", "so",
    "than", "that", "the", "then", "this", "to", "unless", "until", "was", "when", "while", "will",
    "with", "without", "you", "your",
];

/// A command pattern named in the text: tokens of the command line.
pub fn command_tokens(text: &str) -> Option<Vec<String>> {
    for c in tool_re().captures_iter(text) {
        let mut toks = vec![c[1].to_lowercase()];
        for raw in c[2].split_whitespace().take(3) {
            let t = raw.trim_end_matches([':', ',', '.', ';']);
            if t.is_empty() || PROSE.contains(&t.to_lowercase().as_str()) {
                break;
            }
            toks.push(t.to_string());
            if t.len() < raw.len() {
                break; // the end of a phrase
            }
        }
        if toks.len() >= 2 {
            return Some(toks);
        }
    }
    sql_re()
        .captures(text)
        .map(|c| c[1].split_whitespace().map(str::to_lowercase).collect())
}

fn pattern(toks: &[String]) -> String {
    let mut p = String::from("(?i)");
    for (i, t) in toks.iter().enumerate() {
        let starts_word = t.chars().next().is_some_and(|c| c.is_alphanumeric());
        let ends_word = t.chars().last().is_some_and(|c| c.is_alphanumeric());
        if i > 0 {
            p.push_str(if starts_word { r".*\b" } else { r".*" });
        } else if starts_word {
            p.push_str(r"\b");
        }
        p.push_str(&regex::escape(t).replace(' ', r"\s+"));
        if ends_word {
            p.push_str(r"\b");
        }
    }
    p
}

fn slug(toks: &[String]) -> String {
    let s: String = toks
        .join("_")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let mut out = String::new();
    for c in s.chars() {
        if c == '_' && out.ends_with('_') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches('_').chars().take(40).collect()
}

pub fn propose(cands: &[Candidate]) -> Vec<Proposal> {
    let benign: Vec<&str> = BENIGN
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut out: Vec<Proposal> = Vec::new();
    for c in cands {
        let serious = matches!(c.severity, Some(Severity::High | Severity::Critical));
        if !matches!(c.kind, ClaimType::Prohibition | ClaimType::Pitfall) || !serious {
            continue;
        }
        if matches!(
            c.review.as_ref().map(|r| r.decision),
            Some(crate::candidate::Decision::Rejected)
        ) {
            continue;
        }
        let quotes: Vec<&str> = c.sources.iter().map(|s| s.quote.as_str()).collect();
        let Some(toks) = std::iter::once(c.text.as_str())
            .chain(quotes)
            .chain(c.do_instead.as_deref())
            .find_map(command_tokens)
        else {
            continue;
        };
        // «без --atomic» / "without --atomic": the rule does not apply when the flag is there
        let unless = std::iter::once(c.text.as_str())
            .chain(c.sources.iter().map(|s| s.quote.as_str()))
            .find_map(|t| without_re().captures(t).map(|m| m[1].to_string()));
        let toks: Vec<String> = toks
            .into_iter()
            .filter(|t| Some(t) != unless.as_ref())
            .collect();
        let command = pattern(&toks);
        let Ok(re) = Regex::new(&command) else {
            continue;
        };
        if out
            .iter()
            .any(|p| p.guard.when.command.as_deref() == Some(&command))
        {
            continue;
        }
        let hits: Vec<String> = benign
            .iter()
            .filter(|l| re.is_match(l))
            .map(|l| l.to_string())
            .collect();
        let decision = if c.kind == ClaimType::Prohibition && c.severity == Some(Severity::Critical)
        {
            Decision::Deny
        } else {
            Decision::Ask
        };
        let message = match (&c.why, &c.do_instead) {
            (Some(w), Some(d)) => format!("{} {} {}", c.text, w, d),
            (Some(w), None) => format!("{} {}", c.text, w),
            (None, Some(d)) => format!("{} {}", c.text, d),
            (None, None) => c.text.clone(),
        };
        out.push(Proposal {
            candidate: c.id.clone(),
            guard: Guard {
                id: format!("g_{}", slug(&toks)),
                when: When {
                    tool: "shell".into(),
                    command: Some(command),
                    unless: unless.map(|u| regex::escape(&u)),
                    paths: vec![],
                    env: vec![],
                    time: None,
                },
                decision,
                message,
                claims: vec![c.id.clone()],
                severity: c.severity,
                layer: None,
            },
            false_positives: hits.len(),
            examples: hits.into_iter().take(3).collect(),
        });
    }
    out
}

pub fn write(root: &Path, ps: &[Proposal]) -> anyhow::Result<()> {
    std::fs::write(
        aipk_ingest::staging(root).join(GUARDS_YAML),
        format!(
            "# Draft guard rules from `aipk extract`. Each one is confirmed in `aipk review`.\n{}",
            serde_yaml_ng::to_string(ps)?
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_become_patterns() {
        let p = |t: &str| pattern(&command_tokens(t).unwrap());
        let ns = Regex::new(&p("kubectl delete namespace в проде — только через меня")).unwrap();
        assert!(ns.is_match("kubectl --context prod delete namespace billing"));
        assert!(!ns.is_match("kubectl get namespace"));
        let rm = Regex::new(&p("rm -rf /var/lib/docker на нодах не делаем")).unwrap();
        assert!(rm.is_match("sudo rm -rf /var/lib/docker"));
        let v = Regex::new(&p("никогда не делай VACUUM FULL на orders")).unwrap();
        assert!(v.is_match("psql -c 'vacuum  full orders'"));
        assert!(command_tokens("в пятницу после 16:00 в прод не катим").is_none());
        assert_eq!(
            command_tokens("rm -rf /var/lib/docker: нода уйдёт")
                .unwrap()
                .last()
                .unwrap(),
            "/var/lib/docker"
        );
    }

    #[test]
    fn english_prose_ends_the_command() {
        let t = |s: &str| command_tokens(s).map(|t| t.join(" "));
        for (text, want) in [
            (
                "Run terraform apply on prod-network only from a reviewed plan file",
                "terraform apply",
            ),
            (
                "No git push --force to shared branches.",
                "git push --force",
            ),
            (
                "Never kubectl delete namespace in prod",
                "kubectl delete namespace",
            ),
            (
                "Do not use terraform destroy. Last year we lost the NAT gateway",
                "terraform destroy",
            ),
            (
                "nginx must stay up, so never systemctl stop nginx by hand",
                "systemctl stop nginx",
            ),
            ("Never run helm upgrade without --atomic", "helm upgrade"),
        ] {
            assert_eq!(t(text).as_deref(), Some(want), "{text}");
        }
        assert_eq!(t("The docker is the last thing to blame"), None);
    }

    #[test]
    fn drafts_are_checked_on_everyday_commands() {
        use aipk_core::model::SourceRef;
        let c = |text: &str, sev| Candidate {
            id: format!("cand_{}", text.len()),
            kind: ClaimType::Prohibition,
            text: text.into(),
            why: Some("потому что".into()),
            do_instead: None,
            condition: None,
            topics: vec![],
            new_topics: vec![],
            severity: Some(sev),
            sources: vec![SourceRef {
                src: "src_x".into(),
                quote: text.into(),
                loc: None,
            }],
            confidence: 1.0,
            from_senior: true,
            threads: vec![],
            latest: chrono::Utc::now(),
            priority: 1.0,
            merged: 1,
            conflicts: vec![],
            visibility: None,
            review: None,
        };
        let ps = propose(&[
            c("FLUSHALL на redis-cache-3 нельзя", Severity::Critical),
            c("kubectl get pods без -n не запускай", Severity::High),
        ]);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].guard.decision, Decision::Deny);
        assert_eq!(ps[0].false_positives, 0);
        assert!(
            ps[1].false_positives > 0,
            "kubectl get pods is everyday: flagged"
        );
        let h = propose(&[c(
            "helm upgrade без --atomic на ingress-nginx однажды оставил нас без ингресса",
            Severity::High,
        )]);
        assert_eq!(h[0].guard.when.unless.as_deref(), Some("\\-\\-atomic"));
        assert!(!h[0]
            .guard
            .when
            .command
            .as_deref()
            .unwrap()
            .contains("atomic"));
    }
}

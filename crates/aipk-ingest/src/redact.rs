//! Secret and PII redaction (docs/v2/ARCHITECTURE.md §9.1, E6-05, E6-06): deterministic rules
//! that run on every message before anything is written to `staging/` or shown to an LLM.
//! Each secret becomes `[SECRET:<kind>]`, each piece of personal data `[REDACTED:<kind>]`; the report counts kinds and never holds the values.
//!
//! Secrets: PEM/OpenSSH private keys, AWS key id and the 40-char secret next to it, GitHub,
//! GitLab, Slack, Telegram bot, Google API, Vault tokens, JWT, Stripe-style `*_live_*` keys,
//! Azure account keys, the password in a URL (`scheme://user:pass@host`), `KEY=value` where the
//! name says password/secret/token/key, a password spelled out after «пароль»/«password», and
//! high-entropy strings right after words like «ключ», «token», «секрет».
//! PII: phone numbers, e-mail outside the work domains, card numbers (Luhn), passport numbers
//! (after «паспорт»), СНИЛС, ИНН, street addresses.

use regex::Regex;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// E-mail domains that stay (colleagues' work addresses): `acme.example`.
    pub work_domains: Vec<String>,
}

/// What one text gave: kind → count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Findings(pub BTreeMap<String, usize>);

impl Findings {
    pub fn total(&self) -> usize {
        self.0.values().sum()
    }
    pub fn add(&mut self, other: &Findings) {
        for (k, v) in &other.0 {
            *self.0.entry(k.clone()).or_default() += v;
        }
    }
    pub fn secrets(&self) -> usize {
        self.0
            .iter()
            .filter(|(k, _)| !is_pii(k))
            .map(|(_, v)| v)
            .sum()
    }
}

pub fn is_pii(kind: &str) -> bool {
    matches!(
        kind,
        "phone" | "email" | "card_number" | "passport" | "snils" | "inn" | "address"
    )
}

pub struct Redactor {
    opts: Options,
    whole: Vec<(&'static str, Regex)>,
    dsn: Regex,
    assign: Regex,
    pass_word: Regex,
    hint_word: Regex,
    aws_key: Regex,
    b40: Regex,
    email: Regex,
    card: Regex,
    misc: Vec<(&'static str, Regex)>,
    passport: Regex,
    phone: Regex,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("valid regex")
}

/// PII masks: `[REDACTED:phone]`.
pub const PLACEHOLDER: &str = "[REDACTED:";
/// Secrets: `[SECRET:github_token]` (docs/v2/TASKS.md E6-05).
pub const SECRET: &str = "[SECRET:";

fn ph(kind: &str) -> String {
    if is_pii(kind) {
        format!("{PLACEHOLDER}{kind}]")
    } else {
        format!("{SECRET}{kind}]")
    }
}

/// Already a mask.
fn masked(s: &str) -> bool {
    s.contains(PLACEHOLDER) || s.contains(SECRET)
}

fn shannon(s: &str) -> f64 {
    let mut counts = [0usize; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let n = s.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

fn luhn(digits: &str) -> bool {
    let d: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&d.len()) {
        return false;
    }
    let sum: u32 = d
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &x)| {
            if i % 2 == 1 {
                let y = x * 2;
                if y > 9 {
                    y - 9
                } else {
                    y
                }
            } else {
                x
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// A spelled-out password: has a letter and a digit or symbol, 6+ chars, not a placeholder.
fn looks_like_password(t: &str) -> bool {
    t.chars().count() >= 6
        && !masked(t)
        && t.chars().any(char::is_alphabetic)
        && t.chars()
            .any(|c| c.is_ascii_digit() || (c.is_ascii_punctuation() && c != '-' && c != '_'))
        && t.is_ascii()
        && !t.contains("://")
}

impl Redactor {
    pub fn new(opts: Options) -> Redactor {
        let whole = vec![
            (
                "private_key",
                re(
                    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?s:.*?)(-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
                ),
            ),
            (
                "jwt",
                re(r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
            ),
            (
                "github_token",
                re(r"\b(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})"),
            ),
            ("gitlab_token", re(r"\bglpat-[A-Za-z0-9_-]{20,}")),
            ("slack_token", re(r"\bxox[abprse]-[A-Za-z0-9-]{10,}")),
            (
                "slack_webhook",
                re(r"https://hooks\.slack\.com/services/[A-Za-z0-9/]+"),
            ),
            ("telegram_bot_token", re(r"\b\d{8,10}:AA[A-Za-z0-9_-]{30,}")),
            ("google_api_key", re(r"\bAIza[0-9A-Za-z_-]{35}")),
            ("vault_token", re(r"\bhv[sbr]\.[A-Za-z0-9_-]{20,}")),
            (
                "api_key",
                re(
                    r"\b(sk|rk|pk)_(live|test)_[A-Za-z0-9]{16,}|\b[a-z]{2,20}_live_[A-Za-z0-9]{16,}",
                ),
            ),
            ("azure_key", re(r"(?i)AccountKey=[A-Za-z0-9+/=]{40,}")),
            ("aws_access_key_id", re(r"\b(AKIA|ASIA)[A-Z0-9]{16}\b")),
        ];
        Redactor {
            opts,
            whole,
            dsn: re(r"\b([a-zA-Z][a-zA-Z0-9+.-]{1,20}://[^\s:/@]+:)([^\s@/]{3,})(@)"),
            assign: re(
                r#"(?i)\b([A-Z0-9_.-]*(PASSWORD|PASSWD|PWD|SECRET|TOKEN|API_?KEY|ACCESS_?KEY|PRIVATE_?KEY|CLIENT_?SECRET)[A-Z0-9_]*)(\s*[=:]\s*["']?)([^\s"',;]{6,})"#,
            ),
            pass_word: re(r"(?i)(пароль|паролем|пароля|password|passwd|пасс|pass)\b"),
            hint_word: re(r"(?i)(ключ|key|token|токен|секрет|secret|временный|creds|credentials)"),
            aws_key: re(r"\[SECRET:aws_access_key_id\]"),
            b40: re(r"(^|[^A-Za-z0-9/+])([A-Za-z0-9/+]{40})($|[^A-Za-z0-9/+=])"),
            email: re(r"\b[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+\.)+[A-Za-z]{2,}\b"),
            card: re(r"\b\d(?:[ -]?\d){12,18}\b"),
            misc: vec![
                ("snils", re(r"\b\d{3}-\d{3}-\d{3}[ -]\d{2}\b")),
                ("inn", re(r"(?i)(?:ИНН|INN)\D{0,5}(\d{12}|\d{10})\b")),
                (
                    "address",
                    re(
                        r"(?i)\b(ул\.|улица|пр-т|проспект|пер\.|переулок|ш\.|шоссе|б-р|бульвар|наб\.|набережная)\s*[А-ЯЁA-Z][^,\n]{1,40},\s*(д\.|дом)\s*\d+[а-яa-z]?(?:\s*,?\s*(?:к\.|корп\.?|стр\.|кв\.|квартира|оф\.)\s*\d+)*",
                    ),
                ),
            ],
            passport: re(r"(?i)(паспорт\D{0,20})(\d{2}\s?\d{2}\s?\d{6})\b"),
            phone: re(
                r"(?:\+7|\b8)[\s(-]*\d{3}[\s)-]*\d{3}[\s-]*\d{2}[\s-]*\d{2}\b|\+\d{1,3}[\s(-]+\d{2,4}[\s)-]+\d{3}[\s-]?\d{2,4}(?:[\s-]?\d{2,4})?\b",
            ),
        }
    }

    fn work_email(&self, m: &str) -> bool {
        let dom = m.rsplit('@').next().unwrap_or("").to_lowercase();
        self.opts
            .work_domains
            .iter()
            .any(|w| dom == *w || dom.ends_with(&format!(".{w}")))
    }

    /// Redacts `text`; returns the new text and what was found.
    pub fn redact(&self, text: &str) -> (String, Findings) {
        let mut f = Findings::default();
        let mut t = text.to_string();
        let mut hit = |t: &mut String, kind: &str, n: usize| {
            if n > 0 {
                *f.0.entry(kind.to_string()).or_default() += n;
            }
            let _ = t;
        };
        for (kind, r) in &self.whole {
            let n = r.find_iter(&t).count();
            if n > 0 {
                t = r.replace_all(&t, ph(kind).as_str()).into_owned();
                hit(&mut t, kind, n);
            }
        }
        // the AWS secret: a 40-char base64 string within a few words after the key id
        if let Some(m) = self.aws_key.find(&t) {
            let end = (m.end() + 120).min(t.len());
            let end = (end..=t.len())
                .find(|&i| t.is_char_boundary(i))
                .unwrap_or(t.len());
            let tail = &t[m.end()..end];
            if let Some(c) = self.b40.captures(tail) {
                let g = c.get(2).unwrap();
                let (s, e) = (m.end() + g.start(), m.end() + g.end());
                t.replace_range(s..e, &ph("aws_secret_access_key"));
                hit(&mut t, "aws_secret_access_key", 1);
            }
        }
        // password in a URL
        let n = self
            .dsn
            .find_iter(&t)
            .filter(|m| !masked(m.as_str()))
            .count();
        if n > 0 {
            t = self
                .dsn
                .replace_all(&t, |c: &regex::Captures| {
                    if masked(&c[2]) {
                        c[0].to_string()
                    } else {
                        format!("{}{}{}", &c[1], ph("password_in_url"), &c[3])
                    }
                })
                .into_owned();
            hit(&mut t, "password_in_url", n);
        }
        // NAME=value where the name says it is a secret
        let mut n = 0;
        t = self
            .assign
            .replace_all(&t, |c: &regex::Captures| {
                let v = &c[4];
                let secretish = v
                    .chars()
                    .any(|ch| ch.is_ascii_digit() || ch.is_ascii_punctuation())
                    || v.len() >= 20;
                if secretish && !masked(v) && !v.starts_with('$') && !v.starts_with("{{") {
                    n += 1;
                    format!("{}{}{}", &c[1], &c[3], ph("secret_value"))
                } else {
                    c[0].to_string()
                }
            })
            .into_owned();
        hit(&mut t, "secret_value", n);
        // a password spelled out after the word «пароль»: the first password-looking token
        let mut out = String::new();
        let mut last = 0;
        let mut pw = 0;
        for m in self.pass_word.find_iter(&t) {
            // a word of its own: not the tail of DB_PASSWORD (that is the NAME=value rule)
            let glued = t[..m.start()]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if m.start() < last || glued {
                continue;
            }
            let window_end = (m.end()..=t.len().min(m.end() + 80))
                .rev()
                .find(|&i| t.is_char_boundary(i))
                .unwrap_or(m.end());
            let window = &t[m.end()..window_end];
            let mut offset = 0;
            for tok in window.split_inclusive(|c: char| c.is_whitespace() || c == '/') {
                let core = tok.trim_end_matches(|c: char| c.is_whitespace() || c == '/');
                let core = core.trim_end_matches([',', '.', ';', ':', ')', '»', '"', '\'']);
                let core = core.trim_start_matches(['(', '«', '"', '\'', '=', ':']);
                if looks_like_password(core) {
                    let s = m.end() + offset + tok.find(core).unwrap_or(0);
                    out.push_str(&t[last..s]);
                    out.push_str(&ph("password"));
                    last = s + core.len();
                    pw += 1;
                    break;
                }
                offset += tok.len();
            }
        }
        out.push_str(&t[last..]);
        t = out;
        hit(&mut t, "password", pw);
        // high-entropy tokens right after a hint word
        let mut he = 0;
        let hints: Vec<usize> = self.hint_word.find_iter(&t).map(|m| m.end()).collect();
        for h in hints.into_iter().rev() {
            let end = (h..=t.len().min(h + 60))
                .rev()
                .find(|&i| t.is_char_boundary(i))
                .unwrap_or(h);
            let window = t[h..end].to_string();
            let mut pos = 0;
            for tok in
                window.split(|c: char| c.is_whitespace() || c == ',' || c == '"' || c == '\'')
            {
                let core = tok.trim_end_matches(['.', ';', ':', ')']);
                if core.len() >= 24
                    && core.is_ascii()
                    && !masked(core)
                    && !core.contains("://")
                    && !core.contains('/')
                    && core.chars().any(|c| c.is_ascii_digit())
                    && core.chars().any(|c| c.is_ascii_uppercase())
                    && core.chars().any(|c| c.is_ascii_lowercase())
                    && shannon(core) > 3.8
                {
                    let s = h + pos + tok.find(core).unwrap_or(0);
                    t.replace_range(s..s + core.len(), &ph("high_entropy"));
                    he += 1;
                    break;
                }
                pos += tok.len() + 1;
            }
        }
        hit(&mut t, "high_entropy", he);

        // ── PII ──
        let mut n = 0;
        t = self
            .email
            .replace_all(&t, |c: &regex::Captures| {
                if self.work_email(&c[0]) {
                    c[0].to_string()
                } else {
                    n += 1;
                    ph("email")
                }
            })
            .into_owned();
        hit(&mut t, "email", n);
        let mut n = 0;
        t = self
            .card
            .replace_all(&t, |c: &regex::Captures| {
                let digits: String = c[0].chars().filter(char::is_ascii_digit).collect();
                // a card is written in groups, or as one run of 16 digits
                if luhn(&digits) && (c[0].contains([' ', '-']) || digits.len() == 16) {
                    n += 1;
                    ph("card_number")
                } else {
                    c[0].to_string()
                }
            })
            .into_owned();
        hit(&mut t, "card_number", n);
        let n = self.passport.find_iter(&t).count();
        t = self
            .passport
            .replace_all(&t, format!("${{1}}{}", ph("passport")).as_str())
            .into_owned();
        hit(&mut t, "passport", n);
        for (kind, r) in &self.misc {
            let n = r.find_iter(&t).count();
            if n > 0 {
                t = r.replace_all(&t, ph(kind).as_str()).into_owned();
                hit(&mut t, kind, n);
            }
        }
        let n = self.phone.find_iter(&t).count();
        if n > 0 {
            t = self
                .phone
                .replace_all(&t, ph("phone").as_str())
                .into_owned();
            hit(&mut t, "phone", n);
        }
        (t, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Message;
    use std::path::Path;

    fn fixture_messages() -> Vec<Message> {
        let root = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports"
        ));
        let mut all = Vec::new();
        crate::telegram::read(
            std::fs::File::open(root.join("telegram/result.json")).unwrap(),
            &mut |m| all.push(m),
        )
        .unwrap();
        crate::slack::read(
            std::fs::File::open(root.join("slack.zip")).unwrap(),
            &mut |m| all.push(m),
        )
        .unwrap();
        crate::mail::read(&root.join("mail.mbox"), &mut |m| all.push(m)).unwrap();
        all
    }

    fn traps() -> Vec<(String, String, String)> {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/traps.jsonl"
        );
        std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                (
                    v["id"].as_str().unwrap().to_string(),
                    v["value"].as_str().unwrap().to_string(),
                    v["where"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// E6-05/E6-06: every trap in the fixtures is gone after redaction, and ordinary messages
    /// are left alone (≤ 0.5 % changed).
    #[test]
    fn every_trap_is_caught_and_ordinary_text_survives() {
        let r = Redactor::new(Options {
            work_domains: vec!["acme.example".into()],
        });
        let traps = traps();
        let msgs = fixture_messages();
        let mut caught = std::collections::BTreeSet::new();
        let mut false_hits = Vec::new();
        for m in &msgs {
            let (out, f) = r.redact(&m.text);
            let mine: Vec<&(String, String, String)> = traps
                .iter()
                .filter(|(_, v, _)| m.text.contains(v.lines().next().unwrap()))
                .collect();
            for (id, v, _) in &mine {
                let first = v.lines().next().unwrap();
                assert!(!out.contains(first), "{id} survived: {out}");
                caught.insert(id.clone());
            }
            if mine.is_empty() && f.total() > 0 {
                false_hits.push(format!("{f:?}: {}", m.text));
            }
        }
        // P01 lives only in personal_information, not in messages
        let expected: Vec<&String> = traps
            .iter()
            .map(|(id, _, _)| id)
            .filter(|id| *id != "P01")
            .collect();
        for id in expected {
            assert!(caught.contains(id), "{id} not found in any message");
        }
        let rate = false_hits.len() as f64 / msgs.len() as f64;
        assert!(rate <= 0.005, "{:.2}% false: {false_hits:#?}", rate * 100.0);
    }

    #[test]
    fn single_rules() {
        let r = Redactor::new(Options {
            work_domains: vec!["acme.example".into()],
        });
        let cases = [
            ("DB_PASSWORD=s3cr3t!x", "DB_PASSWORD=[SECRET:secret_value]"),
            (
                "TIMEOUT=30 PASSWORD_POLICY=strict",
                "TIMEOUT=30 PASSWORD_POLICY=strict",
            ),
            (
                "пиши на petr.smirnov@acme.example",
                "пиши на petr.smirnov@acme.example",
            ),
            ("пиши на petr@gmail.example", "пиши на [REDACTED:email]"),
            ("СНИЛС 112-233-445 95", "СНИЛС [REDACTED:snils]"),
            ("ИНН 7707083893", "[REDACTED:inn]"),
            (
                "версия 1.24.0, порт 5432, PR !3398",
                "версия 1.24.0, порт 5432, PR !3398",
            ),
            ("пароль поменяй в Vault", "пароль поменяй в Vault"),
        ];
        for (input, want) in cases {
            assert_eq!(r.redact(input).0, want, "{input}");
        }
    }
}

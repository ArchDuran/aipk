//! Mail: mbox files and `.eml` files or directories (E6-03).
//!
//! RFC 5322 headers (folded lines, RFC 2047 encoded words), MIME multipart (RFC 2046, nested),
//! `base64` / `quoted-printable`, charsets through `encoding_rs` (utf-8, koi8-r, windows-1251…),
//! `text/plain` preferred over `text/html` (tags stripped). Small text attachments (`.env`,
//! `.txt`, `.yaml`, `.log`…) are kept as `[attachment name]` + text, so the secret scanner sees
//! them too. Quoted replies (`>` lines, «On … wrote:», «… написал(а):», Outlook «От: …
//! Отправлено:» / «-----Original Message-----») and the signature after `-- ` are cut.
//! Threads: the first id of `References`, else `In-Reply-To`, else the message itself.

use crate::model::{Channel, ChatKind, Message};
use anyhow::Result;
use base64::Engine;
use regex::Regex;
use std::path::Path;

#[derive(Debug, Default)]
pub struct Export {
    pub messages: usize,
    pub skipped: usize,
}

/// Splits an mbox into raw messages (`From ` separator lines at the start of a line).
pub fn split_mbox(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if (i == 0 || data[i - 1] == b'\n') && data[i..].starts_with(b"From ") {
            starts.push(i);
        }
        match data[i..].iter().position(|&b| b == b'\n') {
            Some(n) => i += n + 1,
            None => break,
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(data.len());
        // drop the "From " line itself
        let body = &data[s..e];
        let first = body
            .iter()
            .position(|&b| b == b'\n')
            .map(|n| n + 1)
            .unwrap_or(body.len());
        out.push(&body[first..]);
    }
    out
}

/// Header name (lowercase) → unfolded raw value, in order.
fn parse_headers(raw: &[u8]) -> (Vec<(String, String)>, &[u8]) {
    let text_end = find_body(raw);
    let head = String::from_utf8_lossy(&raw[..text_end.0]);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((k, v)) = line.split_once(':') {
            out.push((k.trim().to_lowercase(), v.trim().to_string()));
        }
    }
    (out, &raw[text_end.1..])
}

/// (end of headers, start of body).
fn find_body(raw: &[u8]) -> (usize, usize) {
    for (i, w) in raw.windows(2).enumerate() {
        if w == b"\n\n" {
            return (i, i + 2);
        }
        if i + 3 < raw.len() && &raw[i..i + 4] == b"\r\n\r\n" {
            return (i, i + 4);
        }
    }
    (raw.len(), raw.len())
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn decode_charset(bytes: &[u8], charset: &str) -> String {
    let label = charset.trim().trim_matches('"');
    match encoding_rs::Encoding::for_label(label.as_bytes()) {
        Some(enc) => enc.decode(bytes).0.into_owned(),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn qp_decode(s: &[u8], header_mode: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'=' if i + 1 < s.len() && (s[i + 1] == b'\n' || s[i + 1] == b'\r') => {
                i += if s.get(i + 1) == Some(&b'\r') { 3 } else { 2 };
            }
            b'=' if i + 2 < s.len() => {
                match u8::from_str_radix(std::str::from_utf8(&s[i + 1..i + 3]).unwrap_or("zz"), 16)
                {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'=');
                        i += 1;
                    }
                }
            }
            b'_' if header_mode => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn b64(s: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = s
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean))
        .unwrap_or_default()
}

/// RFC 2047 encoded words in a header value.
pub fn decode_words(v: &str) -> String {
    let re = Regex::new(r"=\?([^?]+)\?([bBqQ])\?([^?]*)\?=").unwrap();
    // whitespace between adjacent encoded words is dropped
    let joined = Regex::new(r"\?=\s+=\?").unwrap().replace_all(v, "?==?");
    re.replace_all(&joined, |c: &regex::Captures| {
        let bytes = if c[2].eq_ignore_ascii_case("b") {
            b64(c[3].as_bytes())
        } else {
            qp_decode(c[3].as_bytes(), true)
        };
        decode_charset(&bytes, &c[1])
    })
    .into_owned()
}

/// `type/sub; charset=x; boundary="y"` → (type, params).
fn content_type(v: Option<&str>) -> (String, Vec<(String, String)>) {
    let v = v.unwrap_or("text/plain");
    let mut parts = v.split(';');
    let t = parts.next().unwrap_or("text/plain").trim().to_lowercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| {
            (
                k.trim().to_lowercase(),
                v.trim().trim_matches('"').to_string(),
            )
        })
        .collect();
    (t, params)
}

fn param<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
    p.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
}

pub fn html_to_text(html: &str) -> String {
    let no_script =
        Regex::new(r"(?is)<(script|style|head)[^>]*>.*?</(script|style|head)>").unwrap();
    let br = Regex::new(r"(?i)<br\s*/?>|</p>|</div>|</li>|</tr>|</h[1-6]>").unwrap();
    let tags = Regex::new(r"(?s)<[^>]+>").unwrap();
    let t = no_script.replace_all(html, "");
    let t = br.replace_all(&t, "\n");
    let t = tags.replace_all(&t, "");
    t.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

const TEXT_ATTACHMENTS: &[&str] = &[
    ".env", ".txt", ".yaml", ".yml", ".json", ".toml", ".ini", ".conf", ".cfg", ".log", ".sh",
    ".md", ".sql", ".tf",
];

/// The readable text of a MIME entity: (body, attachments).
fn body_text(
    headers: &[(String, String)],
    body: &[u8],
    depth: usize,
) -> (Option<String>, Vec<String>) {
    let (ctype, params) = content_type(header(headers, "content-type"));
    let enc = header(headers, "content-transfer-encoding")
        .unwrap_or("7bit")
        .to_lowercase();
    let disposition = header(headers, "content-disposition")
        .unwrap_or("")
        .to_lowercase();
    let filename = param(
        &content_type(header(headers, "content-disposition")).1,
        "filename",
    )
    .or_else(|| param(&params, "name"))
    .map(decode_words);
    if ctype.starts_with("multipart/") && depth < 8 {
        let Some(boundary) = param(&params, "boundary") else {
            return (None, vec![]);
        };
        let sep = format!("--{boundary}");
        let text = String::from_utf8_lossy(body);
        let mut plain = None;
        let mut html = None;
        let mut attachments = Vec::new();
        for part in text.split(&sep).skip(1) {
            if part.starts_with("--") {
                break;
            }
            let part = part.trim_start_matches(['\r', '\n']);
            let (h, b) = parse_headers(part.as_bytes());
            let (pt, _) = content_type(header(&h, "content-type"));
            let (t, mut att) = body_text(&h, b, depth + 1);
            attachments.append(&mut att);
            if let Some(t) = t {
                if pt == "text/html" {
                    html.get_or_insert(t);
                } else {
                    plain.get_or_insert(t);
                }
            }
        }
        return (plain.or(html), attachments);
    }
    let raw = match enc.as_str() {
        "base64" => b64(body),
        "quoted-printable" => qp_decode(body, false),
        _ => body.to_vec(),
    };
    let charset = param(&params, "charset").unwrap_or("utf-8");
    let is_attachment = disposition.starts_with("attachment")
        || (filename.is_some() && !ctype.starts_with("text/"));
    if is_attachment {
        let name = filename.unwrap_or_else(|| "attachment".into());
        let textual = TEXT_ATTACHMENTS
            .iter()
            .any(|e| name.to_lowercase().ends_with(e))
            || ctype.starts_with("text/");
        if textual && raw.len() <= 64 * 1024 {
            return (
                None,
                vec![format!(
                    "[attachment {name}]\n{}",
                    decode_charset(&raw, charset)
                )],
            );
        }
        return (None, vec![format!("[attachment {name}]")]);
    }
    match ctype.as_str() {
        "text/plain" => (Some(decode_charset(&raw, charset)), vec![]),
        "text/html" => (Some(html_to_text(&decode_charset(&raw, charset))), vec![]),
        _ => (None, vec![]),
    }
}

/// Cuts quoted replies and the signature.
pub fn strip_quotes(text: &str) -> String {
    let wrote = Regex::new(
        r"(?i)^\s*(on .{3,120} wrote:|.{3,120}\s(написал|написала|написал\(а\)|пишет):?)\s*$",
    )
    .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_end();
        if t == "--"
            || t == "-- "
            || t == "—"
            || t.starts_with("-----Original Message")
            || t.starts_with("-----Исходное сообщение")
        {
            break;
        }
        if wrote.is_match(t) {
            break;
        }
        // Outlook: «От: …» followed shortly by «Отправлено:»/«Sent:»
        if (t.starts_with("От:") || t.starts_with("From:"))
            && lines[i + 1..lines.len().min(i + 4)].iter().any(|n| {
                n.starts_with("Отправлено:") || n.starts_with("Sent:") || n.starts_with("Дата:")
            })
        {
            break;
        }
        if t.starts_with('>') {
            continue;
        }
        out.push(t);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n").trim().to_string()
}

fn addr(v: &str) -> (String, String) {
    let v = decode_words(v);
    if let (Some(a), Some(b)) = (v.find('<'), v.rfind('>')) {
        let name = v[..a].trim().trim_matches('"').to_string();
        let email = v[a + 1..b].trim().to_lowercase();
        let name = if name.is_empty() { email.clone() } else { name };
        return (name, email);
    }
    let e = v.trim().to_lowercase();
    (e.clone(), e)
}

fn ids(v: Option<&str>) -> Vec<String> {
    let re = Regex::new(r"<([^>]+)>").unwrap();
    v.map(|v| re.captures_iter(v).map(|c| c[1].to_string()).collect())
        .unwrap_or_default()
}

/// `Re: Fwd: Тема` → `Тема`.
pub fn base_subject(s: &str) -> String {
    let re = Regex::new(r"(?i)^\s*((re|fwd?|fw|ре|ответ|отв|пересл)(\[\d+\])?\s*:\s*)+").unwrap();
    re.replace(s, "").trim().to_string()
}

/// One raw RFC 5322 message → [`Message`].
pub fn parse_message(raw: &[u8]) -> Option<Message> {
    let (h, body) = parse_headers(raw);
    let (author, email) = addr(header(&h, "from")?);
    let id = ids(header(&h, "message-id"))
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            use sha2::Digest;
            format!("{:x}", sha2::Sha256::digest(raw))[..16].to_string()
        });
    let ts = header(&h, "date")
        .and_then(|d| chrono::DateTime::parse_from_rfc2822(d.split(" (").next().unwrap_or(d)).ok())
        .map(|d| d.with_timezone(&chrono::Utc))?;
    let subject = base_subject(&decode_words(header(&h, "subject").unwrap_or("")));
    let (text, attachments) = body_text(&h, body, 0);
    let mut text = strip_quotes(&text.unwrap_or_default());
    for a in attachments {
        text.push_str("\n\n");
        text.push_str(&a);
    }
    let refs = ids(header(&h, "references"));
    let reply = ids(header(&h, "in-reply-to")).into_iter().next();
    let thread = refs
        .first()
        .cloned()
        .or_else(|| reply.clone())
        .unwrap_or_else(|| id.clone());
    Some(Message {
        id: id.clone(),
        channel: Channel::Mail,
        chat: if subject.is_empty() {
            "(no subject)".into()
        } else {
            subject
        },
        chat_id: thread.clone(),
        chat_kind: ChatKind::Mail,
        ts,
        author,
        author_id: email,
        text: text.trim().to_string(),
        reply_to: reply,
        thread: Some(thread),
    })
}

/// An mbox file, an `.eml` file or a directory of `.eml` files.
pub fn read(path: &Path, on: &mut dyn FnMut(Message)) -> Result<Export> {
    let mut export = Export::default();
    let mut handle = |raw: &[u8], export: &mut Export| match parse_message(raw) {
        Some(m) => {
            export.messages += 1;
            on(m);
        }
        None => export.skipped += 1,
    };
    if path.is_dir() {
        let mut files: Vec<_> = std::fs::read_dir(path)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("eml")))
            .collect();
        files.sort();
        for f in files {
            handle(&std::fs::read(&f)?, &mut export);
        }
        return Ok(export);
    }
    let data = std::fs::read(path)?;
    if data.starts_with(b"From ") {
        for raw in split_mbox(&data) {
            handle(raw, &mut export);
        }
    } else {
        handle(&data, &mut export);
    }
    Ok(export)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_mbox_reads() {
        let p = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/exports/mail.mbox"
        ));
        let mut msgs = Vec::new();
        let e = read(p, &mut |m| msgs.push(m)).unwrap();
        assert_eq!(e.messages, 200);
        // the .env attachment (base64) is decoded, so the scanner can see it
        assert!(msgs
            .iter()
            .any(|m| m.text.contains("[attachment integration.env]")
                && m.text.contains("acme_live_")));
        // signatures are cut
        assert!(!msgs.iter().any(|m| m.text.contains("Senior SRE, Acme")));
        assert!(msgs.iter().any(|m| m.text.contains("wal-g")));
    }

    #[test]
    fn cyrillic_charsets_encoded_words_and_quotes() {
        let koi = encoding_rs::KOI8_R
            .encode("Привет, бэкап в 03:00")
            .0
            .into_owned();
        let mut raw = b"From: =?koi8-r?B?".to_vec();
        raw.extend(
            base64::engine::general_purpose::STANDARD
                .encode(encoding_rs::KOI8_R.encode("Иван").0)
                .as_bytes(),
        );
        raw.extend(b"?= <ivan@acme.example>\nSubject: =?windows-1251?Q?=D0=E5:_=E1=FD=EA=E0=EF?=\nDate: Mon, 15 Jan 2024 09:19:31 +0300\nMessage-ID: <a@x>\nIn-Reply-To: <root@x>\nContent-Type: text/plain; charset=koi8-r\n\n");
        raw.extend(koi);
        raw.extend(b"\n\nOn Mon, 15 Jan 2024 Petr wrote:\n> old text\n");
        let m = parse_message(&raw).unwrap();
        assert_eq!(m.author, "Иван");
        assert_eq!(m.chat, "бэкап");
        assert_eq!(m.text, "Привет, бэкап в 03:00");
        assert_eq!(m.thread.as_deref(), Some("root@x"));
    }

    #[test]
    fn outlook_quote_and_html() {
        let t = "Да, делаем ночью.\n\nОт: Пётр\nОтправлено: 15 января\nТема: окно\n\nстарый текст";
        assert_eq!(strip_quotes(t), "Да, делаем ночью.");
        assert_eq!(html_to_text("<p>a&amp;b</p><br>c"), "a&b\n\nc");
    }
}

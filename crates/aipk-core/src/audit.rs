//! Local audit log (docs/v2/ARCHITECTURE.md §8.3, E8-02).
//!
//! `~/.aipk/audit/<twin>/<YYYY-MM>.jsonl`, append only. Each line is an [`AuditEvent`] plus
//! `prev_hash` (the previous line's `hash`, across month files) and `hash` =
//! sha256(`prev_hash` ‖ the line's JSON without `hash`). `verify` walks the chain: a changed or
//! deleted line breaks it. What it cannot prove locally: that the *last* lines were not cut off
//! (stage 2 sends the log to the server, which can) — `verify` reports the head hash so it can
//! be compared with a copy.
//!
//! Writers are the hook and the MCP server, possibly at the same moment: the month file is
//! locked while the previous hash is read and the line appended.

use crate::ports::{AuditEvent, AuditSink};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A stored line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditLine {
    #[serde(flatten)]
    pub event: AuditEvent,
    pub prev_hash: String,
    pub hash: String,
}

fn line_hash(event: &AuditEvent, prev: &str) -> Result<String> {
    #[derive(Serialize)]
    struct Unhashed<'a> {
        #[serde(flatten)]
        event: &'a AuditEvent,
        prev_hash: &'a str,
    }
    let json = serde_json::to_string(&Unhashed {
        event,
        prev_hash: prev,
    })?;
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(json.as_bytes());
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `~/.aipk/audit` (or `$AIPK_HOME/audit`).
pub fn default_dir() -> PathBuf {
    crate::trust::home().join("audit")
}

pub struct LocalAudit {
    pub dir: PathBuf,
}

impl LocalAudit {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn twin_dir(&self, twin: &str) -> PathBuf {
        let safe: String = twin
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(safe)
    }

    /// Month files of a twin, oldest first.
    pub fn files(&self, twin: &str) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(self.twin_dir(twin))
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// Twins that have a log.
    pub fn twins(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// Every line of a twin's log, oldest first.
    pub fn read(&self, twin: &str) -> Result<Vec<AuditLine>> {
        let mut out = Vec::new();
        for f in self.files(twin) {
            let text = std::fs::read_to_string(&f)?;
            for (n, l) in text.lines().enumerate() {
                if l.trim().is_empty() {
                    continue;
                }
                out.push(
                    serde_json::from_str(l)
                        .with_context(|| format!("{}:{}", f.display(), n + 1))?,
                );
            }
        }
        Ok(out)
    }

    /// Checks the chain. Ok: (lines, head hash).
    pub fn verify(&self, twin: &str) -> Result<(usize, String)> {
        let mut prev = GENESIS.to_string();
        let mut n = 0;
        for f in self.files(twin) {
            let text = std::fs::read_to_string(&f)?;
            for (i, l) in text.lines().enumerate() {
                if l.trim().is_empty() {
                    continue;
                }
                let at = format!("{}:{}", f.display(), i + 1);
                let line: AuditLine = serde_json::from_str(l)
                    .with_context(|| format!("{at}: not an audit line (edited by hand?)"))?;
                if line.prev_hash != prev {
                    bail!(
                        "{at}: the chain is broken here — a line before it was deleted or changed"
                    );
                }
                if line_hash(&line.event, &line.prev_hash)? != line.hash {
                    bail!("{at}: this line was changed after it was written");
                }
                prev = line.hash;
                n += 1;
            }
        }
        Ok((n, prev))
    }

    /// Last hash of the newest non-empty file before `current` (the chain crosses months).
    fn last_hash_before(&self, twin: &str, current: &Path) -> Result<String> {
        for f in self.files(twin).into_iter().rev() {
            if f.as_path() >= current {
                continue;
            }
            if let Some(h) = tail_hash(&mut std::fs::File::open(&f)?)? {
                return Ok(h);
            }
        }
        Ok(GENESIS.to_string())
    }
}

/// `hash` of the last line of an open file, reading only its end.
fn tail_hash(f: &mut std::fs::File) -> Result<Option<String>> {
    let len = f.metadata()?.len();
    if len == 0 {
        return Ok(None);
    }
    let mut take = 4096u64.min(len);
    loop {
        f.seek(SeekFrom::Start(len - take))?;
        let mut buf = Vec::with_capacity(take as usize);
        Read::by_ref(f).take(take).read_to_end(&mut buf)?;
        let text = String::from_utf8_lossy(&buf);
        let trimmed = text.trim_end();
        if let Some(pos) = trimmed.rfind('\n').or((take == len).then_some(0)) {
            let last = trimmed[pos..].trim();
            if last.is_empty() {
                return Ok(None);
            }
            let line: AuditLine =
                serde_json::from_str(last).context("the last audit line is damaged")?;
            return Ok(Some(line.hash));
        }
        if take == len {
            return Ok(None);
        }
        take = (take * 4).min(len);
    }
}

impl AuditSink for LocalAudit {
    fn record(&self, event: &AuditEvent) -> Result<()> {
        let month = event
            .ts
            .get(..7)
            .filter(|m| m.len() == 7)
            .unwrap_or("unknown");
        let dir = self.twin_dir(&event.twin);
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let path = dir.join(format!("{month}.jsonl"));
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        f.lock().context("lock the audit log")?;
        let prev = match tail_hash(&mut f)? {
            Some(h) => h,
            None => self.last_hash_before(&event.twin, &path)?,
        };
        let line = AuditLine {
            event: event.clone(),
            hash: line_hash(event, &prev)?,
            prev_hash: prev,
        };
        let mut text = serde_json::to_string(&line)?;
        text.push('\n');
        f.write_all(text.as_bytes())?;
        f.unlock().ok();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("aipk-audit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn ev(ts: &str, n: usize) -> AuditEvent {
        AuditEvent {
            ts: ts.into(),
            twin: "ivan".into(),
            kind: "guard".into(),
            outcome: Some("deny".into()),
            action: Some(format!("kubectl delete ns n{n}")),
            ..Default::default()
        }
    }

    fn write(a: &LocalAudit) {
        for n in 0..5 {
            a.record(&ev("2026-11-30T10:00:00Z", n)).unwrap();
        }
        for n in 5..10 {
            a.record(&ev("2026-12-01T10:00:00Z", n)).unwrap();
        }
    }

    #[test]
    fn chain_crosses_months_and_verifies() {
        let a = LocalAudit::new(tmp("ok"));
        write(&a);
        assert_eq!(a.files("ivan").len(), 2);
        let (n, head) = a.verify("ivan").unwrap();
        assert_eq!(n, 10);
        assert_eq!(head, a.read("ivan").unwrap().last().unwrap().hash);
        std::fs::remove_dir_all(&a.dir).ok();
    }

    /// Done-when: deleting or editing a line is found by `verify`.
    #[test]
    fn deleted_or_edited_line_is_found() {
        let a = LocalAudit::new(tmp("bad"));
        write(&a);
        let f = a.files("ivan")[0].clone();
        let orig = std::fs::read_to_string(&f).unwrap();

        let lines: Vec<&str> = orig.lines().collect();
        let deleted = [&lines[..2], &lines[3..]].concat().join("\n") + "\n";
        std::fs::write(&f, deleted).unwrap();
        let e = a.verify("ivan").unwrap_err().to_string();
        assert!(e.contains("chain is broken"), "{e}");

        std::fs::write(&f, orig.replace("delete ns n3", "get ns n3")).unwrap();
        let e = a.verify("ivan").unwrap_err().to_string();
        assert!(e.contains("changed after it was written"), "{e}");

        // removing the whole first month breaks the link into the next one
        std::fs::remove_file(&f).unwrap();
        assert!(a.verify("ivan").is_err());
        std::fs::remove_dir_all(&a.dir).ok();
    }

    #[test]
    fn parallel_writers_keep_the_chain() {
        let dir = tmp("par");
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let a = LocalAudit::new(dir);
                    for n in 0..20 {
                        a.record(&ev("2026-12-01T10:00:00Z", t * 100 + n)).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let a = LocalAudit::new(dir);
        assert_eq!(a.verify("ivan").unwrap().0, 160);
        std::fs::remove_dir_all(&a.dir).ok();
    }
}

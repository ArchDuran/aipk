//! Knowledge gaps, locally (docs/v2/ARCHITECTURE.md §7.1 `report_gap`, §9.4, E8-04).
//!
//! `~/.aipk/gaps/<twin>.jsonl`, one [`Gap`] per line. Until the team server exists (stage 2), an
//! engineer exports their gaps to a file and the senior imports them: ids are ULIDs, so files from
//! several people merge without duplicates.

use crate::ports::{Gap, GapSink};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// `~/.aipk/gaps` (or `$AIPK_HOME/gaps`).
pub fn default_dir() -> PathBuf {
    crate::trust::home().join("gaps")
}

pub struct LocalGaps {
    pub dir: PathBuf,
}

impl LocalGaps {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn file(&self, twin: &str) -> PathBuf {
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
        self.dir.join(format!("{safe}.jsonl"))
    }

    /// Twins with a gaps file.
    pub fn twins(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                    .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn list(&self, twin: &str) -> Result<Vec<Gap>> {
        read_file(&self.file(twin))
    }

    /// Merges gaps from a file (an export from a teammate). Returns how many were new.
    pub fn import(&self, from: &Path) -> Result<usize> {
        let incoming = read_file(from)?;
        let mut added = 0;
        let mut by_twin: std::collections::BTreeMap<String, Vec<Gap>> = Default::default();
        for g in incoming {
            by_twin.entry(g.twin.clone()).or_default().push(g);
        }
        for (twin, gaps) in by_twin {
            let mut seen: HashSet<String> = self.list(&twin)?.into_iter().map(|g| g.id).collect();
            for g in gaps {
                if seen.insert(g.id.clone()) {
                    self.append(&g)?;
                    added += 1;
                }
            }
        }
        Ok(added)
    }

    /// Rewrites the status of one gap (`answered`, `dismissed`).
    pub fn set_status(&self, twin: &str, id: &str, status: &str) -> Result<bool> {
        let mut gaps = self.list(twin)?;
        let mut hit = false;
        for g in gaps.iter_mut().filter(|g| g.id == id) {
            g.status = status.into();
            hit = true;
        }
        if hit {
            let text: String = gaps
                .iter()
                .map(|g| serde_json::to_string(g).map(|s| s + "\n"))
                .collect::<Result<_, _>>()?;
            let path = self.file(twin);
            let tmp = path.with_extension("jsonl.tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(tmp, path)?;
        }
        Ok(hit)
    }

    fn append(&self, g: &Gap) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("create {}", self.dir.display()))?;
        let path = self.file(&g.twin);
        // `read`: Windows refuses to lock a file opened for appending only
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        f.lock()?;
        writeln!(f, "{}", serde_json::to_string(g)?)?;
        f.unlock().ok();
        Ok(())
    }
}

fn read_file(path: &Path) -> Result<Vec<Gap>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(n, l)| {
            serde_json::from_str(l).with_context(|| format!("{}:{}", path.display(), n + 1))
        })
        .collect()
}

impl GapSink for LocalGaps {
    fn report(&self, mut gap: Gap) -> Result<String> {
        if gap.id.is_empty() {
            gap.id = format!("gap_{}", ulid::Ulid::new());
        }
        if gap.status.is_empty() {
            gap.status = "open".into();
        }
        // the same question twice from the same person is one gap
        let norm = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        if let Some(dup) = self.list(&gap.twin)?.into_iter().find(|g| {
            g.status == "open" && norm(&g.question) == norm(&gap.question) && g.user == gap.user
        }) {
            return Ok(dup.id);
        }
        self.append(&gap)?;
        Ok(gap.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("aipk-gaps-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn gap(q: &str, user: &str) -> Gap {
        Gap {
            ts: "2026-12-11T10:00:00Z".into(),
            twin: "ivan".into(),
            question: q.into(),
            user: Some(user.into()),
            ..Default::default()
        }
    }

    #[test]
    fn report_export_import_merge_without_duplicates() {
        let team = LocalGaps::new(tmp("team"));
        let a = team
            .report(gap("Как настроить VPN?", "a@acme.example"))
            .unwrap();
        let again = team
            .report(gap("как  настроить vpn?", "a@acme.example"))
            .unwrap();
        assert_eq!(a, again, "same question from the same person is one gap");
        team.report(gap("Кто владеет DNS?", "b@acme.example"))
            .unwrap();
        assert_eq!(team.list("ivan").unwrap().len(), 2);

        let senior = LocalGaps::new(tmp("senior"));
        senior
            .report(gap("Почему ночью растёт lag?", "c@acme.example"))
            .unwrap();
        assert_eq!(senior.import(&team.file("ivan")).unwrap(), 2);
        assert_eq!(
            senior.import(&team.file("ivan")).unwrap(),
            0,
            "import is idempotent"
        );
        assert_eq!(senior.list("ivan").unwrap().len(), 3);
        assert!(senior.set_status("ivan", &a, "answered").unwrap());
        assert_eq!(
            senior
                .list("ivan")
                .unwrap()
                .iter()
                .filter(|g| g.status == "open")
                .count(),
            2
        );
        std::fs::remove_dir_all(&team.dir).ok();
        std::fs::remove_dir_all(&senior.dir).ok();
    }
}

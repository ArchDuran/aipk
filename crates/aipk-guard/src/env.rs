//! Environment detectors (docs/v2/ARCHITECTURE.md §5.5, §7.2, E4-03).
//!
//! Facts about where a command would run: kube context, hostname, git branch, working directory,
//! AWS profile. They are matched against `policy.envs` (globs) to name the environment (`prod`, …).
//!
//! Nothing is spawned on the hot path: the kubeconfig is read as a file (kubectl is never run),
//! the git branch comes from `.git/HEAD`. Machine facts are cached for 30 s in
//! `~/.cache/aipk/env.json`; the cache key includes the kubeconfig files' modification times, so a
//! `kubectl config use-context` is seen at once.
//!
//! Facts of one command override the machine: `--context` / `--kube-context`, `KUBECONFIG=…` or
//! `AWS_PROFILE=…` in front of the command, `--profile`, and `ssh host` (the host becomes the
//! hostname; local kube context, branch and path no longer apply).

use crate::shell::SimpleCommand;
use aipk_core::model::EnvDetect;
use globset::{Glob, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CACHE_TTL_SECS: u64 = 30;
const CACHE_MAX_ENTRIES: usize = 32;

/// What is known about the place a command runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kube_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aws_profile: Option<String>,
}

/// Reads facts. Holds the process environment and home so tests can supply their own.
#[derive(Debug, Clone)]
pub struct Detector {
    pub env: BTreeMap<String, String>,
    pub home: Option<PathBuf>,
    /// `None` disables the cache.
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    entries: BTreeMap<String, CacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    at: u64,
    facts: Facts,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Detector {
    /// The real process: its environment, `$HOME`, and `$XDG_CACHE_HOME/aipk` or `~/.cache/aipk`.
    pub fn from_process() -> Detector {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        let home = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .map(PathBuf::from);
        let cache_dir = env
            .get("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".cache")))
            .map(|c| c.join("aipk"));
        Detector {
            env,
            home,
            cache_dir,
        }
    }

    /// Facts of this machine for a working directory (cached).
    pub fn machine(&self, cwd: &Path) -> Facts {
        let key = self.cache_key(cwd);
        if let Some(f) = self.cache_get(&key) {
            return f;
        }
        let facts = Facts {
            kube_context: self.kube_context(None),
            hostname: self.hostname(),
            git_branch: git_branch(cwd),
            path: Some(cwd.to_string_lossy().into_owned()),
            aws_profile: self
                .env
                .get("AWS_PROFILE")
                .or_else(|| self.env.get("AWS_DEFAULT_PROFILE"))
                .cloned(),
        };
        self.cache_put(&key, &facts);
        facts
    }

    /// Facts for one command: the machine's, overridden by what the command itself says.
    pub fn for_command(&self, machine: &Facts, cmd: &SimpleCommand) -> Facts {
        let mut f = machine.clone();
        if let Some(host) = &cmd.host {
            f = Facts {
                hostname: Some(host.clone()),
                aws_profile: f.aws_profile,
                ..Default::default()
            };
        }
        let cmd_env = |k: &str| {
            cmd.env
                .iter()
                .rev()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
        };
        if let Some(kc) = cmd_env("KUBECONFIG") {
            f.kube_context = self.kube_context(Some(&kc));
        }
        if let Some(p) = cmd_env("AWS_PROFILE") {
            f.aws_profile = Some(p);
        }
        let args = cmd.args();
        match cmd.program() {
            "kubectl" | "oc" | "k" | "helm" | "stern" | "k9s" | "kubectx" => {
                for flag in ["--context", "--kube-context"] {
                    if let Some(v) = flag_value(args, flag) {
                        f.kube_context = Some(v);
                    }
                }
                if let Some(kc) = flag_value(args, "--kubeconfig") {
                    if flag_value(args, "--context").is_none()
                        && flag_value(args, "--kube-context").is_none()
                    {
                        f.kube_context = self.kube_context(Some(&kc));
                    }
                }
            }
            "aws" => {
                if let Some(p) = flag_value(args, "--profile") {
                    f.aws_profile = Some(p);
                }
            }
            _ => {}
        }
        f
    }

    fn kubeconfig_paths(&self, explicit: Option<&str>) -> Vec<PathBuf> {
        let sep = if cfg!(windows) { ';' } else { ':' };
        let list = explicit
            .map(String::from)
            .or_else(|| self.env.get("KUBECONFIG").cloned());
        match list {
            Some(l) if !l.is_empty() => l
                .split(sep)
                .filter(|p| !p.is_empty())
                .map(|p| self.expand(p))
                .collect(),
            _ => self
                .home
                .iter()
                .map(|h| h.join(".kube").join("config"))
                .collect(),
        }
    }

    fn expand(&self, p: &str) -> PathBuf {
        match (p.strip_prefix("~/"), &self.home) {
            (Some(rest), Some(h)) => h.join(rest),
            _ => PathBuf::from(p),
        }
    }

    /// `current-context` of the first kubeconfig that has one (as kubectl merges them).
    fn kube_context(&self, explicit: Option<&str>) -> Option<String> {
        self.kubeconfig_paths(explicit).iter().find_map(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|t| current_context(&t))
        })
    }

    fn hostname(&self) -> Option<String> {
        let from_file = |p: &str| {
            std::fs::read_to_string(p)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        self.env
            .get("AIPK_HOSTNAME")
            .cloned()
            .or_else(|| from_file("/proc/sys/kernel/hostname"))
            .or_else(|| from_file("/etc/hostname"))
            .or_else(|| self.env.get("HOSTNAME").cloned())
            .or_else(|| self.env.get("COMPUTERNAME").cloned())
            .or_else(|| {
                // macOS has no hostname file; this only runs on a cache miss
                std::process::Command::new("hostname")
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .filter(|s| !s.is_empty())
            })
    }

    fn cache_key(&self, cwd: &Path) -> String {
        let mut key = cwd.to_string_lossy().into_owned();
        for p in self.kubeconfig_paths(None) {
            let mtime = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            key.push_str(&format!("|{}@{mtime}", p.display()));
        }
        for v in ["AWS_PROFILE", "AWS_DEFAULT_PROFILE", "AIPK_HOSTNAME"] {
            key.push_str(&format!(
                "|{}",
                self.env.get(v).map(String::as_str).unwrap_or("")
            ));
        }
        key
    }

    fn cache_path(&self) -> Option<PathBuf> {
        self.cache_dir.as_ref().map(|d| d.join("env.json"))
    }

    fn cache_get(&self, key: &str) -> Option<Facts> {
        let text = std::fs::read_to_string(self.cache_path()?).ok()?;
        let file: CacheFile = serde_json::from_str(&text).ok()?;
        let e = file.entries.get(key)?;
        (now().saturating_sub(e.at) < CACHE_TTL_SECS).then(|| e.facts.clone())
    }

    /// Best effort: a cache that cannot be written only costs speed.
    fn cache_put(&self, key: &str, facts: &Facts) {
        let Some(path) = self.cache_path() else {
            return;
        };
        let mut file: CacheFile = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let t = now();
        file.entries
            .retain(|_, e| t.saturating_sub(e.at) < CACHE_TTL_SECS);
        file.entries.insert(
            key.to_string(),
            CacheEntry {
                at: t,
                facts: facts.clone(),
            },
        );
        while file.entries.len() > CACHE_MAX_ENTRIES {
            let oldest = file
                .entries
                .iter()
                .min_by_key(|(_, e)| e.at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => file.entries.remove(&k),
                None => break,
            };
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // write then rename, so a concurrent hook never reads half a file
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        if let Ok(text) = serde_json::to_string(&file) {
            if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut found = None;
    for (i, a) in args.iter().enumerate() {
        if a == flag {
            found = args.get(i + 1).cloned();
        } else if let Some(v) = a.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
            found = Some(v.to_string());
        }
    }
    found
}

/// `current-context:` from kubeconfig text without parsing the whole YAML (certificates inside
/// can make it large).
fn current_context(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let v = l.strip_prefix("current-context:")?.trim();
        let v = v.trim_matches(|c| c == '"' || c == '\'');
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// Branch from `.git/HEAD`, walking up from `cwd`; worktrees and submodules (`.git` file) too.
/// A detached HEAD gives the short commit id.
pub fn git_branch(cwd: &Path) -> Option<String> {
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        let dotgit = d.join(".git");
        if dotgit.is_dir() {
            return head_of(&dotgit);
        }
        if dotgit.is_file() {
            let text = std::fs::read_to_string(&dotgit).ok()?;
            let rel = text.trim().strip_prefix("gitdir:")?.trim().to_string();
            let gitdir = if Path::new(&rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                d.join(rel)
            };
            return head_of(&gitdir);
        }
        dir = d.parent();
    }
    None
}

fn head_of(gitdir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(r) => Some(
            r.trim()
                .strip_prefix("refs/heads/")
                .unwrap_or(r.trim())
                .to_string(),
        ),
        None => Some(head.chars().take(12).collect()),
    }
}

/// `policy.envs` compiled to glob matchers.
#[derive(Debug, Clone, Default)]
pub struct EnvMatcher {
    envs: Vec<(String, CompiledEnv)>,
}

#[derive(Debug, Clone, Default)]
struct CompiledEnv {
    kube_context: Vec<GlobMatcher>,
    hostname: Vec<GlobMatcher>,
    git_branch: Vec<GlobMatcher>,
    path: Vec<GlobMatcher>,
    aws_profile: Vec<GlobMatcher>,
}

fn compile(patterns: &[String], what: &str) -> anyhow::Result<Vec<GlobMatcher>> {
    patterns
        .iter()
        .map(|p| {
            // `*` in a path pattern should cross `/` (`/srv/prod/*`), as people expect from `policy.envs`
            Glob::new(p)
                .map(|g| g.compile_matcher())
                .map_err(|e| anyhow::anyhow!("envs: bad {what} pattern `{p}`: {e}"))
        })
        .collect()
}

impl EnvMatcher {
    pub fn new(envs: &BTreeMap<String, EnvDetect>) -> anyhow::Result<EnvMatcher> {
        let mut out = Vec::new();
        for (name, d) in envs {
            out.push((
                name.clone(),
                CompiledEnv {
                    kube_context: compile(&d.kube_context, "kube_context")?,
                    hostname: compile(&d.hostname, "hostname")?,
                    git_branch: compile(&d.git_branch, "git_branch")?,
                    path: compile(&d.path, "path")?,
                    aws_profile: compile(&d.aws_profile, "aws_profile")?,
                },
            ));
        }
        Ok(EnvMatcher { envs: out })
    }

    /// Every environment whose any detector matches, with the reason (`kube_context=prod-eu-1`).
    pub fn matches(&self, f: &Facts) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (name, e) in &self.envs {
            let checks: [(&str, &Vec<GlobMatcher>, &Option<String>); 5] = [
                ("kube_context", &e.kube_context, &f.kube_context),
                ("hostname", &e.hostname, &f.hostname),
                ("git_branch", &e.git_branch, &f.git_branch),
                ("path", &e.path, &f.path),
                ("aws_profile", &e.aws_profile, &f.aws_profile),
            ];
            if let Some((what, value)) = checks.iter().find_map(|(what, ms, v)| {
                v.as_ref()
                    .filter(|v| ms.iter().any(|m| m.is_match(v.as_str())))
                    .map(|v| (*what, v))
            }) {
                out.push((name.clone(), format!("{what}={value}")));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;

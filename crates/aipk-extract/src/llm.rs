//! LLM backends (docs/v2/ARCHITECTURE.md §9.2, E6-07).
//!
//! One trait, five ways to reach a model. The two CLI backends use the senior's own
//! subscription, so no API key is needed:
//! - `claude-cli`: `claude -p --output-format json --json-schema <schema> --tools "" --setting-sources ""
//!   --no-session-persistence` (Claude Code 2.1, checked 2026-12-11). The answer is in
//!   `structured_output`; usage in `usage`.
//! - `codex-cli`: `codex exec --ephemeral --skip-git-repo-check -s read-only --output-schema <file>
//!   -o <file> --json -c mcp_servers.<name>.enabled=false … -` (codex-cli 0.172, checked 2026-12-11:
//!   `-c mcp_servers={}` merges instead of replacing, so every configured server is switched off by
//!   name — extraction needs no tools and must not wait on the user's MCP servers). The final message
//!   is written to the `-o` file; usage comes from the `turn.completed` event.
//! - `anthropic`: `POST /v1/messages`, `anthropic-version: 2026-10-21`, structured output through
//!   `output_config.format = {type: json_schema, schema}`; `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`.
//! - `openai`: any OpenAI-compatible `POST /chat/completions` with `response_format: json_schema`.
//! - `ollama`: `POST /api/chat` with `format: <schema>`.
//!
//! Every answer is checked against the schema ([`check`]); an invalid answer is asked again with
//! the problems listed (up to [`RETRIES`] times). Transport errors are retried with backoff.
//! Schemas are written in the strict subset all backends accept: every property required,
//! `additionalProperties: false`, optional values as `["string", "null"]`.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const RETRIES: usize = 3;

#[derive(Debug, Clone)]
pub struct Req {
    pub system: String,
    pub prompt: String,
    pub schema: Value,
    pub max_tokens: u32,
}

impl Req {
    pub fn new(system: impl Into<String>, prompt: impl Into<String>, schema: Value) -> Req {
        Req {
            system: system.into(),
            prompt: prompt.into(),
            schema,
            max_tokens: 16000,
        }
    }

    /// Stable key of the request: replay files are named by it.
    pub fn key(&self) -> String {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(self.system.as_bytes());
        h.update([0]);
        h.update(self.prompt.as_bytes());
        h.update([0]);
        h.update(self.schema.to_string().as_bytes());
        format!("{:x}", h.finalize())[..20].to_string()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

#[derive(Debug, Clone)]
pub struct Resp {
    pub value: Value,
    pub usage: Usage,
}

/// An error that a retry will not fix (bad key, bad request, model refused).
#[derive(Debug)]
pub struct Fatal(pub String);

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Fatal {}

pub trait LlmBackend: Send + Sync {
    /// `claude-cli`, `anthropic:claude-opus-5-5`…
    fn name(&self) -> String;
    /// One raw call; the value is not checked against the schema yet.
    fn call(&self, req: &Req) -> Result<Resp>;
}

/// Calls, tokens and time across a run (shared between threads).
#[derive(Debug)]
pub struct Meter {
    pub calls: AtomicU64,
    pub retries: AtomicU64,
    pub failures: AtomicU64,
    pub input: AtomicU64,
    pub output: AtomicU64,
    pub started: Instant,
}

impl Default for Meter {
    fn default() -> Self {
        Meter {
            calls: AtomicU64::new(0),
            retries: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            input: AtomicU64::new(0),
            output: AtomicU64::new(0),
            started: Instant::now(),
        }
    }
}

impl Meter {
    pub fn add(&self, u: Usage) {
        self.input.fetch_add(u.input, Ordering::Relaxed);
        self.output.fetch_add(u.output, Ordering::Relaxed);
    }
    pub fn summary(&self) -> String {
        format!(
            "{} calls, {} retries, {} errors, tokens {} → {}, {:.0} s",
            self.calls.load(Ordering::Relaxed),
            self.retries.load(Ordering::Relaxed),
            self.failures.load(Ordering::Relaxed),
            self.input.load(Ordering::Relaxed),
            self.output.load(Ordering::Relaxed),
            self.started.elapsed().as_secs_f64()
        )
    }
}

/// A call checked against the schema, retried on invalid JSON and transient errors.
pub fn complete(b: &dyn LlmBackend, req: &Req, meter: &Meter) -> Result<Value> {
    let mut r = req.clone();
    let mut last = String::new();
    for attempt in 0..=RETRIES {
        if attempt > 0 {
            meter.retries.fetch_add(1, Ordering::Relaxed);
        }
        meter.calls.fetch_add(1, Ordering::Relaxed);
        match b.call(&r) {
            Ok(resp) => {
                meter.add(resp.usage);
                let problems = check(&resp.value, &req.schema);
                if problems.is_empty() {
                    return Ok(resp.value);
                }
                last = problems.join("; ");
                r.prompt = format!(
                    "{}\n\nYour previous answer failed the schema check: {last}. Answer again, strictly following the schema.",
                    req.prompt
                );
            }
            Err(e) if e.downcast_ref::<Fatal>().is_some() => {
                meter.failures.fetch_add(1, Ordering::Relaxed);
                return Err(e);
            }
            Err(e) => {
                last = format!("{e:#}");
                if attempt < RETRIES {
                    std::thread::sleep(Duration::from_millis(500 << attempt.min(4)));
                }
            }
        }
    }
    meter.failures.fetch_add(1, Ordering::Relaxed);
    bail!(
        "{}: no valid answer after {} tries: {last}",
        b.name(),
        RETRIES + 1
    )
}

/// The subset of JSON Schema the prompts use: type (or a list), properties, required,
/// additionalProperties: false, items, enum, minimum/maximum.
pub fn check(v: &Value, schema: &Value) -> Vec<String> {
    let mut out = Vec::new();
    check_at(v, schema, "$", &mut out);
    out
}

fn type_ok(v: &Value, t: &str) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        _ => true,
    }
}

fn check_at(v: &Value, s: &Value, at: &str, out: &mut Vec<String>) {
    if out.len() > 10 {
        return;
    }
    let types: Vec<&str> = match &s["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if !types.is_empty() && !types.iter().any(|t| type_ok(v, t)) {
        out.push(format!("{at}: expected {}", types.join("|")));
        return;
    }
    if let Some(e) = s["enum"].as_array() {
        if !e.contains(v) {
            out.push(format!("{at}: must be one of {}", Value::Array(e.clone())));
        }
    }
    if let Some(n) = v.as_f64() {
        if s["minimum"].as_f64().is_some_and(|m| n < m)
            || s["maximum"].as_f64().is_some_and(|m| n > m)
        {
            out.push(format!("{at}: out of range"));
        }
    }
    if let Value::Object(o) = v {
        let props = s["properties"].as_object();
        for r in s["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !o.contains_key(r) {
                out.push(format!("{at}.{r}: missing"));
            }
        }
        for (k, x) in o {
            match props.and_then(|p| p.get(k)) {
                Some(ps) => check_at(x, ps, &format!("{at}.{k}"), out),
                None if s["additionalProperties"] == Value::Bool(false) => {
                    out.push(format!("{at}.{k}: unknown field"))
                }
                None => {}
            }
        }
    }
    if let (Value::Array(a), Some(items)) = (v, s.get("items")) {
        for (i, x) in a.iter().enumerate() {
            check_at(x, items, &format!("{at}[{i}]"), out);
        }
    }
}

/// JSON out of model text: a bare object, or one inside a ```json fence or prose.
pub fn parse_json_text(t: &str) -> Result<Value> {
    let t = t.trim();
    if let Ok(v) = serde_json::from_str(t) {
        return Ok(v);
    }
    let start = t
        .find(['{', '['])
        .ok_or_else(|| anyhow!("no JSON in the answer: {}", head(t)))?;
    let end = t
        .rfind(['}', ']'])
        .ok_or_else(|| anyhow!("no JSON in the answer: {}", head(t)))?;
    serde_json::from_str(&t[start..=end])
        .with_context(|| format!("bad JSON in the answer: {}", head(t)))
}

fn head(t: &str) -> String {
    t.chars().take(200).collect()
}

// ───────────────────────────── CLI backends ─────────────────────────────

/// `name` on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn run(mut cmd: Command, stdin: &str, timeout: Duration) -> Result<(String, String)> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("start {:?}", cmd.get_program()))?;
    child.stdin.take().unwrap().write_all(stdin.as_bytes())?;
    let out_h = {
        let mut o = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut o, &mut s).ok();
            s
        })
    };
    let err_h = {
        let mut o = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut o, &mut s).ok();
            s
        })
    };
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > timeout {
            child.kill().ok();
            child.wait().ok();
            bail!(
                "{:?}: no answer in {}s",
                cmd.get_program(),
                timeout.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let (out, err) = (
        out_h.join().unwrap_or_default(),
        err_h.join().unwrap_or_default(),
    );
    if !status.success() {
        bail!(
            "{:?} exited with {status}: {}",
            cmd.get_program(),
            head(
                err.lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or(&out)
            )
        );
    }
    Ok((out, err))
}

fn scratch_dir() -> Result<PathBuf> {
    let d = std::env::temp_dir().join(format!(
        "aipk-llm-{}-{}",
        std::process::id(),
        ulid::Ulid::new()
    ));
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

pub struct ClaudeCli {
    pub bin: PathBuf,
    pub model: Option<String>,
    pub timeout: Duration,
}

impl LlmBackend for ClaudeCli {
    fn name(&self) -> String {
        match &self.model {
            Some(m) => format!("claude-cli:{m}"),
            None => "claude-cli".into(),
        }
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let dir = scratch_dir()?;
        let mut c = Command::new(&self.bin);
        c.current_dir(&dir)
            .env_remove("CLAUDECODE")
            .args(["-p", "--output-format", "json", "--no-session-persistence"])
            .args(["--tools", "", "--setting-sources", ""])
            .arg("--json-schema")
            .arg(req.schema.to_string())
            .arg("--system-prompt")
            .arg(&req.system);
        if let Some(m) = &self.model {
            c.args(["--model", m]);
        }
        let r = run(c, &req.prompt, self.timeout);
        std::fs::remove_dir_all(&dir).ok();
        let (out, _) = r?;
        let v: Value = parse_json_text(&out).context("claude -p output")?;
        if v["is_error"] == Value::Bool(true) {
            let msg = v["result"].as_str().unwrap_or("error").to_string();
            if msg.contains("login") || msg.contains("auth") {
                return Err(Fatal(format!("claude: {msg} (run `claude` once and log in)")).into());
            }
            bail!("claude: {msg}");
        }
        let u = &v["usage"];
        let usage = Usage {
            input: [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ]
            .iter()
            .filter_map(|k| u[*k].as_u64())
            .sum(),
            output: u["output_tokens"].as_u64().unwrap_or(0),
        };
        let value = match v.get("structured_output") {
            Some(s) if !s.is_null() => s.clone(),
            _ => parse_json_text(v["result"].as_str().unwrap_or(""))?,
        };
        Ok(Resp { value, usage })
    }
}

pub struct CodexCli {
    pub bin: PathBuf,
    pub model: Option<String>,
    pub timeout: Duration,
}

impl LlmBackend for CodexCli {
    fn name(&self) -> String {
        match &self.model {
            Some(m) => format!("codex-cli:{m}"),
            None => "codex-cli".into(),
        }
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let dir = scratch_dir()?;
        std::fs::write(dir.join("schema.json"), req.schema.to_string())?;
        let mut c = Command::new(&self.bin);
        c.current_dir(&dir)
            .args([
                "exec",
                "--ephemeral",
                "--skip-git-repo-check",
                "-s",
                "read-only",
            ])
            .args(["--color", "never", "--json"])
            .args(["--output-schema", "schema.json", "-o", "answer.txt"]);
        for name in codex_mcp_servers() {
            let key = if name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            {
                name
            } else {
                format!("\"{}\"", name.replace('"', "\\\""))
            };
            c.arg("-c").arg(format!("mcp_servers.{key}.enabled=false"));
        }
        if let Some(m) = &self.model {
            c.args(["-m", m]);
        }
        c.arg("-");
        let prompt = format!("{}\n\n---\n\n{}", req.system, req.prompt);
        let r = run(c, &prompt, self.timeout);
        let answer = std::fs::read_to_string(dir.join("answer.txt"));
        std::fs::remove_dir_all(&dir).ok();
        let (out, _) = r?;
        let mut usage = Usage::default();
        for l in out.lines() {
            if let Ok(e) = serde_json::from_str::<Value>(l) {
                if e["type"] == "turn.completed" {
                    usage.input += e["usage"]["input_tokens"].as_u64().unwrap_or(0);
                    usage.output += e["usage"]["output_tokens"].as_u64().unwrap_or(0);
                }
                if e["type"] == "turn.failed" || e["type"] == "error" {
                    bail!("codex: {}", head(&e.to_string()));
                }
            }
        }
        let text = answer.context("codex wrote no answer")?;
        Ok(Resp {
            value: parse_json_text(&text)?,
            usage,
        })
    }
}

/// MCP servers in `$CODEX_HOME/config.toml` (default `~/.codex`).
fn codex_mcp_servers() -> Vec<String> {
    let home = env("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".codex")));
    let Some(text) = home.and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok()) else {
        return vec![];
    };
    text.parse::<toml::Table>()
        .ok()
        .and_then(|t| {
            t.get("mcp_servers")?
                .as_table()
                .map(|m| m.keys().cloned().collect())
        })
        .unwrap_or_default()
}

// ───────────────────────────── HTTP backends ─────────────────────────────

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

/// POST JSON; 4xx except 408/429 is fatal, 5xx/429 retried by [`complete`].
fn post(a: &ureq::Agent, url: &str, headers: &[(&str, String)], body: &Value) -> Result<Value> {
    let mut rq = a.post(url);
    for (k, v) in headers {
        rq = rq.header(*k, v);
    }
    let mut resp = rq.send_json(body).with_context(|| format!("POST {url}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    if status >= 400 {
        let msg = format!("{url}: HTTP {status}: {}", head(&text));
        if status == 408 || status == 429 || status >= 500 {
            bail!(msg);
        }
        return Err(Fatal(msg).into());
    }
    serde_json::from_str(&text).with_context(|| format!("{url}: not JSON: {}", head(&text)))
}

pub struct Anthropic {
    pub base: String,
    pub key: Option<String>,
    pub token: Option<String>,
    pub model: String,
    pub timeout: Duration,
}

pub const ANTHROPIC_DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

impl LlmBackend for Anthropic {
    fn name(&self) -> String {
        format!("anthropic:{}", self.model)
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let mut h = vec![("anthropic-version", ANTHROPIC_VERSION.to_string())];
        match (&self.key, &self.token) {
            (Some(k), _) => h.push(("x-api-key", k.clone())),
            (None, Some(t)) => h.push(("authorization", format!("Bearer {t}"))),
            _ => return Err(Fatal("ANTHROPIC_API_KEY is not set".into()).into()),
        }
        let body = json!({
            "model": self.model,
            "max_tokens": req.max_tokens,
            "system": req.system,
            "messages": [{"role": "user", "content": req.prompt}],
            "output_config": {"format": {"type": "json_schema", "schema": req.schema}},
        });
        let v = post(
            &agent(self.timeout),
            &format!("{}/v1/messages", self.base.trim_end_matches('/')),
            &h,
            &body,
        )?;
        if v["stop_reason"] == "refusal" {
            return Err(Fatal(format!(
                "anthropic: the model declined ({})",
                v["stop_details"]["category"]
            ))
            .into());
        }
        let text: String = v["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect();
        let u = &v["usage"];
        Ok(Resp {
            value: parse_json_text(&text)?,
            usage: Usage {
                input: [
                    "input_tokens",
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                ]
                .iter()
                .filter_map(|k| u[*k].as_u64())
                .sum(),
                output: u["output_tokens"].as_u64().unwrap_or(0),
            },
        })
    }
}

pub struct OpenAi {
    pub base: String,
    pub key: Option<String>,
    pub model: String,
    pub timeout: Duration,
}

impl LlmBackend for OpenAi {
    fn name(&self) -> String {
        format!("openai:{}", self.model)
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let mut h = vec![];
        if let Some(k) = &self.key {
            h.push(("authorization", format!("Bearer {k}")));
        }
        let body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": req.system},
                {"role": "user", "content": req.prompt},
            ],
            "response_format": {"type": "json_schema", "json_schema": {"name": "answer", "schema": req.schema, "strict": true}},
        });
        let v = post(
            &agent(self.timeout),
            &format!("{}/chat/completions", self.base.trim_end_matches('/')),
            &h,
            &body,
        )?;
        let m = &v["choices"][0]["message"];
        if let Some(r) = m["refusal"].as_str() {
            return Err(Fatal(format!("openai: the model declined: {r}")).into());
        }
        Ok(Resp {
            value: parse_json_text(m["content"].as_str().unwrap_or(""))?,
            usage: Usage {
                input: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                output: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
            },
        })
    }
}

pub struct Ollama {
    pub base: String,
    pub model: String,
    pub timeout: Duration,
}

impl LlmBackend for Ollama {
    fn name(&self) -> String {
        format!("ollama:{}", self.model)
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let body = json!({
            "model": self.model,
            "stream": false,
            "format": req.schema,
            "options": {"temperature": 0},
            "messages": [
                {"role": "system", "content": req.system},
                {"role": "user", "content": req.prompt},
            ],
        });
        let v = post(
            &agent(self.timeout),
            &format!("{}/api/chat", self.base.trim_end_matches('/')),
            &[],
            &body,
        )?;
        Ok(Resp {
            value: parse_json_text(v["message"]["content"].as_str().unwrap_or(""))?,
            usage: Usage {
                input: v["prompt_eval_count"].as_u64().unwrap_or(0),
                output: v["eval_count"].as_u64().unwrap_or(0),
            },
        })
    }
}

// ───────────────────────────── test doubles ─────────────────────────────

/// Answers from a function (tests).
pub struct Mock<F: Fn(&Req) -> Result<Value> + Send + Sync>(pub F);

impl<F: Fn(&Req) -> Result<Value> + Send + Sync> LlmBackend for Mock<F> {
    fn name(&self) -> String {
        "mock".into()
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        Ok(Resp {
            value: (self.0)(req)?,
            usage: Usage {
                input: (req.prompt.len() / 4) as u64,
                output: 50,
            },
        })
    }
}

/// Answers recorded earlier (`replay:<dir>`): `<dir>/<key>.json`. Golden tests run on these.
pub struct Replay {
    pub dir: PathBuf,
}

impl LlmBackend for Replay {
    fn name(&self) -> String {
        format!("replay:{}", self.dir.display())
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let p = self.dir.join(format!("{}.json", req.key()));
        let text = std::fs::read_to_string(&p).map_err(|_| {
            Fatal(format!(
                "no recorded answer {} (record with --record)",
                p.display()
            ))
        })?;
        Ok(Resp {
            value: serde_json::from_str(&text)?,
            usage: Usage::default(),
        })
    }
}

/// Wraps a live backend and saves each valid answer for [`Replay`].
pub struct Record {
    pub inner: Box<dyn LlmBackend>,
    pub dir: PathBuf,
}

impl LlmBackend for Record {
    fn name(&self) -> String {
        format!(
            "{} (recording to {})",
            self.inner.name(),
            self.dir.display()
        )
    }
    fn call(&self, req: &Req) -> Result<Resp> {
        let r = self.inner.call(req)?;
        if check(&r.value, &req.schema).is_empty() {
            std::fs::create_dir_all(&self.dir)?;
            std::fs::write(
                self.dir.join(format!("{}.json", req.key())),
                serde_json::to_string_pretty(&r.value)?,
            )?;
        }
        Ok(r)
    }
}

// ───────────────────────────── choosing ─────────────────────────────

pub const BACKENDS: &[&str] = &["claude-cli", "codex-cli", "anthropic", "openai", "ollama"];

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

fn ollama_base() -> String {
    env("OLLAMA_HOST")
        .map(|h| {
            if h.starts_with("http") {
                h
            } else {
                format!("http://{h}")
            }
        })
        .unwrap_or_else(|| "http://127.0.0.1:11434".into())
}

fn ollama_up(base: &str) -> bool {
    agent(Duration::from_millis(800))
        .get(&format!("{base}/api/tags"))
        .call()
        .is_ok_and(|r| r.status().is_success())
}

/// `spec`: `auto` (or None: `AIPK_LLM`, then auto), a backend name, `name:model`, `replay:<dir>`.
/// Auto order: claude CLI, codex CLI, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, a running ollama.
pub fn select(spec: Option<&str>, model: Option<String>) -> Result<Box<dyn LlmBackend>> {
    let spec = spec
        .map(String::from)
        .or_else(|| env("AIPK_LLM"))
        .unwrap_or_else(|| "auto".into());
    if let Some(dir) = spec.strip_prefix("replay:") {
        return Ok(Box::new(Replay { dir: dir.into() }));
    }
    let (name, inline_model) = match spec.split_once(':') {
        Some((n, m)) => (n.to_string(), Some(m.to_string())),
        None => (spec.clone(), None),
    };
    let model = model.or(inline_model).or_else(|| env("AIPK_MODEL"));
    let timeout = Duration::from_secs(
        env("AIPK_LLM_TIMEOUT")
            .and_then(|t| t.parse().ok())
            .unwrap_or(600),
    );
    let name = if name == "auto" {
        if which("claude").is_some() {
            "claude-cli"
        } else if which("codex").is_some() {
            "codex-cli"
        } else if env("ANTHROPIC_API_KEY")
            .or_else(|| env("ANTHROPIC_AUTH_TOKEN"))
            .is_some()
        {
            "anthropic"
        } else if env("OPENAI_API_KEY").is_some() {
            "openai"
        } else if ollama_up(&ollama_base()) {
            "ollama"
        } else {
            bail!(
                "no LLM found: install Claude Code (`claude`) or Codex (`codex`) and log in, \
                 or set ANTHROPIC_API_KEY / OPENAI_API_KEY, or start ollama; then --llm <{}>",
                BACKENDS.join("|")
            )
        }
        .to_string()
    } else {
        name
    };
    Ok(match name.as_str() {
        "claude-cli" => Box::new(ClaudeCli {
            bin: which("claude").context("`claude` is not on PATH")?,
            model,
            timeout,
        }),
        "codex-cli" => Box::new(CodexCli {
            bin: which("codex").context("`codex` is not on PATH")?,
            model,
            timeout,
        }),
        "anthropic" => Box::new(Anthropic {
            base: env("ANTHROPIC_BASE_URL").unwrap_or_else(|| "https://api.anthropic.com".into()),
            key: env("ANTHROPIC_API_KEY"),
            token: env("ANTHROPIC_AUTH_TOKEN"),
            model: model.unwrap_or_else(|| ANTHROPIC_DEFAULT_MODEL.into()),
            timeout,
        }),
        "openai" => Box::new(OpenAi {
            base: env("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com/v1".into()),
            key: env("OPENAI_API_KEY"),
            model: model
                .or_else(|| env("OPENAI_MODEL"))
                .context("openai: name the model (--model or OPENAI_MODEL)")?,
            timeout,
        }),
        "ollama" => Box::new(Ollama {
            base: ollama_base(),
            model: model
                .or_else(|| env("OLLAMA_MODEL"))
                .context("ollama: name the model (--model or OLLAMA_MODEL), e.g. qwen3:14b")?,
            timeout,
        }),
        other => bail!("unknown LLM backend `{other}`: {}", BACKENDS.join(", ")),
    })
}

/// Maps `f` over `items` with `workers` threads, keeping the order.
pub fn par_map<T: Send, R: Send>(
    items: Vec<T>,
    workers: usize,
    f: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let n = items.len();
    let queue = std::sync::Mutex::new(items.into_iter().enumerate());
    let results = std::sync::Mutex::new((0..n).map(|_| None).collect::<Vec<Option<R>>>());
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, n.max(1)) {
            s.spawn(|| loop {
                let next = queue.lock().unwrap().next();
                let Some((i, item)) = next else { break };
                let r = f(item);
                results.lock().unwrap()[i] = Some(r);
            });
        }
    });
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("every item mapped"))
        .collect()
}

#[cfg(test)]
mod tests;

//! `cargo xtask bench-hook` (E4-07): cold-start latency of `aipk hook` on a package of ~20 MB.
//!
//! Builds a twin from `fixtures/twins/ivan` padded with synthetic claims until the package
//! reaches the target size, then starts the real binary once per call, as a harness does, and
//! times it from spawn to exit. Fails when p95 of a guard call (PreToolUse) exceeds the budget
//! (§7.2, P9: 50 ms) or p95 of a context call (SessionStart, UserPromptSubmit) exceeds the
//! answer budget (200 ms).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

pub struct Opts {
    pub bin: PathBuf,
    pub mb: u64,
    pub runs: usize,
    pub guard_ms: f64,
    pub context_ms: f64,
}

impl Opts {
    pub fn parse(args: &[&str]) -> Result<Self, String> {
        let mut o = Opts {
            bin: PathBuf::from("target/release/aipk"),
            mb: 20,
            runs: 100,
            guard_ms: 50.0,
            context_ms: 200.0,
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut val = || it.next().ok_or(format!("{a} needs a value"));
            match *a {
                "--bin" => o.bin = PathBuf::from(val()?),
                "--mb" => o.mb = val()?.parse().map_err(|e| format!("--mb: {e}"))?,
                "--runs" => o.runs = val()?.parse().map_err(|e| format!("--runs: {e}"))?,
                "--budget-ms" => {
                    o.guard_ms = val()?.parse().map_err(|e| format!("--budget-ms: {e}"))?
                }
                "--context-budget-ms" => {
                    o.context_ms = val()?
                        .parse()
                        .map_err(|e| format!("--context-budget-ms: {e}"))?
                }
                _ => return Err(format!("unknown argument `{a}`")),
            }
        }
        Ok(o)
    }
}

/// Deterministic pseudo-random numbers (xorshift): the same package on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[(self.next() % xs.len() as u64) as usize]
    }
    /// A made-up identifier: keeps gzip from shrinking the padding to nothing.
    fn word(&mut self) -> String {
        const A: &[u8] = b"abcdefghijkmnopqrstuvwxyz0123456789";
        let n = 4 + self.next() % 8;
        (0..n)
            .map(|_| A[(self.next() % A.len() as u64) as usize] as char)
            .collect()
    }
}

const WORDS: &[&str] = &[
    "сервис",
    "деплой",
    "кластер",
    "очередь",
    "таймаут",
    "реплика",
    "миграция",
    "алерт",
    "нагрузка",
    "балансер",
    "кеш",
    "лимит",
    "бэкап",
    "ротация",
    "конфиг",
    "метрики",
    "nginx",
    "postgres",
    "kafka",
    "redis",
    "helm",
    "terraform",
    "ingress",
    "pod",
    "node",
    "latency",
];
const TOPICS: &[&str] = &[
    "kubernetes",
    "postgres",
    "kafka",
    "deploy",
    "network",
    "logs",
];
const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Synthetic knowledge on top of the fixture: a large twin has a few thousand claims.
const CLAIMS: u64 = 3000;
/// Claims per synthetic source.
const PER_SOURCE: u64 = 100;

fn ulid(prefix: &str, n: u64) -> String {
    let mut id = format!("{prefix}01JF");
    let mut x = n;
    for _ in 0..22 {
        id.push(CROCKFORD[(x % 32) as usize] as char);
        x /= 32;
    }
    id
}

fn sentence(rng: &mut Rng, words: usize) -> String {
    (0..words)
        .map(|_| {
            if rng.next().is_multiple_of(3) {
                rng.word()
            } else {
                rng.pick(WORDS).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn claim(n: u64, quote: &str, rng: &mut Rng) -> String {
    serde_json::json!({
        "id": ulid("clm_", n),
        "type": "fact",
        "text": sentence(rng, 30),
        "topics": [rng.pick(TOPICS)],
        "sources": [{"src": format!("src_bench_{}", n / PER_SOURCE), "quote": quote}],
        "status": "canonical",
        "visibility": "team",
        "owner": "ivan",
    })
    .to_string()
}

fn copy_twin(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        if e.file_type()?.is_dir() {
            copy_twin(&e.path(), &to.join(e.file_name()))?;
        } else {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Builds a large twin (the fixture plus [`CLAIMS`] synthetic claims) and pads the package to
/// the target size with a `VECS` section: in a real package vectors are what makes it big
/// (`aipk build` keeps only the source excerpts claims cite, so text stays small).
fn package(o: &Opts, work: &Path) -> Result<(PathBuf, u64), String> {
    use aipk_core::package::{self, PackageWriter, FLAG_GZIP, VECS};
    let src = work.join("twin");
    let built = work.join("twin.aipk");
    let pkg = work.join("big.aipk");
    let _ = std::fs::remove_dir_all(&src);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/twins/ivan");
    copy_twin(&root, &src).map_err(|e| format!("copy twin: {e}"))?;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut claims = String::new();
    let mut quotes: Vec<Vec<String>> = vec![Vec::new(); CLAIMS.div_ceil(PER_SOURCE) as usize];
    for n in 0..CLAIMS {
        let q = sentence(&mut rng, 12);
        claims.push_str(&claim(n, &q, &mut rng));
        claims.push('\n');
        quotes[(n / PER_SOURCE) as usize].push(q);
    }
    let mut sources =
        std::fs::read_to_string(src.join("sources.jsonl")).map_err(|e| e.to_string())?;
    for (i, q) in quotes.iter().enumerate() {
        let line = serde_json::json!({
            "id": format!("src_bench_{i}"), "kind": "slack",
            "title": "синтетика для бенча", "quotes": q,
        });
        sources.push_str(&line.to_string());
        sources.push('\n');
    }
    std::fs::write(src.join("sources.jsonl"), sources).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(src.join("claims.jsonl"))
        .map_err(|e| e.to_string())?;
    f.write_all(claims.as_bytes()).map_err(|e| e.to_string())?;
    let out = Command::new(&o.bin)
        .args(["build", "--no-consent", "--no-lock", "--unsigned", "-o"])
        .arg(&built)
        .arg(&src)
        .output()
        .map_err(|e| format!("{}: {e}", o.bin.display()))?;
    if !out.status.success() {
        return Err(format!(
            "aipk build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let p = package::read_file(&built).map_err(|e| format!("{e:#}"))?;
    let mut w = PackageWriter::new(&p.name, p.created_at);
    for s in p.sections.iter().filter(|s| s.tag != package::SIGN) {
        let content = p
            .content(&s.tag)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        w.add_with(&s.tag, &content, s.flags & FLAG_GZIP != 0)
            .map_err(|e| e.to_string())?;
    }
    let have = std::fs::metadata(&built).map_err(|e| e.to_string())?.len();
    let target = o.mb * 1024 * 1024;
    let pad = target.saturating_sub(have) as usize;
    let vectors: Vec<u8> = (0..pad).map(|_| rng.next() as u8).collect();
    w.add_with(VECS, &vectors, false)
        .map_err(|e| e.to_string())?;
    // signed like a real package: the hook verifies what it reads (E1-06), and that is timed too
    let key = aipk_core::trust::SigningKey::from_bytes(&[11u8; 32]);
    let bytes = aipk_core::trust::sign(&w.to_bytes().map_err(|e| e.to_string())?, &key)
        .map_err(|e| e.to_string())?;
    std::fs::write(&pkg, bytes).map_err(|e| e.to_string())?;
    let mut tf = aipk_core::trust::TrustFile::default();
    tf.add("bench", key.verifying_key().as_bytes());
    std::fs::write(
        pkg.parent().unwrap().join(aipk_core::trust::TRUST_FILE),
        tf.to_toml(),
    )
    .map_err(|e| e.to_string())?;
    let size = std::fs::metadata(&pkg).map_err(|e| e.to_string())?.len();
    println!(
        "package: {:.1} MB ({:.1} MB of twin: fixture + {CLAIMS} synthetic claims, the rest vectors)",
        size as f64 / 1048576.0,
        have as f64 / 1048576.0
    );
    Ok((pkg, size))
}

fn time_call(o: &Opts, pkg: &Path, stdin: &str) -> Result<(f64, String), String> {
    let t = Instant::now();
    let mut child = Command::new(&o.bin)
        .args(["hook", "claude-code", "--pkg"])
        .arg(pkg)
        .env("AIPK_HOSTNAME", "bench")
        // the audit log of denied calls goes next to the package, not into the user's home
        .env(
            "AIPK_HOME",
            pkg.parent().unwrap_or(Path::new(".")).join("aipk-home"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    if !out.status.success() {
        return Err(format!(
            "hook exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok((ms, String::from_utf8_lossy(&out.stdout).into_owned()))
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    let i = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
    sorted[i]
}

pub fn run(o: &Opts) -> Result<bool, String> {
    let work = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/bench-hook");
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let (pkg, _) = package(o, &work)?;
    let cwd = work.display().to_string();
    let pre = |cmd: &str| {
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": cmd}, "cwd": cwd})
        .to_string()
    };
    let cases: Vec<(&str, String, &str, f64)> = vec![
        ("PreToolUse, allowed", pre("ls -la"), "", o.guard_ms),
        (
            "PreToolUse, denied",
            pre("redis-cli -h redis-cache-3 FLUSHALL"),
            "\"deny\"",
            o.guard_ms,
        ),
        (
            "SessionStart",
            serde_json::json!({"hook_event_name": "SessionStart", "source": "startup", "cwd": cwd})
                .to_string(),
            "Главные запреты",
            o.context_ms,
        ),
        (
            "UserPromptSubmit",
            serde_json::json!({"hook_event_name": "UserPromptSubmit",
                "prompt": "Почисти redis-cache-3 через FLUSHALL", "cwd": cwd})
            .to_string(),
            "FLUSHALL",
            o.context_ms,
        ),
    ];
    let mut ok = true;
    println!(
        "{:<22} {:>8} {:>8} {:>8} {:>8}",
        "call", "p50 ms", "p95 ms", "max ms", "budget"
    );
    for (name, stdin, expect, budget) in cases {
        // one warm-up: the first spawn pays for the page cache, not for our code
        let (_, out) = time_call(o, &pkg, &stdin)?;
        if !out.contains(expect) {
            return Err(format!("{name}: unexpected answer `{out}`"));
        }
        let mut ms = Vec::with_capacity(o.runs);
        for _ in 0..o.runs {
            ms.push(time_call(o, &pkg, &stdin)?.0);
        }
        ms.sort_by(f64::total_cmp);
        let p95 = pct(&ms, 0.95);
        let pass = p95 <= budget;
        ok &= pass;
        println!(
            "{:<22} {:>8.1} {:>8.1} {:>8.1} {:>8} {}",
            name,
            pct(&ms, 0.5),
            p95,
            ms[ms.len() - 1],
            budget,
            if pass { "ok" } else { "OVER BUDGET" }
        );
    }
    Ok(ok)
}

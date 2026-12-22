//! `aipk info`, `aipk claims …` (E1-09), `aipk lint` (E1-07), `aipk templates` (E9-07).

use aipk_core::model::{AuditEntry, Claim, ClaimType, Severity, SourceRef, Status, Visibility};
use aipk_core::ports::IdentityProvider;
use aipk_core::twin::{self, TwinSource};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

fn lower(v: impl serde::Serialize) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn parse<T: serde::de::DeserializeOwned>(s: &str, what: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(|_| anyhow::anyhow!("unknown {what} `{s}`"))
}

fn who() -> String {
    aipk_core::ports::LocalIdentity::default()
        .user()
        .unwrap_or_else(|| "unknown".into())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn load(dir: &Path) -> Result<TwinSource> {
    TwinSource::load(dir).map_err(|e| anyhow::anyhow!("{e}"))
}

// ── info ─────────────────────────────────────────────────────────────────────

#[derive(clap::Args)]
pub struct InfoArgs {
    /// A package (.aipk) or a twin source directory
    #[arg(default_value = ".")]
    path: PathBuf,
}

fn counts<'a>(claims: impl Iterator<Item = &'a Claim>) -> (String, String, String) {
    let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_status: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_layer: BTreeMap<String, usize> = BTreeMap::new();
    for c in claims {
        *by_type.entry(lower(c.kind)).or_default() += 1;
        *by_status.entry(lower(c.status)).or_default() += 1;
        *by_layer
            .entry(c.layer.map(lower).unwrap_or_else(|| "own".into()))
            .or_default() += 1;
    }
    let j = |m: BTreeMap<String, usize>| {
        m.into_iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    (j(by_type), j(by_status), j(by_layer))
}

pub fn info(a: InfoArgs) -> Result<()> {
    if a.path.is_file() {
        let pkg = aipk_core::package::read_file(&a.path)?;
        let signer = aipk_core::trust::verify(&pkg);
        let twin = aipk_core::runtime::Twin::from_package(&pkg)?;
        let m = &twin.meta;
        println!(
            "{} — {} {}",
            a.path.display(),
            m.twin.display_name,
            m.twin.version
        );
        println!("  id         {} ({})", m.twin.id, lower(m.twin.kind));
        println!(
            "  built      {} by aipk {}, visibility ≤ {}{}",
            chrono::DateTime::from_timestamp(m.build.created_at as i64, 0)
                .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_default(),
            m.build.aipk,
            lower(m.build.visibility),
            if m.build.demo {
                ", DEMO (no consent)"
            } else {
                ""
            }
        );
        match signer {
            Ok(Some(s)) => {
                let trusted = aipk_core::trust::Trust::for_package(&a.path)
                    .keys
                    .iter()
                    .find(|(k, _)| *k == s.public_key)
                    .map(|(_, why)| format!("trusted: {why}"))
                    .unwrap_or_else(|| "NOT trusted here (aipk keys trust <pkg>)".into());
                println!("  signed     {} — {trusted}", s.fingerprint);
            }
            Ok(None) => println!("  signed     NO — loads only with --allow-unsigned"),
            Err(e) => println!("  signed     BROKEN — {e:#}"),
        }
        let layers: Vec<String> = m
            .layers
            .iter()
            .map(|l| format!("{} {}", l.id, l.version))
            .collect();
        println!("  layers     {}", layers.join(" → "));
        let (t, s, l) = counts(twin.claims.iter());
        println!("  claims     {}  ({t}; {s}; {l})", twin.claims.len());
        println!("  guards     {}", twin.guards.len());
        println!("  sources    {}", twin.sources.len());
        let sections: Vec<String> = pkg
            .sections
            .iter()
            .map(|s| format!("{} {}K", s.tag, s.data.len().div_ceil(1024)))
            .collect();
        println!("  sections   {}", sections.join(", "));
        return Ok(());
    }
    let src = load(&a.path)?;
    let m = &src.manifest.twin;
    println!("{} — {} {}", a.path.display(), m.display_name, m.version);
    println!("  id         {} ({})", m.id, lower(m.kind));
    if !m.extends.is_empty() {
        println!("  extends    {}", m.extends.join(", "));
    }
    let (t, s, _) = counts(src.claims.iter());
    println!("  own claims {}  ({t}; {s})", src.claims.len());
    println!("  own guards {}", src.guards.0.len());
    println!("  sources    {}", src.sources.len());
    match aipk_core::layers::resolve(&a.path).and_then(|l| aipk_core::layers::flatten(&l)) {
        Ok(flat) => {
            let (t, _, l) = counts(flat.claims.iter());
            println!(
                "  with parents {} claims ({t}; {l}), {} guards",
                flat.claims.len(),
                flat.guards.len()
            );
            if !flat.conflicts.is_empty() {
                println!(
                    "  conflicts  {} (shown by aipk build)",
                    flat.conflicts.len()
                );
            }
        }
        Err(e) => println!("  layers     ERROR: {e:#}"),
    }
    if m.kind == aipk_core::model::TwinKind::Person {
        let consent = aipk_core::consent::status(&a.path);
        println!("  consent    {consent}");
    }
    let issues = lint_issues(&a.path, &src)?;
    if !issues.is_empty() {
        println!(
            "  lint       {} issue(s): aipk lint {}",
            issues.len(),
            a.path.display()
        );
    }
    Ok(())
}

// ── lint ─────────────────────────────────────────────────────────────────────

#[derive(clap::Args)]
pub struct LintArgs {
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Fail (exit 1) on warnings too, not only on errors
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn lint_issues(dir: &Path, src: &TwinSource) -> Result<Vec<aipk_core::lint::Issue>> {
    let inherited = aipk_core::lint::Inherited::of(dir);
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    Ok(aipk_core::lint::lint(src, &inherited, &today))
}

pub fn lint(a: LintArgs) -> Result<()> {
    let src = load(&a.dir)?;
    let issues = lint_issues(&a.dir, &src)?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&issues)?);
    } else {
        for i in &issues {
            println!(
                "{}: {} [{}] {}: {}",
                i.file, i.level, i.code, i.item, i.message
            );
        }
        let errors = issues.iter().filter(|i| i.level == "error").count();
        println!("{} error(s), {} warning(s)", errors, issues.len() - errors);
    }
    let fail = issues
        .iter()
        .any(|i| i.level == "error" || (a.strict && i.level == "warning"));
    if fail {
        std::process::exit(1);
    }
    Ok(())
}

// ── claims ───────────────────────────────────────────────────────────────────

#[derive(clap::Args)]
pub struct ClaimsArgs {
    #[command(subcommand)]
    cmd: ClaimsCmd,
    /// Twin source directory (or a package, for list/show)
    #[arg(long, global = true, default_value = ".")]
    dir: PathBuf,
}

#[derive(clap::Subcommand)]
enum ClaimsCmd {
    /// List claims (with parent layers' claims when --layer is given)
    List {
        #[arg(long = "type")]
        kind: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        /// base | company | person (includes the parents' claims)
        #[arg(long)]
        layer: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show one claim in full
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Add a claim (asks for the fields when --text is not given)
    Add(AddArgs),
    /// Change fields of a claim; without flags opens it in $EDITOR
    Edit(EditArgs),
    /// Move a claim up: extracted → reviewed → canonical, draft → canonical
    Promote {
        id: String,
        /// Target status instead of the next one
        #[arg(long)]
        to: Option<String>,
    },
    /// Reject a claim (it stays in the file as deprecated, with the reason)
    Reject {
        id: String,
        #[arg(long)]
        reason: String,
    },
    /// Retire a claim that is no longer true
    Deprecate {
        id: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
}

#[derive(clap::Args)]
struct AddArgs {
    /// fact | rule | pitfall | prohibition | person_ref | boundary
    #[arg(long = "type")]
    kind: Option<String>,
    #[arg(long)]
    text: Option<String>,
    #[arg(long)]
    why: Option<String>,
    #[arg(long)]
    do_instead: Option<String>,
    /// For a rule: "if …"
    #[arg(long)]
    condition: Option<String>,
    /// Comma-separated topics
    #[arg(long)]
    topics: Option<String>,
    /// low | medium | high | critical
    #[arg(long)]
    severity: Option<String>,
    /// public | team | restricted | secret
    #[arg(long)]
    visibility: Option<String>,
    /// Status of the new claim (interview answers are `reviewed`: the senior said them)
    #[arg(long, default_value = "reviewed")]
    status: String,
    /// Source id in sources.jsonl, or `interview:<YYYY-MM-DD>` (the source is created)
    #[arg(long, requires = "quote")]
    source: Option<String>,
    /// Verbatim quote from the source
    #[arg(long, requires = "source")]
    quote: Option<String>,
    /// Print the new claim as JSON
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct EditArgs {
    id: String,
    #[arg(long)]
    text: Option<String>,
    #[arg(long)]
    why: Option<String>,
    #[arg(long)]
    do_instead: Option<String>,
    #[arg(long)]
    topics: Option<String>,
    #[arg(long)]
    severity: Option<String>,
    #[arg(long)]
    visibility: Option<String>,
    /// YYYY-MM-DD
    #[arg(long)]
    review_by: Option<String>,
}

fn topics(s: &str) -> Vec<String> {
    s.split(',')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn prompt(label: &str, required: bool) -> Result<Option<String>> {
    loop {
        eprint!("{label}: ");
        std::io::stderr().flush().ok();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let v = line.trim().to_string();
        if !v.is_empty() {
            return Ok(Some(v));
        }
        if !required {
            return Ok(None);
        }
    }
}

fn print_claim(c: &Claim, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(c)?);
        return Ok(());
    }
    println!(
        "{}  {} · {} · {}",
        c.id,
        lower(c.kind),
        lower(c.status),
        lower(c.visibility)
    );
    if let Some(l) = c.layer {
        println!("layer: {}", lower(l));
    }
    println!("\n{}\n", c.text);
    for (k, v) in [
        ("if", &c.condition),
        ("why", &c.why),
        ("do instead", &c.do_instead),
    ] {
        if let Some(v) = v {
            println!("{k}: {v}");
        }
    }
    if let Some(s) = c.severity {
        println!("severity: {}", lower(s));
    }
    if !c.topics.is_empty() {
        println!("topics: {}", c.topics.join(", "));
    }
    for s in &c.sources {
        println!("source {}: «{}»", s.src, s.quote);
    }
    for a in &c.audit {
        println!(
            "  {} {} by {}{}",
            a.ts,
            a.action,
            a.by,
            if a.reason.is_empty() {
                String::new()
            } else {
                format!(" — {}", a.reason)
            }
        );
    }
    Ok(())
}

fn all_claims(dir: &Path, with_parents: bool) -> Result<Vec<Claim>> {
    if dir.is_file() {
        let pkg = aipk_core::package::read_file(dir)?;
        return Ok(aipk_core::runtime::Twin::from_package(&pkg)?.claims);
    }
    if with_parents {
        let flat = aipk_core::layers::flatten(&aipk_core::layers::resolve(dir)?)?;
        return Ok(flat.claims);
    }
    Ok(load(dir)?.claims)
}

fn change_status(dir: &Path, id: &str, to: Status, action: &str, reason: &str) -> Result<Claim> {
    let by = who();
    twin::update_claim(dir, id, |c| {
        if c.status == to {
            bail!("{id} is already {}", lower(to));
        }
        c.audit.push(AuditEntry {
            ts: now(),
            action: format!("{action}: {} → {}", lower(c.status), lower(to)),
            by,
            reason: reason.to_string(),
        });
        c.status = to;
        Ok(())
    })
}

pub fn claims(a: ClaimsArgs) -> Result<()> {
    let dir = a.dir;
    match a.cmd {
        ClaimsCmd::List {
            kind,
            status,
            topic,
            layer,
            json,
        } => {
            let kind: Option<ClaimType> = kind.map(|k| parse(&k, "type")).transpose()?;
            let status: Option<Status> = status.map(|s| parse(&s, "status")).transpose()?;
            let list = all_claims(&dir, layer.is_some())?;
            let mut n = 0;
            for c in &list {
                if kind.is_some_and(|k| k != c.kind)
                    || status.is_some_and(|s| s != c.status)
                    || topic.as_ref().is_some_and(|t| !c.topics.contains(t))
                    || layer
                        .as_ref()
                        .is_some_and(|l| c.layer.map(lower).as_deref() != Some(l.as_str()))
                {
                    continue;
                }
                n += 1;
                if json {
                    println!("{}", serde_json::to_string(c)?);
                } else {
                    let text: String = c.text.chars().take(90).collect();
                    println!(
                        "{}  {:<11} {:<10} {}",
                        c.id,
                        lower(c.kind),
                        lower(c.status),
                        text
                    );
                }
            }
            if !json {
                eprintln!("{n} claim(s)");
            }
        }
        ClaimsCmd::Show { id, json } => {
            let list = all_claims(&dir, true)?;
            let c = list
                .iter()
                .find(|c| c.id == id)
                .with_context(|| format!("no claim `{id}`"))?;
            print_claim(c, json)?;
        }
        ClaimsCmd::Add(x) => {
            let interactive = x.text.is_none() && std::io::stdin().is_terminal();
            if x.text.is_none() && !interactive {
                bail!("--text is required when stdin is not a terminal");
            }
            let kind: ClaimType = match x.kind {
                Some(k) => parse(&k, "type")?,
                None if interactive => parse(
                    &prompt(
                        "type (fact, rule, pitfall, prohibition, person_ref, boundary)",
                        true,
                    )?
                    .unwrap_or_default(),
                    "type",
                )?,
                None => bail!("--type is required"),
            };
            let text = match x.text {
                Some(t) => t,
                None => prompt("text", true)?.context("no text")?,
            };
            let needs_why = matches!(
                kind,
                ClaimType::Rule | ClaimType::Pitfall | ClaimType::Prohibition
            );
            let why = match x.why {
                Some(w) => Some(w),
                None if interactive && needs_why => prompt("why (what breaks)", true)?,
                None => None,
            };
            let condition = match x.condition {
                Some(c) => Some(c),
                None if interactive && kind == ClaimType::Rule => prompt("if (condition)", true)?,
                None => None,
            };
            let do_instead = match x.do_instead {
                Some(d) => Some(d),
                None if interactive && kind == ClaimType::Prohibition => {
                    prompt("do instead (optional)", false)?
                }
                None => None,
            };
            let topics_v = match x.topics {
                Some(t) => topics(&t),
                None if interactive => {
                    topics(&prompt("topics, comma-separated", false)?.unwrap_or_default())
                }
                None => vec![],
            };
            let severity: Option<Severity> = match x.severity {
                Some(s) => Some(parse(&s, "severity")?),
                None if kind == ClaimType::Prohibition => Some(match interactive {
                    true => parse(
                        &prompt("severity (low, medium, high, critical)", true)?
                            .unwrap_or_default(),
                        "severity",
                    )?,
                    false => bail!("a prohibition needs --severity"),
                }),
                None => None,
            };
            let mut c = Claim {
                id: Claim::new_id(),
                kind,
                text,
                why,
                do_instead,
                condition,
                topics: topics_v,
                severity,
                sources: match (x.source, x.quote) {
                    (Some(src), Some(quote)) => vec![SourceRef {
                        src,
                        quote,
                        loc: None,
                    }],
                    _ => vec![],
                },
                status: parse(&x.status, "status")?,
                visibility: x
                    .visibility
                    .map(|v| parse::<Visibility>(&v, "visibility"))
                    .transpose()?
                    .unwrap_or_default(),
                layer: None,
                owner: None,
                anchors: vec![],
                review_by: None,
                confidence: None,
                audit: vec![],
            };
            c.audit.push(AuditEntry {
                ts: now(),
                action: format!("add: {}", lower(c.status)),
                by: who(),
                reason: String::new(),
            });
            // `--source interview:<date>`: the interview source is created and the answer recorded
            let interview_date = c
                .sources
                .first()
                .and_then(|s| s.src.strip_prefix("interview:").map(str::to_string));
            match interview_date {
                Some(date) => {
                    let answer = c.sources[0].quote.clone();
                    c.sources[0].src = aipk_review::interview::source_id(&date);
                    aipk_review::interview::record(&dir, &c, &answer, &date)?;
                }
                None => twin::append_claim(&dir, &c)?,
            }
            if x.json {
                println!("{}", serde_json::to_string(&c)?);
            } else {
                println!("Added {} ({}, {})", c.id, lower(c.kind), lower(c.status));
            }
        }
        ClaimsCmd::Edit(x) => {
            let flags = x.text.is_some()
                || x.why.is_some()
                || x.do_instead.is_some()
                || x.topics.is_some()
                || x.severity.is_some()
                || x.visibility.is_some()
                || x.review_by.is_some();
            let by = who();
            let c = if flags {
                twin::update_claim(&dir, &x.id, |c| {
                    if let Some(v) = x.text {
                        c.text = v;
                    }
                    if let Some(v) = x.why {
                        c.why = Some(v);
                    }
                    if let Some(v) = x.do_instead {
                        c.do_instead = Some(v);
                    }
                    if let Some(v) = x.topics {
                        c.topics = topics(&v);
                    }
                    if let Some(v) = x.severity {
                        c.severity = Some(parse(&v, "severity")?);
                    }
                    if let Some(v) = x.visibility {
                        c.visibility = parse(&v, "visibility")?;
                    }
                    if let Some(v) = x.review_by {
                        c.review_by = Some(v);
                    }
                    c.audit.push(AuditEntry {
                        ts: now(),
                        action: "edit".into(),
                        by,
                        reason: String::new(),
                    });
                    Ok(())
                })?
            } else {
                edit_in_editor(&dir, &x.id, by)?
            };
            println!("Saved {}", c.id);
        }
        ClaimsCmd::Promote { id, to } => {
            let current = load(&dir)?
                .claims
                .into_iter()
                .find(|c| c.id == id)
                .with_context(|| format!("no claim `{id}` in this source"))?;
            let target = match to {
                Some(t) => parse(&t, "status")?,
                None => match current.status {
                    Status::Extracted => Status::Reviewed,
                    Status::Reviewed | Status::Draft => Status::Canonical,
                    Status::Canonical => bail!("{id} is already canonical"),
                    Status::Deprecated => bail!("{id} is deprecated; add a new claim instead"),
                },
            };
            let c = change_status(&dir, &id, target, "promote", "")?;
            println!("{} → {}", c.id, lower(c.status));
        }
        ClaimsCmd::Reject { id, reason } => {
            let c = change_status(&dir, &id, Status::Deprecated, "reject", &reason)?;
            println!("{} rejected (kept as deprecated, with the reason)", c.id);
        }
        ClaimsCmd::Deprecate { id, reason } => {
            let c = change_status(&dir, &id, Status::Deprecated, "deprecate", &reason)?;
            println!("{} deprecated", c.id);
        }
    }
    Ok(())
}

fn edit_in_editor(dir: &Path, id: &str, by: String) -> Result<Claim> {
    let current = load(dir)?
        .claims
        .into_iter()
        .find(|c| c.id == id)
        .with_context(|| format!("no claim `{id}` in this source"))?;
    let tmp = std::env::temp_dir().join(format!("aipk-claim-{id}.json"));
    std::fs::write(&tmp, serde_json::to_string_pretty(&current)? + "\n")?;
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&tmp)
        .status()
        .with_context(|| format!("start {editor}"))?;
    if !status.success() {
        bail!("{editor} exited with an error; nothing saved");
    }
    let edited: Claim = serde_json::from_str(&std::fs::read_to_string(&tmp)?)
        .context("the edited claim is not valid JSON")?;
    std::fs::remove_file(&tmp).ok();
    if edited.id != id {
        bail!("the id cannot be changed");
    }
    if edited == current {
        bail!("nothing changed");
    }
    twin::update_claim(dir, id, |c| {
        *c = edited;
        c.audit.push(AuditEntry {
            ts: now(),
            action: "edit".into(),
            by,
            reason: String::new(),
        });
        Ok(())
    })
}

// ── templates ────────────────────────────────────────────────────────────────

#[derive(clap::Args)]
pub struct TemplatesArgs {
    #[command(subcommand)]
    cmd: TemplatesCmd,
}

#[derive(clap::Subcommand)]
enum TemplatesCmd {
    /// Built-in base employees
    List,
    /// What a template knows and guards
    Show { id: String },
}

pub fn templates(a: TemplatesArgs) -> Result<()> {
    match a.cmd {
        TemplatesCmd::List => {
            for t in aipk_core::templates::builtin() {
                let src = aipk_core::templates::load(&t.id).map_err(|e| anyhow::anyhow!("{e}"))?;
                println!(
                    "{:<20} {:<7} {:>3} claims {:>3} guards  {}",
                    t.id,
                    t.version,
                    src.claims.len(),
                    src.guards.0.len(),
                    t.display_name
                );
            }
            println!("\nUse one: aipk new my-twin --template <id>, or extends = [\"template:<id>@^1\"] in aipk.toml");
        }
        TemplatesCmd::Show { id } => {
            let t = aipk_core::templates::find(&id)
                .with_context(|| format!("no built-in template `{id}` (aipk templates list)"))?;
            let src = aipk_core::templates::load(&id).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{} {} — {}", t.id, t.version, t.display_name);
            if !t.extends.is_empty() {
                println!("extends: {}", t.extends.join(", "));
            }
            let (ty, _, _) = counts(src.claims.iter());
            println!("claims: {} ({ty})", src.claims.len());
            let mut topics: BTreeMap<&str, usize> = BTreeMap::new();
            for c in &src.claims {
                for tp in &c.topics {
                    *topics.entry(tp).or_default() += 1;
                }
            }
            println!(
                "topics: {}",
                topics
                    .iter()
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            println!("guards:");
            for g in &src.guards.0 {
                println!(
                    "  {:<28} {:<5} {}",
                    g.id,
                    lower(g.decision),
                    g.message.chars().take(70).collect::<String>()
                );
            }
        }
    }
    Ok(())
}

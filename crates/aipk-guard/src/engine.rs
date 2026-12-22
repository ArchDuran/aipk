//! Decision engine (docs/v2/ARCHITECTURE.md §5.4, §5.5, §6.1, E4-04).
//!
//! One event (a shell command, a file write or read, an MCP call) → one decision with a message,
//! the claims behind it and a trace of every rule that took part:
//!
//! 1. shell: normalise and classify every simple command (E4-01, E4-02);
//! 2. detect the environment of each command (E4-03) and the user's groups;
//! 3. action levels → decision (§5.5, with D-018 for commands outside any known environment);
//! 4. guards (regex / unless / paths / env / time) on top;
//! 5. the strictest wins: `deny > ask > warn > allow`.
//!
//! Guards disabled by the company layer are not in the package; they are listed in the trace.

use crate::classify::{classify_mcp_tool, Class, Rules};
use crate::env::{Detector, EnvMatcher, Facts};
use crate::shell::SimpleCommand;
use aipk_core::layers::DisabledGuard;
use aipk_core::model::{parse_days, parse_hours, Decision, Guard, Lang, Policy};
use chrono::{DateTime, Datelike, Timelike, Utc};
use globset::{Glob, GlobMatcher};
use regex::Regex;
use serde::Serialize;
use std::path::PathBuf;

/// Level at which destructive commands become `ask` instead of `deny`: the "explicit rule that
/// raises the level" of §5.5 (D-018). Layers merge levels by minimum, so 4 is the most permissive.
pub const LEVEL_DESTRUCTIVE: u8 = 4;

/// What the agent is about to do.
#[derive(Debug, Clone)]
pub enum Action {
    Shell { command: String },
    FileWrite { paths: Vec<String> },
    FileRead { paths: Vec<String> },
    Mcp { server: String, tool: String },
}

/// One event from a harness, already decoded (E4-06 builds it from the harness's JSON).
#[derive(Debug, Clone)]
pub struct ToolEvent {
    pub action: Action,
    pub cwd: PathBuf,
    /// The user's e-mail (identity source `git_email` in local mode).
    pub user: Option<String>,
}

/// Inputs that come from the world: machine facts and the clock. Tests pass their own.
#[derive(Debug, Clone)]
pub struct World {
    pub machine: Facts,
    pub detector: Detector,
    pub now: DateTime<Utc>,
    /// Environments to assume instead of detecting them (`aipk guard test --env prod`).
    pub force_envs: Vec<String>,
}

/// One line of the trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceLine {
    /// `class`, `env`, `level`, `guard:<id>`, `disabled:<id>`, `parse`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    pub detail: String,
}

/// The engine's answer.
#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub decision: Decision,
    /// Message for the user and the model; guards' messages (the senior's words) come first.
    pub message: String,
    pub claims: Vec<String>,
    /// Ids of guards that matched.
    pub guards: Vec<String>,
    /// Strictest command class (shell only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<Class>,
    /// Environments the action touches.
    pub envs: Vec<String>,
    pub trace: Vec<TraceLine>,
}

struct CompiledGuard {
    guard: Guard,
    command: Option<Regex>,
    unless: Option<Regex>,
    paths: Vec<GlobMatcher>,
    days: u8,
    hours: Option<(u16, u16)>,
    tz: Option<chrono_tz::Tz>,
}

pub struct Engine {
    rules: Rules,
    guards: Vec<CompiledGuard>,
    disabled: Vec<DisabledGuard>,
    policy: Policy,
    envs: EnvMatcher,
    groups: Vec<(String, Vec<GlobMatcher>)>,
    /// The twin's id: its own MCP server is never judged by levels.
    twin_id: Option<String>,
    lang: Lang,
}

fn glob(p: &str, what: &str) -> anyhow::Result<GlobMatcher> {
    Ok(Glob::new(p)
        .map_err(|e| anyhow::anyhow!("{what}: bad glob `{p}`: {e}"))?
        .compile_matcher())
}

impl Engine {
    /// The policy the engine decides by.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Whether any group is defined (only then is the user worth looking up).
    pub fn has_groups(&self) -> bool {
        !self.groups.is_empty()
    }

    pub fn new(
        rules: Rules,
        guards: Vec<Guard>,
        policy: Policy,
        disabled: Vec<DisabledGuard>,
    ) -> anyhow::Result<Engine> {
        // the most specific layer speaks first: the person's words, then the company's, then a
        // template's (stable: the order inside a layer is kept); no layer means the twin's own
        let mut guards = guards;
        guards
            .sort_by_key(|g| std::cmp::Reverse(g.layer.unwrap_or(aipk_core::model::Layer::Person)));
        let mut compiled = Vec::new();
        for g in guards {
            let re = |s: &Option<String>, what: &str| -> anyhow::Result<Option<Regex>> {
                s.as_deref()
                    .map(|p| {
                        Regex::new(p)
                            .map_err(|e| anyhow::anyhow!("guard {}: bad {what} regex: {e}", g.id))
                    })
                    .transpose()
            };
            let command = re(&g.when.command, "command")?;
            let unless = re(&g.when.unless, "unless")?;
            let paths = g
                .when
                .paths
                .iter()
                .map(|p| glob(p, &format!("guard {}", g.id)))
                .collect::<anyhow::Result<_>>()?;
            let (mut days, mut hours, mut tz) = (0x7f, None, None);
            if let Some(t) = &g.when.time {
                if let Some(d) = &t.days {
                    days = parse_days(d).map_err(|e| anyhow::anyhow!("guard {}: {e}", g.id))?;
                }
                if let Some(h) = &t.hours {
                    hours =
                        Some(parse_hours(h).map_err(|e| anyhow::anyhow!("guard {}: {e}", g.id))?);
                }
                if let Some(z) = &t.tz {
                    tz =
                        Some(z.parse::<chrono_tz::Tz>().map_err(|_| {
                            anyhow::anyhow!("guard {}: unknown time zone `{z}`", g.id)
                        })?);
                }
            }
            compiled.push(CompiledGuard {
                guard: g,
                command,
                unless,
                paths,
                days,
                hours,
                tz,
            });
        }
        let envs = EnvMatcher::new(&policy.envs)?;
        let groups = policy
            .groups
            .iter()
            .map(|(name, globs)| {
                Ok((
                    name.clone(),
                    globs
                        .iter()
                        .map(|p| glob(p, &format!("groups.{name}")))
                        .collect::<anyhow::Result<Vec<_>>>()?,
                ))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Engine {
            rules,
            guards: compiled,
            disabled,
            policy,
            envs,
            groups,
            twin_id: None,
            lang: Lang::default(),
        })
    }

    /// Engine for a package: GRDS, PLCY and META only (§7.2: partial read).
    pub fn from_package(pkg: &aipk_core::package::Package, rules: Rules) -> anyhow::Result<Engine> {
        use aipk_core::package::{GRDS, META, PLCY};
        let text = |tag: &str| -> anyhow::Result<String> {
            pkg.text(tag)?
                .ok_or_else(|| anyhow::anyhow!("package has no {tag} section"))
        };
        let mut guards: Vec<Guard> = serde_json::from_str(&text(GRDS)?)?;
        // expired consent: the person's own rules stop, base and company rules stay (E7-06)
        if aipk_core::consent::person_layer_active(pkg, chrono::Utc::now())?.is_err() {
            guards.retain(|g| g.layer != Some(aipk_core::model::Layer::Person));
        }
        let policy: Policy = serde_json::from_str(&text(PLCY)?)?;
        let meta: aipk_core::build::PackageMeta = toml::from_str(&text(META)?)?;
        let mut engine = Engine::new(rules, guards, policy, meta.disabled_guards)?;
        engine.lang = meta.twin.lang();
        engine.twin_id = Some(meta.twin.id);
        Ok(engine)
    }

    fn envs_of(&self, facts: &Facts, world: &World) -> Vec<(String, String)> {
        if world.force_envs.is_empty() {
            self.envs.matches(facts)
        } else {
            world
                .force_envs
                .iter()
                .map(|e| (e.clone(), "forced".to_string()))
                .collect()
        }
    }

    /// The twin's own MCP server. Hermes glues the names and turns `-` into `_`
    /// (`mcp_sre_senior_ask`): its codec keeps the server inside `tool`.
    fn is_own_server(&self, server: &str, tool: &str) -> bool {
        let Some(id) = self.twin_id.as_deref() else {
            return false;
        };
        server == id
            || (tool.starts_with(&format!("{server}_"))
                && tool.starts_with(&format!("{}_", id.replace('-', "_"))))
    }

    fn user_groups(&self, user: Option<&str>) -> Vec<String> {
        let Some(u) = user else { return vec![] };
        self.groups
            .iter()
            .filter(|(_, ms)| ms.iter().any(|m| m.is_match(u)))
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// Action level for an environment: the minimum over every rule that matches env and groups
    /// (layers append rules and may only tighten, §6.1); the default when none matches.
    fn level(&self, env: &str, groups: &[String]) -> (u8, String) {
        let mut best: Option<(u8, String)> = None;
        for (i, r) in self.policy.actions.rules.iter().enumerate() {
            let env_ok = r.env.as_deref().is_none_or(|e| e == env);
            let group_ok = r.groups.is_empty() || r.groups.iter().any(|g| groups.contains(g));
            if env_ok && group_ok && best.as_ref().is_none_or(|(l, _)| r.max_level < *l) {
                best = Some((r.max_level, format!("actions.rules[{i}]")));
            }
        }
        best.unwrap_or((
            self.policy.actions.default_level,
            "actions.default_level".into(),
        ))
    }

    /// The command rules this engine classifies with.
    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    pub fn decide(&self, ev: &ToolEvent, world: &World) -> Verdict {
        let mut trace = Vec::new();
        let groups = self.user_groups(ev.user.as_deref());
        if !groups.is_empty() {
            trace.push(TraceLine {
                source: "user".into(),
                decision: None,
                detail: format!(
                    "{} in groups {}",
                    ev.user.as_deref().unwrap_or(""),
                    groups.join(", ")
                ),
            });
        }
        let mut items: Vec<Item> = Vec::new();
        let mut all_envs: Vec<String> = Vec::new();
        let mut class = None;

        match &ev.action {
            Action::Shell { command } => {
                let line = self.rules.classify_line(command);
                class = Some(line.class);
                if !line.notes.is_empty() {
                    trace.push(TraceLine {
                        source: "parse".into(),
                        decision: None,
                        detail: line.notes.join("; "),
                    });
                }
                if line.commands.is_empty() && line.notes.is_empty() {
                    trace.push(TraceLine {
                        source: "parse".into(),
                        decision: None,
                        detail: "nothing to run".into(),
                    });
                }
                let mut exec_facts: Option<Facts> = None;
                for (cmd, verdict) in &line.commands {
                    let inside_exec = cmd.container.is_some()
                        && cmd.wrappers.iter().any(|w| w.ends_with(" exec"));
                    let facts = match (&exec_facts, inside_exec) {
                        (Some(f), true) => world.detector.for_command(f, cmd),
                        _ => world.detector.for_command(&world.machine, cmd),
                    };
                    if cmd.container.is_none() && cmd.args().iter().any(|a| a == "exec") {
                        exec_facts = Some(facts.clone());
                    }
                    let envs = self.envs_of(&facts, world);
                    trace.push(TraceLine {
                        source: "class".into(),
                        decision: None,
                        detail: format!("`{}`: {}", cmd.line(), verdict.rule),
                    });
                    for (e, why) in &envs {
                        trace.push(TraceLine {
                            source: "env".into(),
                            decision: None,
                            detail: format!("`{}` → {e} ({why})", cmd.line()),
                        });
                        if !all_envs.contains(e) {
                            all_envs.push(e.clone());
                        }
                    }
                    let env_names: Vec<String> = envs.into_iter().map(|(e, _)| e).collect();
                    self.levels(
                        verdict.class,
                        &cmd.line(),
                        &env_names,
                        &groups,
                        &mut items,
                        &mut trace,
                    );
                    self.shell_guards(cmd, &env_names, world, &mut items, &mut trace);
                }
                if !line.notes.is_empty() {
                    // part of the line could not be parsed: judge it as an unknown command where it runs
                    let mut env_names = all_envs.clone();
                    for (e, _) in self.envs_of(&world.machine, world) {
                        if !env_names.contains(&e) {
                            env_names.push(e);
                        }
                    }
                    self.levels(
                        Class::Unknown,
                        command.trim(),
                        &env_names,
                        &groups,
                        &mut items,
                        &mut trace,
                    );
                }
            }
            Action::FileWrite { paths } | Action::FileRead { paths } => {
                let tool = if matches!(ev.action, Action::FileWrite { .. }) {
                    "file_write"
                } else {
                    "file_read"
                };
                let env_names: Vec<String> = self
                    .envs_of(&world.machine, world)
                    .into_iter()
                    .map(|(e, _)| e)
                    .collect();
                all_envs.extend(env_names.iter().cloned());
                let rel: Vec<String> = paths.iter().map(|p| relative(p, &ev.cwd)).collect();
                for g in &self.guards {
                    if !(g.guard.when.tool == tool || g.guard.when.tool == "any") {
                        continue;
                    }
                    let hit = rel
                        .iter()
                        .find(|r| g.paths.is_empty() || g.paths.iter().any(|m| path_matches(m, r)));
                    if let Some(r) = hit {
                        self.apply_guard(
                            g,
                            &format!("{tool} {r}"),
                            &env_names,
                            world,
                            &mut items,
                            &mut trace,
                        );
                    }
                }
            }
            Action::Mcp { server, tool } => {
                let name = format!("mcp:{server}/{tool}");
                let env_names: Vec<String> = self
                    .envs_of(&world.machine, world)
                    .into_iter()
                    .map(|(e, _)| e)
                    .collect();
                all_envs.extend(env_names.iter().cloned());
                if !self.is_own_server(server, tool) {
                    // D-022: only the tool's name is known, so it either reads or is unknown
                    let c = classify_mcp_tool(tool);
                    trace.push(TraceLine {
                        source: "class".into(),
                        decision: None,
                        detail: format!("`{name}`: {} by its name", c.as_str()),
                    });
                    self.levels(c, &name, &env_names, &groups, &mut items, &mut trace);
                }
                for g in &self.guards {
                    if g.guard.when.tool == name || g.guard.when.tool == "any" {
                        self.apply_guard(g, &name, &env_names, world, &mut items, &mut trace);
                    }
                }
            }
        }
        for d in &self.disabled {
            trace.push(TraceLine {
                source: format!("disabled:{}", d.id),
                decision: None,
                detail: format!("skipped: disabled by {} layer ({})", d.by, d.reason),
            });
        }

        let decision = items
            .iter()
            .map(|i| i.decision)
            .max()
            .unwrap_or(Decision::Allow);
        let top: Vec<&Item> = items
            .iter()
            .filter(|i| i.decision == decision && decision != Decision::Allow)
            .collect();
        // the senior's words first, then the level explanation
        let mut messages: Vec<String> = Vec::new();
        for i in top
            .iter()
            .filter(|i| i.guard.is_some())
            .chain(top.iter().filter(|i| i.guard.is_none()))
        {
            if !i.message.is_empty() && !messages.contains(&i.message) {
                messages.push(i.message.clone());
            }
        }
        // warnings from guards travel with an allow/ask too
        if decision != Decision::Warn {
            for i in items
                .iter()
                .filter(|i| i.decision == Decision::Warn && i.guard.is_some())
            {
                if !messages.contains(&i.message) {
                    messages.push(i.message.clone());
                }
            }
        }
        let mut claims = Vec::new();
        let mut guards = Vec::new();
        for i in &items {
            if let Some(id) = &i.guard {
                if !guards.contains(id) {
                    guards.push(id.clone());
                }
                for c in &i.claims {
                    if !claims.contains(c) {
                        claims.push(c.clone());
                    }
                }
            }
        }
        Verdict {
            decision,
            message: messages.join("\n"),
            claims,
            guards,
            class,
            envs: all_envs,
            trace,
        }
    }

    /// §5.5 levels → decision for one simple command.
    fn levels(
        &self,
        class: Class,
        line: &str,
        envs: &[String],
        groups: &[String],
        items: &mut Vec<Item>,
        trace: &mut Vec<TraceLine>,
    ) {
        if envs.is_empty() {
            // D-018: outside every known environment levels do not apply
            let en = self.lang == Lang::En;
            let (d, msg) = match class {
                Class::Read | Class::Local | Class::Unknown => (Decision::Allow, String::new()),
                Class::Mutate if en => (Decision::Ask, format!("`{line}` changes shared state and the environment is not recognised: please confirm.")),
                Class::Mutate => (Decision::Ask, format!("`{line}` меняет общее состояние, а окружение не распознано — подтвердите.")),
                Class::Destructive if en => (Decision::Deny, format!("`{line}` is destructive (deletes data or stops a system). It is not allowed without an explicit rule.")),
                Class::Destructive => (Decision::Deny, format!("`{line}` — разрушительная команда (удаление данных или остановка системы). Без явного правила она запрещена.")),
            };
            trace.push(TraceLine {
                source: "level".into(),
                decision: Some(d),
                detail: format!("no environment (D-018), {}", class.as_str()),
            });
            items.push(Item {
                decision: d,
                message: msg,
                guard: None,
                claims: vec![],
            });
            return;
        }
        for env in envs {
            let (level, rule) = self.level(env, groups);
            let (d, msg) = level_decision(self.lang, class, level, env, line);
            trace.push(TraceLine {
                source: "level".into(),
                decision: Some(d),
                detail: format!("{env}: level {level} ({rule}), {}", class.as_str()),
            });
            items.push(Item {
                decision: d,
                message: msg,
                guard: None,
                claims: vec![],
            });
        }
    }

    fn shell_guards(
        &self,
        cmd: &SimpleCommand,
        envs: &[String],
        world: &World,
        items: &mut Vec<Item>,
        trace: &mut Vec<TraceLine>,
    ) {
        let line = cmd.line();
        for g in &self.guards {
            if !(g.guard.when.tool == "shell" || g.guard.when.tool == "any") {
                continue;
            }
            let Some(re) = &g.command else {
                if g.guard.when.tool == "any" && g.paths.is_empty() {
                    self.apply_guard(g, &line, envs, world, items, trace);
                }
                continue;
            };
            if !re.is_match(&line) {
                continue;
            }
            self.apply_guard(g, &line, envs, world, items, trace);
        }
    }

    /// Checks `unless`, `env` and `time` of a guard whose tool and pattern already matched.
    fn apply_guard(
        &self,
        g: &CompiledGuard,
        subject: &str,
        envs: &[String],
        world: &World,
        items: &mut Vec<Item>,
        trace: &mut Vec<TraceLine>,
    ) {
        let id = &g.guard.id;
        let src = format!("guard:{id}");
        if let Some(u) = &g.unless {
            if u.is_match(subject) {
                trace.push(TraceLine {
                    source: src,
                    decision: None,
                    detail: format!("matched `{subject}`, but `unless` also matched — skipped"),
                });
                return;
            }
        }
        if !g.guard.when.env.is_empty() && !g.guard.when.env.iter().any(|e| envs.contains(e)) {
            trace.push(TraceLine {
                source: src,
                decision: None,
                detail: format!(
                    "matched `{subject}`, but environment {} is not {}",
                    if envs.is_empty() {
                        "unknown".to_string()
                    } else {
                        envs.join(", ")
                    },
                    g.guard.when.env.join("|")
                ),
            });
            return;
        }
        if let Some(why) = outside_time(g, world.now) {
            trace.push(TraceLine {
                source: src,
                decision: None,
                detail: format!("matched `{subject}`, but {why}"),
            });
            return;
        }
        let layer = g
            .guard
            .layer
            .map(|l| format!(" [{}]", format!("{l:?}").to_lowercase()))
            .unwrap_or_default();
        trace.push(TraceLine {
            source: src,
            decision: Some(g.guard.decision),
            detail: format!("matched `{subject}`{layer}"),
        });
        items.push(Item {
            decision: g.guard.decision,
            message: g.guard.message.clone(),
            guard: Some(id.clone()),
            claims: g.guard.claims.clone(),
        });
    }
}

struct Item {
    decision: Decision,
    message: String,
    guard: Option<String>,
    claims: Vec<String>,
}

/// §5.5: level and class → decision.
fn level_decision(
    lang: Lang,
    class: Class,
    level: u8,
    env: &str,
    line: &str,
) -> (Decision, String) {
    if lang == Lang::En {
        return match class {
            Class::Read | Class::Local if level >= 2 => (Decision::Allow, String::new()),
            Class::Read | Class::Local => (Decision::Ask, format!("In {env} the twin only advises (level {level}): confirm running `{line}`.")),
            Class::Unknown => (Decision::Ask, format!("Could not tell what `{line}` does, and this is {env}: please confirm.")),
            Class::Mutate if level >= 3 => (Decision::Ask, format!("`{line}` changes {env}: it needs confirmation (level {level}).")),
            Class::Mutate => (Decision::Deny, format!("`{line}` changes {env}, where only reading is allowed (level {level}).")),
            Class::Destructive if level >= LEVEL_DESTRUCTIVE => (Decision::Ask, format!("`{line}` is destructive in {env}: level {level} allows it only with confirmation.")),
            Class::Destructive => (Decision::Deny, format!("`{line}` is destructive in {env}. It is not allowed without an explicit rule.")),
        };
    }
    match class {
        Class::Read | Class::Local if level >= 2 => (Decision::Allow, String::new()),
        Class::Read | Class::Local => (Decision::Ask, format!("В окружении {env} двойник только подсказывает (уровень {level}): подтвердите запуск `{line}`.")),
        Class::Unknown => (Decision::Ask, format!("Не удалось понять, что делает `{line}`, а это окружение {env} — подтвердите.")),
        Class::Mutate if level >= 3 => (Decision::Ask, format!("`{line}` меняет {env}: нужно подтверждение (уровень {level}).")),
        Class::Mutate => (Decision::Deny, format!("`{line}` меняет {env}, а там разрешено только чтение (уровень {level}).")),
        Class::Destructive if level >= LEVEL_DESTRUCTIVE => (Decision::Ask, format!("`{line}` — разрушительная команда в {env}: уровень {level} допускает её только с подтверждением.")),
        Class::Destructive => (Decision::Deny, format!("`{line}` — разрушительная команда в {env}. Без явного правила она запрещена.")),
    }
}

/// `None` when `now` is inside the guard's time window, otherwise why it is not.
fn outside_time(g: &CompiledGuard, now: DateTime<Utc>) -> Option<String> {
    if g.days == 0x7f && g.hours.is_none() {
        return None;
    }
    let (wd, minutes, zone) = match g.tz {
        Some(tz) => {
            let t = now.with_timezone(&tz);
            (
                t.weekday().num_days_from_monday(),
                (t.hour() * 60 + t.minute()) as u16,
                tz.name().to_string(),
            )
        }
        None => {
            let t = now.with_timezone(&chrono::Local);
            (
                t.weekday().num_days_from_monday(),
                (t.hour() * 60 + t.minute()) as u16,
                "local".to_string(),
            )
        }
    };
    let day_ok = g.days & (1 << wd) != 0;
    let hour_ok = match g.hours {
        None => true,
        Some((a, b)) if a <= b => minutes >= a && minutes < b,
        Some((a, b)) => minutes >= a || minutes < b, // over midnight: 22:00-06:00
    };
    if day_ok && hour_ok {
        None
    } else {
        Some(format!(
            "now ({:02}:{:02} {zone}, day {}) is outside its time window",
            minutes / 60,
            minutes % 60,
            wd + 1
        ))
    }
}

/// Glob against a path or, when the repository root is unknown, against any tail of it
/// (`/work/repo/terraform/prod/x.tf` still matches `terraform/prod/**`).
fn path_matches(m: &GlobMatcher, p: &str) -> bool {
    if m.is_match(p) {
        return true;
    }
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    (1..parts.len()).any(|i| m.is_match(parts[i..].join("/")))
}

/// A path as guards see it: relative to the repository root when inside one, else to cwd.
fn relative(p: &str, cwd: &std::path::Path) -> String {
    let path = std::path::Path::new(p);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path.strip_prefix("./").unwrap_or(path))
    };
    // outside a repository keep the full path: `path_matches` tries its tails
    match repo_root(cwd).and_then(|root| abs.strip_prefix(&root).ok().map(|r| r.to_path_buf())) {
        Some(r) => r.to_string_lossy().replace('\\', "/"),
        None if path.is_absolute() => p.to_string(),
        None => p.trim_start_matches("./").to_string(),
    }
}

fn repo_root(cwd: &std::path::Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|d| d.join(".git").exists())
        .map(|d| d.to_path_buf())
}

#[cfg(test)]
mod tests;

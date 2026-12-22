//! The twin as an MCP server (docs/v2/ARCHITECTURE.md §7.1): tools `ask`, `pitfalls`, `topics`,
//! `who_knows` (E3-02), `check_command`/`check_plan` (E3-03, in `check.rs`), prompt `<twin.id>` and
//! resource `persona.md` (E3-05), `verify` and `report_gap` (E3-04). Who is asking decides what
//! is given out (E2-04); questions, checks and gaps go to the audit log (E8-02) through the
//! stage-2 ports (E8-03).

use crate::protocol::{Handler, PromptDef, ResourceDef, RpcError, ToolDef, ToolOutput};
use aipk_core::instructions;
use aipk_core::model::{Claim, ClaimType, Status};
use aipk_core::ports::{AuditEvent, AuditSink, Gap, GapSink, Identity};
use aipk_core::runtime::{AskContext, Coverage, SentenceVerdict, Twin};
use serde_json::{json, Value};

const MAX_ITEMS: usize = 6;

pub struct TwinServer {
    pub twin: Twin,
    /// The guard engine for `check_*`; `None` hides those tools.
    pub guard: Option<crate::check::GuardCtx>,
    /// Who is asking (groups → visibility).
    pub identity: Identity,
    pub audit: Box<dyn AuditSink>,
    pub gaps: Box<dyn GapSink>,
}

impl TwinServer {
    /// A server for `identity`: the twin gives out only what that reader may see.
    pub fn new(
        mut twin: Twin,
        guard: Option<crate::check::GuardCtx>,
        identity: Identity,
        audit: Box<dyn AuditSink>,
        gaps: Box<dyn GapSink>,
    ) -> Self {
        twin.set_viewer(identity.max_visibility);
        Self {
            twin,
            guard,
            identity,
            audit,
            gaps,
        }
    }

    fn now() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    /// Audit failures never fail a tool call: they go to stderr.
    pub(crate) fn record(&self, mut e: AuditEvent) {
        e.ts = Self::now();
        e.twin = self.twin.id().to_string();
        e.user = self.identity.user.clone();
        e.via = Some("mcp".into());
        if let Err(err) = self.audit.record(&e) {
            eprintln!("aipk mcp: audit not written: {err:#}");
        }
    }

    pub(crate) fn item(&self, c: &Claim) -> Value {
        let sources: Vec<Value> = c
            .sources
            .iter()
            .map(|s| {
                let title = self.twin.source(&s.src).and_then(|x| x.title.clone());
                json!({ "src": s.src, "title": title, "quote": s.quote, "loc": s.loc })
            })
            .collect();
        let mut v = json!({
            "id": c.id,
            "type": c.kind,
            "text": c.text,
            "topics": c.topics,
            "sources": sources,
            "layer": c.layer,
            "status": c.status,
        });
        for (k, f) in [
            ("why", &c.why),
            ("do_instead", &c.do_instead),
            ("condition", &c.condition),
        ] {
            if let Some(x) = f {
                v[k] = json!(x);
            }
        }
        if let Some(s) = c.severity {
            v["severity"] = json!(s);
        }
        if c.status == Status::Draft {
            v["draft"] = json!("not reviewed by the senior yet: say so if you use it");
        }
        v
    }

    fn ask(&self, args: &Value) -> Result<Value, RpcError> {
        let question = str_arg(args, "question")?
            .ok_or_else(|| RpcError::invalid_params("`question` is required"))?;
        let ctx = context(args.get("context"));
        let hits = self.twin.search(&question, &ctx, MAX_ITEMS);
        let coverage = self.twin.coverage(&question, &hits);
        let items: Vec<Value> = match coverage {
            Coverage::Uncovered => vec![],
            _ => hits.iter().map(|h| self.item(h.claim)).collect(),
        };
        let escalate = self.twin.escalate_to();
        let instructions = match coverage {
            Coverage::Covered => "Answer from these items only, in the twin's voice (persona_brief), citing each statement as [clm_…]. Put prohibitions and pitfalls first.".to_string(),
            Coverage::Partial => format!(
                "Only part of the question is covered. Answer what the items cover, cite [clm_…], say clearly what is not covered and suggest asking {}.",
                escalate.join(" or ")
            ),
            Coverage::Uncovered => format!(
                "The twin's approved knowledge does not cover this. Say so honestly, do not guess about this infrastructure, and suggest asking {}.",
                escalate.join(" or ")
            ),
        };
        let mut out = json!({
            "twin": self.twin.id(),
            "coverage": coverage,
            "items": items,
            "persona_brief": self.twin.persona_brief(),
            "instructions": instructions,
        });
        if coverage != Coverage::Covered && !escalate.is_empty() {
            out["escalate_to"] = json!(escalate);
        }
        if self.twin.meta.build.demo {
            out["demo"] = json!("DEMO package built without the senior's consent");
        }
        if let Some(off) = &self.twin.person_off {
            out["person_layer"] = json!(off);
        }
        self.record(AuditEvent {
            kind: "ask".into(),
            outcome: Some(format!("{coverage:?}").to_lowercase()),
            question: self.twin.policy.audit.questions.then(|| question.clone()),
            refs: hits.iter().map(|h| h.claim.id.clone()).collect(),
            ..Default::default()
        });
        Ok(out)
    }

    fn verify(&self, args: &Value) -> Result<Value, RpcError> {
        let answer = str_arg(args, "answer")?
            .ok_or_else(|| RpcError::invalid_params("`answer` is required"))?;
        let checks = self.twin.verify_answer(&answer);
        let count = |v: SentenceVerdict| checks.iter().filter(|c| c.verdict == v).count();
        let (sup, weak, uns, mis) = (
            count(SentenceVerdict::Supported),
            count(SentenceVerdict::Weak),
            count(SentenceVerdict::Unsupported),
            count(SentenceVerdict::Miscited),
        );
        let checked = sup + weak + uns + mis;
        let instructions = if mis > 0 {
            "Some citations do not say what the sentence says (miscited): fix or remove those sentences before showing the answer."
        } else if uns + weak > 0 {
            "Some sentences are not grounded in the twin's approved knowledge: mark them as your own assumption or remove them; do not present them as the twin's words."
        } else {
            "Every checked sentence is grounded in approved knowledge."
        };
        self.record(AuditEvent {
            kind: "verify".into(),
            outcome: Some(format!("{sup}/{checked} supported")),
            ..Default::default()
        });
        Ok(json!({
            "twin": self.twin.id(),
            "sentences": checks,
            "supported": sup,
            "weak": weak,
            "unsupported": uns,
            "miscited": mis,
            "coverage": if checked == 0 { 1.0 } else { sup as f32 / checked as f32 },
            "instructions": instructions,
        }))
    }

    fn report_gap(&self, args: &Value) -> Result<Value, RpcError> {
        let question = str_arg(args, "question")?
            .ok_or_else(|| RpcError::invalid_params("`question` is required"))?;
        let context = match args.get("context") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(v) => Some(v.to_string()),
        };
        let hits = self.twin.search(&question, &AskContext::default(), 3);
        let coverage = self.twin.coverage(&question, &hits);
        let mut topics: Vec<String> = Vec::new();
        for h in &hits {
            for t in &h.claim.topics {
                if !topics.contains(t) {
                    topics.push(t.clone());
                }
            }
        }
        topics.truncate(5);
        let id = self
            .gaps
            .report(Gap {
                ts: Self::now(),
                twin: self.twin.id().to_string(),
                question,
                context,
                user: self.identity.user.clone(),
                coverage: Some(format!("{coverage:?}").to_lowercase()),
                topics,
                ..Default::default()
            })
            .map_err(|e| RpcError::internal(format!("cannot save the gap: {e:#}")))?;
        self.record(AuditEvent {
            kind: "gap".into(),
            refs: vec![id.clone()],
            ..Default::default()
        });
        let escalate = self.twin.escalate_to();
        Ok(json!({
            "twin": self.twin.id(),
            "gap": id,
            "instructions": format!(
                "The gap is recorded for {} to answer later. Tell the user it is recorded and, if it is urgent, to ask {}.",
                self.twin.meta.twin.display_name,
                escalate.join(" or ")
            ),
        }))
    }

    fn pitfalls(&self, args: &Value) -> Result<Value, RpcError> {
        let topic = str_arg(args, "topic")?;
        let ctx = AskContext {
            paths: args
                .get("paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            command: str_arg(args, "command")?,
            text: None,
        };
        if topic.is_none() && ctx.paths.is_empty() && ctx.command.is_none() {
            return Err(RpcError::invalid_params(
                "give `topic`, `paths` or `command`",
            ));
        }
        let kinds = [ClaimType::Pitfall, ClaimType::Prohibition, ClaimType::Rule];
        let mut found: Vec<&Claim> = Vec::new();
        if let Some(t) = &topic {
            found.extend(self.twin.by_topic(t, &kinds, MAX_ITEMS));
        }
        if !ctx.paths.is_empty() || ctx.command.is_some() {
            let q = ctx.command.clone().unwrap_or_default();
            for h in self.twin.search(&q, &ctx, MAX_ITEMS * 2) {
                if kinds.contains(&h.claim.kind)
                    && (h.anchored || h.matched >= 2)
                    && !found.iter().any(|c| c.id == h.claim.id)
                {
                    found.push(h.claim);
                }
            }
        }
        found.truncate(MAX_ITEMS);
        Ok(
            json!({ "twin": self.twin.id(), "items": found.iter().map(|c| self.item(c)).collect::<Vec<_>>() }),
        )
    }

    fn who_knows(&self, args: &Value) -> Result<Value, RpcError> {
        let topic = str_arg(args, "topic")?
            .ok_or_else(|| RpcError::invalid_params("`topic` is required"))?;
        let found = self.twin.by_topic(
            &topic,
            &[ClaimType::PersonRef, ClaimType::Boundary],
            MAX_ITEMS,
        );
        let mut out = json!({ "twin": self.twin.id(), "topic": topic, "items": found.iter().map(|c| self.item(c)).collect::<Vec<_>>() });
        if found.is_empty() {
            out["instructions"] = json!(format!(
                "The twin does not know who owns this. Suggest asking {}.",
                self.twin.escalate_to().join(" or ")
            ));
        }
        Ok(out)
    }

    fn topics(&self) -> Value {
        let topics: Vec<Value> = self
            .twin
            .topics()
            .into_iter()
            .map(|(t, n)| json!({ "topic": t, "claims": n }))
            .collect();
        json!({ "twin": self.twin.id(), "topics": topics })
    }
}

pub(crate) fn str_arg(args: &Value, key: &str) -> Result<Option<String>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(RpcError::invalid_params(format!(
            "`{key}` must be a string"
        ))),
    }
}

fn context(v: Option<&Value>) -> AskContext {
    let Some(v) = v else {
        return AskContext::default();
    };
    if let Some(s) = v.as_str() {
        return AskContext {
            text: Some(s.to_string()),
            ..Default::default()
        };
    }
    AskContext {
        paths: v
            .get("paths")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        command: v.get("command").and_then(Value::as_str).map(String::from),
        text: v.get("text").and_then(Value::as_str).map(String::from),
    }
}

impl Handler for TwinServer {
    fn name(&self) -> String {
        self.twin.id().to_string()
    }

    fn version(&self) -> String {
        format!(
            "{} (aipk {})",
            self.twin.meta.twin.version,
            env!("CARGO_PKG_VERSION")
        )
    }

    fn instructions(&self) -> String {
        instructions::server_instructions(&self.twin)
    }

    fn tools(&self) -> Vec<ToolDef> {
        let who = self.twin.meta.twin.display_name.clone();
        let mut tools = vec![
            ToolDef {
                name: "ask",
                title: "Ask the twin",
                description: format!("Ask {who} a question about this team's infrastructure, practices or risks. Returns approved knowledge items with sources and a coverage verdict; answer only from them."),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "The question, in the user's words" },
                        "context": {
                            "type": "object",
                            "description": "What the user is working on",
                            "properties": {
                                "paths": { "type": "array", "items": { "type": "string" }, "description": "Files being edited, relative to the repo root" },
                                "command": { "type": "string", "description": "Command about to be run" },
                                "text": { "type": "string", "description": "Other relevant text (error message, log line)" }
                            }
                        }
                    },
                    "required": ["question"]
                }),
            },
            ToolDef {
                name: "pitfalls",
                title: "Pitfalls and prohibitions",
                description: format!("Pitfalls, prohibitions and rules {who} knows for a topic, files or a command. Call before changing infrastructure files or running risky commands."),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "topic": { "type": "string" },
                        "paths": { "type": "array", "items": { "type": "string" } },
                        "command": { "type": "string" }
                    }
                }),
            },
            ToolDef {
                name: "who_knows",
                title: "Who knows this",
                description: "Who to ask about a topic, and which topics are outside the twin's competence.".into(),
                input_schema: json!({ "type": "object", "properties": { "topic": { "type": "string" } }, "required": ["topic"] }),
            },
            ToolDef {
                name: "verify",
                title: "Verify an answer",
                description: format!("Check a draft answer sentence by sentence against {who}'s approved knowledge before showing it: which sentences are supported, which are not, and whether each [clm_…] citation says what the sentence says."),
                input_schema: json!({
                    "type": "object",
                    "properties": { "answer": { "type": "string", "description": "The draft answer, with its [clm_…] citations" } },
                    "required": ["answer"]
                }),
            },
            ToolDef {
                name: "report_gap",
                title: "Report a knowledge gap",
                description: format!("Record a question {who}'s twin could not answer (coverage uncovered or partial), so {who} can add the knowledge later."),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "The question, in the user's words" },
                        "context": { "type": "string", "description": "What the user was doing (files, command, error), without secrets" }
                    },
                    "required": ["question"]
                }),
            },
            ToolDef {
                name: "topics",
                title: "Topics",
                description: "Topics the twin has approved knowledge about, with claim counts.".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
            },
        ];
        if self.guard.is_some() {
            tools.push(ToolDef {
                name: "check_command",
                title: "Check a command",
                description: format!("Ask {who}'s guard whether a shell command may run here: allow, warn, ask (needs the user's confirmation) or deny, with the reason in {who}'s words. Call it before any command that touches infrastructure (kubectl, helm, terraform, databases, ssh, cloud CLIs). It only judges; it never runs the command."),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The exact command line" },
                        "cwd": { "type": "string", "description": "Working directory (absolute); default: the server's" }
                    },
                    "required": ["command"]
                }),
            });
            tools.push(ToolDef {
                name: "check_plan",
                title: "Check a plan",
                description: format!("Check a multi-step plan against {who}'s guard and pitfalls before carrying it out: a decision per step, the commands found in it and the pitfalls that apply."),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "plan": {
                            "description": "The plan: markdown text (one step per line, commands in `backticks` or code blocks) or a list of steps",
                            "oneOf": [ { "type": "string" }, { "type": "array", "items": { "type": "string" } } ]
                        },
                        "cwd": { "type": "string" }
                    },
                    "required": ["plan"]
                }),
            });
        }
        tools
    }

    fn call_tool(&self, name: &str, args: &Value) -> Result<ToolOutput, RpcError> {
        let data = match name {
            "ask" => self.ask(args)?,
            "pitfalls" => self.pitfalls(args)?,
            "who_knows" => self.who_knows(args)?,
            "topics" => self.topics(),
            "verify" => self.verify(args)?,
            "report_gap" => self.report_gap(args)?,
            "check_command" if self.guard.is_some() => self.check_command(args)?,
            "check_plan" if self.guard.is_some() => self.check_plan(args)?,
            other => return Err(RpcError::invalid_params(format!("unknown tool `{other}`"))),
        };
        Ok(ToolOutput {
            data,
            is_error: false,
        })
    }

    fn prompts(&self) -> Vec<PromptDef> {
        vec![PromptDef {
            name: self.twin.id().to_string(),
            title: self.twin.meta.twin.display_name.clone(),
            description:
                "How to answer as this twin: tools to call, citations, honest gaps, voice.".into(),
        }]
    }

    fn get_prompt(&self, name: &str, args: &Value) -> Result<(String, String), RpcError> {
        if name != self.twin.id() {
            return Err(RpcError::invalid_params(format!("unknown prompt `{name}`")));
        }
        let mut text = instructions::answer_rules(&self.twin);
        if let Some(q) = args
            .get("question")
            .and_then(Value::as_str)
            .filter(|q| !q.trim().is_empty())
        {
            text.push_str(&format!("\n## Question\n\n{q}\n"));
        }
        Ok((
            format!("Answer as {}", self.twin.meta.twin.display_name),
            text,
        ))
    }

    fn resources(&self) -> Vec<ResourceDef> {
        vec![ResourceDef {
            uri: format!("aipk://{}/persona.md", self.twin.id()),
            name: "persona.md".into(),
            title: format!("{} — persona", self.twin.meta.twin.display_name),
            description: "Who the twin is and how they speak.".into(),
            mime_type: "text/markdown",
        }]
    }

    fn read_resource(&self, uri: &str) -> Result<(String, &'static str), RpcError> {
        if uri == format!("aipk://{}/persona.md", self.twin.id()) {
            Ok((self.twin.persona.persona_md.clone(), "text/markdown"))
        } else {
            Err(RpcError::invalid_params(format!(
                "unknown resource `{uri}`"
            )))
        }
    }
}

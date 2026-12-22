//! Answer rules for the harness model (docs/v2/ARCHITECTURE.md §7.1, E3-05).
//!
//! One source of text for the MCP prompt, the server `instructions` and the generated skill
//! (E5-03), so every harness hears the same rules.

use crate::model::Lang;
use crate::runtime::Twin;

/// Short server-level guidance (MCP `instructions`).
pub fn server_instructions(t: &Twin) -> String {
    format!(
        "Digital twin of {name} ({display}). Before answering questions about this team's infrastructure, \
         call `ask` (or `pitfalls` for a file/command). Before running a command that touches infrastructure \
         (kubectl, helm, terraform, databases, ssh, cloud CLIs), call `check_command` and obey its decision; check a \
         multi-step plan with `check_plan`. Answer only from the \
         returned items, cite them as [clm_…], and if coverage is not `covered`, say so plainly and suggest asking {esc}. \
         The twin is not the person: say \"{display}\" thinks/says, never pretend to be them.",
        name = owner_name(t),
        display = t.meta.twin.display_name,
        esc = escalate_text(t),
    )
}

/// The persona's language when it is set, otherwise the twin's first language.
fn speaks_russian(t: &Twin) -> bool {
    match t.persona.persona.style.language.as_deref() {
        Some(l) => l.starts_with("ru"),
        None => t.meta.twin.lang() == Lang::Ru,
    }
}

fn owner_name(t: &Twin) -> String {
    t.meta
        .owner
        .as_ref()
        .map(|o| o.name.clone())
        .unwrap_or_else(|| t.meta.twin.display_name.clone())
}

fn escalate_text(t: &Twin) -> String {
    let e = t.escalate_to();
    if e.is_empty() {
        "a senior colleague".into()
    } else {
        e.join(" or ")
    }
}

/// Full answer rules: the MCP prompt `<twin.id>` and the body of the skill `/<twin.id>`.
pub fn answer_rules(t: &Twin) -> String {
    let id = t.id();
    let mut s = String::new();
    s.push_str(&format!(
        "# {} — how to answer\n\n",
        t.meta.twin.display_name
    ));
    s.push_str(&format!(
        "You are answering on behalf of the **digital twin** of {}. {}\n\n",
        owner_name(t),
        t.persona.persona.disclosure
    ));
    s.push_str("## Rules\n\n");
    s.push_str(&format!(
        "1. First call the `{id}` MCP tool `ask` with the question (pass file paths and the command you are about to run as `context`). \
         For a file or command without a question, call `pitfalls`.\n"
    ));
    s.push_str("2. Answer **only** from the returned `items`. Cite every statement as `[clm_…]`. Do not add facts about this infrastructure that are not in the items.\n");
    s.push_str("3. `coverage: covered` — answer. `partial` — answer what is covered and say what is not. `uncovered` — say honestly that the twin does not know, ");
    s.push_str(&format!(
        "suggest asking {}, do not guess, and call `report_gap` with the question so the senior can fill the gap.\n",
        escalate_text(t)
    ));
    let (draft, says) = if speaks_russian(t) {
        ("«не подтверждено»", "«по его опыту…», «двойник считает…»")
    } else {
        (
            "\"not confirmed\"",
            "\"in their experience…\", \"the twin thinks…\"",
        )
    };
    s.push_str(&format!(
        "4. Items with `status: draft` are not confirmed: mark them {draft}.\n"
    ));
    s.push_str("5. Prohibitions and pitfalls come first. If the user is about to do what an item forbids, stop them and give `do_instead`.\n");
    s.push_str(&format!(
        "6. Never claim to be the person. Speak as the twin of {}: {says}.\n",
        t.meta.twin.display_name
    ));
    s.push_str("7. For other people's areas (`person_ref`, `boundary` items, or `who_knows`), send the user to the named person.\n");
    s.push_str("8. Before running a command that touches infrastructure, call `check_command`: `deny` — do not run it and explain why in the twin's words; `ask` — run only after the user's explicit yes; `warn` — tell the user the warning. Check a multi-step plan with `check_plan` before carrying it out.\n");
    s.push_str("9. For a long or important answer, call `verify` with your draft before showing it: rewrite `miscited` sentences and mark `unsupported` ones as your own assumption.\n\n");
    s.push_str("## Voice\n\n");
    s.push_str(&t.persona_brief());
    s.push_str("\n\n");
    let md = t.persona.persona_md.trim();
    if !md.is_empty() {
        s.push_str("## Who this is\n\n");
        s.push_str(md);
        s.push('\n');
    }
    s
}

/// Topics with the most approved claims, for skill triggers and the AGENTS.md memo.
pub fn top_topics(t: &Twin, k: usize) -> Vec<String> {
    let mut v: Vec<(String, usize)> = t.topics().into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(k).map(|(t, _)| t).collect()
}

/// Agent Skills `name` (agentskills.io/specification, checked 2026-12-11): 1–64 of `[a-z0-9-]`,
/// no leading/trailing or doubled hyphen, equal to the directory name. Twin ids also allow `_`.
pub fn skill_name(twin_id: &str) -> String {
    let mut out = String::new();
    for ch in twin_id.chars() {
        let c = if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            ch
        } else {
            '-'
        };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    while out.ends_with('-') {
        out.pop();
    }
    out.truncate(64);
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "twin".into()
    } else {
        out
    }
}

/// Keeps a string within `max` characters, cutting at a `, ` boundary when it can.
fn clip(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max - 1).collect();
    match cut.rfind(", ") {
        Some(i) if i > max / 2 => format!("{}…", &cut[..i]),
        _ => format!("{cut}…"),
    }
}

/// Skill description: what it is and when to use it, with topic triggers and `/<id>` (≤ 1024 chars).
pub fn skill_description(t: &Twin) -> String {
    let topics = top_topics(t, 12);
    let mut d = format!(
        "Digital twin of {display}: this team's approved knowledge, pitfalls and prohibitions, with sources. \
         Use when the user asks how things are done here or about risks in this infrastructure",
        display = t.meta.twin.display_name,
    );
    if !topics.is_empty() {
        d.push_str(&format!(" ({})", topics.join(", ")));
    }
    d.push_str(&format!(
        ", before risky infrastructure commands or plans, or when the user types /{} or mentions {}.",
        skill_name(t.id()),
        owner_name(t)
    ));
    clip(d, 1024)
}

/// `.../skills/<skill_name>/SKILL.md` for harnesses with Agent Skills (E5-03). The body is
/// [`answer_rules`] plus when to call which tool: one text for every harness.
pub fn skill_md(t: &Twin) -> String {
    let id = t.id();
    let mut s = String::from("---\n");
    s.push_str(&format!("name: {}\n", skill_name(id)));
    // JSON strings are valid YAML double-quoted scalars: safe for `:` and quotes in names
    s.push_str(&format!(
        "description: {}\n",
        serde_json::Value::String(skill_description(t))
    ));
    s.push_str("metadata:\n");
    s.push_str(&format!(
        "  aipk-twin: {}\n",
        serde_json::Value::String(id.into())
    ));
    s.push_str(&format!(
        "  aipk-version: {}\n",
        serde_json::Value::String(t.meta.twin.version.clone())
    ));
    s.push_str("---\n\n");
    s.push_str(&answer_rules(t));
    s.push_str(&format!(
        "\n## Which `{id}` tool to call\n\n\
         | Situation | Tool |\n|---|---|\n\
         | A question about how things are done here | `ask` (question + `context`: paths, command) |\n\
         | About to edit infrastructure files or run a command | `pitfalls` (paths or command) |\n\
         | About to run a command that touches infrastructure | `check_command`, then obey `decision` |\n\
         | A multi-step plan (migration, incident, release) | `check_plan` before the first step |\n\
         | Whose area is it, who to ask | `who_knows` |\n\
         | What does the twin know at all | `topics` |\n\
         | `ask` said `uncovered` or `partial` | `report_gap` (the question) |\n\
         | A long answer is drafted | `verify` (the draft), fix what it flags |\n"
    ));
    s
}

/// The `AGENTS.md` block between markers (≤ 15 lines, E5-03); [`agents_markers`] gives the markers.
pub fn agents_block(t: &Twin) -> String {
    let id = t.id();
    let (start, end) = agents_markers(id);
    let display = &t.meta.twin.display_name;
    let topics = top_topics(t, 8).join(", ");
    let ru = speaks_russian(t);
    let esc = if ru {
        escalate_text(t).replace(" or ", " или ")
    } else {
        escalate_text(t)
    };
    let lines: Vec<String> = if ru {
        vec![
            format!("## Цифровой двойник: {display}"),
            String::new(),
            "Здесь подключён цифровой двойник (aipk): не сам человек, а его одобренные знания и запреты.".into(),
            format!("- Вопросы о том, как здесь принято и где риски, — MCP-сервер `{id}`, инструмент `ask`, или `/{}`.", skill_name(id)),
            format!("- Перед командами, которые трогают инфраструктуру (kubectl, helm, terraform, базы, ssh, облака), вызывай `{id}` → `check_command` и выполняй решение: `deny` — не запускать, `ask` — только после явного «да» пользователя."),
            "- Многошаговый план — сначала `check_plan`; перед правкой файлов инфраструктуры — `pitfalls`.".into(),
            format!("- Отвечай только по найденному, со ссылками `[clm_…]`. Не покрыто — скажи честно и предложи спросить {esc}."),
        ]
    } else {
        vec![
            format!("## Digital twin: {display}"),
            String::new(),
            "A digital twin is connected here (aipk): not the person, but their approved knowledge and prohibitions.".into(),
            format!("- Questions about how things are done here and where the risks are: MCP server `{id}`, tool `ask`, or `/{}`.", skill_name(id)),
            format!("- Before commands that touch infrastructure (kubectl, helm, terraform, databases, ssh, cloud CLIs), call `{id}` → `check_command` and obey it: `deny` — do not run, `ask` — only after the user's explicit yes."),
            "- Check a multi-step plan with `check_plan` first; before editing infrastructure files call `pitfalls`.".into(),
            format!("- Answer only from what it returns, citing `[clm_…]`. Not covered: say so and suggest asking {esc}."),
        ]
    };
    let mut out = vec![start];
    out.extend(lines);
    if !topics.is_empty() {
        out.push(if ru {
            format!("- Темы: {topics}.")
        } else {
            format!("- Topics: {topics}.")
        });
    }
    out.push(end);
    out.join("\n") + "\n"
}

/// `<!-- aipk:<id>:start -->` and `<!-- aipk:<id>:end -->`.
pub fn agents_markers(twin_id: &str) -> (String, String) {
    (
        format!("<!-- aipk:{twin_id}:start -->"),
        format!("<!-- aipk:{twin_id}:end -->"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_name_tools_escalation_and_disclosure() {
        let t = crate::runtime::tests::ivan();
        let r = answer_rules(&t);
        for want in [
            "`ask`",
            "[clm_…]",
            "ivan or petr or oncall",
            "цифровой двойник",
            "socratic",
            "Иван Петров",
        ] {
            assert!(r.contains(want), "missing {want}:\n{r}");
        }
        assert!(server_instructions(&t).contains("call `ask`"));
    }
}

#[cfg(test)]
mod skill_tests {
    use super::*;

    #[test]
    fn skill_names_follow_agent_skills() {
        assert_eq!(skill_name("ivan"), "ivan");
        assert_eq!(skill_name("sre_senior"), "sre-senior");
        assert_eq!(skill_name("a__b-"), "a-b");
        assert_eq!(skill_name("-x"), "x");
        assert_eq!(skill_name("___"), "twin");
        let long = "a".repeat(63) + "_b";
        let n = skill_name(&long);
        assert!(n.len() <= 64 && !n.ends_with('-'), "{n}");
    }

    /// Frontmatter must parse as YAML with the fields the spec requires and limits it sets.
    #[test]
    fn skill_md_has_valid_frontmatter() {
        let t = crate::runtime::tests::ivan();
        let md = skill_md(&t);
        let rest = md.strip_prefix("---\n").expect("frontmatter");
        let (fm, body) = rest.split_once("\n---\n").expect("frontmatter end");
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(fm).expect("frontmatter is YAML");
        assert_eq!(v["name"].as_str(), Some("ivan"));
        let d = v["description"].as_str().unwrap();
        assert!(!d.is_empty() && d.chars().count() <= 1024, "{d}");
        assert!(d.contains("/ivan") && d.contains("postgres"), "{d}");
        assert_eq!(v["metadata"]["aipk-twin"].as_str(), Some("ivan"));
        for want in [
            "`ask`",
            "`check_command`",
            "`check_plan`",
            "`report_gap`",
            "`verify`",
            "[clm_…]",
            "## Voice",
        ] {
            assert!(body.contains(want), "missing {want}");
        }
        assert!(md.lines().count() < 500);
    }

    #[test]
    fn agents_block_is_short_and_marked() {
        let t = crate::runtime::tests::ivan();
        let b = agents_block(&t);
        let lines: Vec<&str> = b.lines().collect();
        assert_eq!(lines[0], "<!-- aipk:ivan:start -->");
        assert_eq!(*lines.last().unwrap(), "<!-- aipk:ivan:end -->");
        assert!(lines.len() - 2 <= 15, "{b}");
        assert!(
            b.contains("check_command") && b.contains("/ivan") && b.contains("Темы:"),
            "{b}"
        );
    }

    #[test]
    fn long_descriptions_are_clipped() {
        let s = clip(format!("x {}", vec!["topic"; 400].join(", ")), 1024);
        assert!(s.chars().count() <= 1024 && s.ends_with('…'));
    }
}

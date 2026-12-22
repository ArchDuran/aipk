//! `aipk review [--twin dir]` (E7-01, E7-02) and `aipk interview [--twin dir]` (E7-04).

use aipk_extract::llm::{self, Meter};
use aipk_review::interview;
use anyhow::{bail, Result};
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct ReviewArgs {
    /// The twin source directory
    #[arg(long, default_value = ".")]
    twin: PathBuf,
}

pub fn review(a: ReviewArgs) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("`aipk review` работает в терминале");
    }
    aipk_review::tui::run(&a.twin)
}

#[derive(clap::Args)]
pub struct InterviewArgs {
    /// The twin source directory
    #[arg(long, default_value = ".")]
    twin: PathBuf,
    /// LLM backend that turns answers into claims (see `aipk extract --help`); `none` — write the answer as is
    #[arg(long, env = "AIPK_LLM", default_value = "auto")]
    llm: String,
    #[arg(long, env = "AIPK_MODEL")]
    model: Option<String>,
    /// At most this many uncovered topics among the questions
    #[arg(long, default_value_t = 15)]
    topics: usize,
}

fn read_answer(input: &mut impl BufRead) -> Result<Option<String>> {
    let mut out = String::new();
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok((!out.trim().is_empty()).then_some(out));
        }
        if line.trim().is_empty() {
            return Ok(Some(out));
        }
        out.push_str(&line);
    }
}

fn ask(input: &mut impl BufRead, prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut s = String::new();
    input.read_line(&mut s)?;
    Ok(s.trim().to_lowercase())
}

pub fn interview_cmd(a: InterviewArgs) -> Result<()> {
    let root = &a.twin;
    let owner = aipk_core::twin::TwinSource::load(root)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .manifest
        .twin
        .id;
    let qs = super::audit::interview_questions(&super::audit::gaps_store(), root, a.topics)?;
    if qs.is_empty() {
        println!("Вопросов нет: пробелов не видно.");
        return Ok(());
    }
    let backend = if a.llm == "none" {
        None
    } else {
        Some(llm::select(Some(&a.llm), a.model.clone())?)
    };
    let meter = Meter::default();
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    println!(
        "Интервью: {} вопросов. Отвечайте своими словами; пустая строка — конец ответа.\n\
         Пустой ответ — пропустить вопрос, `q` — закончить. Всё записывается сразу.\n",
        qs.len()
    );
    let mut written = 0;
    for (i, q) in qs.iter().enumerate() {
        println!("── {}/{} ── {}", i + 1, qs.len(), q.text);
        let Some(answer) = read_answer(&mut input)? else {
            break;
        };
        let answer = answer.trim().to_string();
        if answer == "q" {
            break;
        }
        if answer.is_empty() {
            continue;
        }
        let claims = match &backend {
            Some(b) => match interview::formulate(b.as_ref(), &meter, q, &answer, &owner, &date) {
                Ok((cs, dropped)) => {
                    if dropped > 0 {
                        println!("  (отброшено формулировок без опоры на ваш ответ: {dropped})");
                    }
                    cs
                }
                Err(e) => {
                    println!("  модель не ответила ({e:#}); ответ записан как факт");
                    vec![]
                }
            },
            None => vec![],
        };
        let claims = if claims.is_empty() {
            // no model, or nothing came out: the answer itself, as a fact
            let mut c = aipk_core::model::Claim {
                id: aipk_core::model::Claim::new_id(),
                kind: aipk_core::model::ClaimType::Fact,
                text: answer.clone(),
                why: None,
                do_instead: None,
                condition: None,
                topics: q.topic.clone().into_iter().collect(),
                severity: None,
                sources: vec![aipk_core::model::SourceRef {
                    src: interview::source_id(&date),
                    quote: answer.clone(),
                    loc: None,
                }],
                status: aipk_core::model::Status::Reviewed,
                visibility: aipk_core::model::Visibility::Team,
                layer: None,
                owner: Some(owner.clone()),
                anchors: vec![],
                review_by: None,
                confidence: None,
                audit: vec![],
            };
            c.audit.push(aipk_core::model::AuditEntry {
                ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                action: "interview".into(),
                by: owner.clone(),
                reason: q.text.chars().take(200).collect(),
            });
            vec![c]
        } else {
            claims
        };
        for c in claims {
            println!("\n  {:?}: {}", c.kind, c.text);
            for (n, v) in [
                ("когда", &c.condition),
                ("почему", &c.why),
                ("вместо этого", &c.do_instead),
            ] {
                if let Some(v) = v {
                    println!("    {n}: {v}");
                }
            }
            match ask(&mut input, "  Записать? [Y/n] ")?.as_str() {
                "n" | "н" | "no" | "нет" => continue,
                _ => match interview::record(root, &c, &answer, &date) {
                    Ok(()) => written += 1,
                    Err(e) => println!("  не записано: {e:#} — поправьте потом `aipk claims edit`"),
                },
            }
        }
        if q.kind == aipk_review::questions::Kind::Gap {
            println!(
                "  (пробел команды можно закрыть: aipk gaps close {owner} {})",
                q.refs.join(" ")
            );
        }
    }
    println!(
        "\nЗаписано знаний: {written} (статус reviewed: формулировку стоит перечитать в `aipk claims list --status reviewed`, затем `aipk claims promote`)."
    );
    if backend.is_some() {
        println!("Модель: {}", meter.summary());
    }
    Ok(())
}

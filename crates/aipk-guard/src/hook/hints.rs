//! What the twin says without being asked (docs/v2/ARCHITECTURE.md §7.2, E4-08): a short memo
//! at SessionStart and, rarely, pitfalls for the user's prompt. Both can be switched off in
//! `policy.yaml` → `hints`. Selection lives in `aipk_core::runtime::Twin`; this is the wording.

use aipk_core::model::{Claim, ClaimType, Lang, Severity};
use aipk_core::runtime::Twin;
use std::path::Path;

/// Prohibitions in the memo.
const MEMO_PROHIBITIONS: usize = 3;
/// Pitfalls for one prompt.
const PROMPT_HINTS: usize = 3;
/// Repository scan limits: the memo must not slow down a session start in a monorepo.
const SCAN_DEPTH: usize = 4;
const SCAN_ENTRIES: usize = 5000;
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    "__pycache__",
];
/// Longest statement quoted in a hint.
const CLIP: usize = 220;

/// SessionStart memo, at most 10 lines: who the twin is, its top prohibitions for this
/// repository, how to ask.
pub fn session_memo(t: &Twin, repo_paths: &[String]) -> Option<String> {
    let who = &t.meta.twin.display_name;
    let en = t.meta.twin.lang() == Lang::En;
    let pick = |ru: &str, en_text: &str| if en { en_text } else { ru }.to_string();
    let mut lines = if en {
        vec![
            format!("A digital twin of {who} (aipk) is connected here. It is not the person: it holds the knowledge and prohibitions they approved."),
            format!("The twin checks commands and file edits before they run; when it objects, it says why, on behalf of {who}."),
        ]
    } else {
        vec![
            format!("В этой среде подключён цифровой двойник «{who}» (aipk). Это не сам человек: его знания и запреты, одобренные им самим."),
            format!("Двойник проверяет команды и правки файлов до выполнения; если он против, то объясняет почему — от имени «{who}»."),
        ]
    };
    let top = t.repo_prohibitions(repo_paths, MEMO_PROHIBITIONS);
    if !top.is_empty() {
        lines.push(pick(
            "Главные запреты для этого репозитория:",
            "Top prohibitions for this repository:",
        ));
        for c in top {
            lines.push(format!("— {}", clip(&c.text)));
        }
    }
    lines.push(pick(
        "Вопросы по инфраструктуре и практикам команды задавай двойнику через MCP-инструмент `ask`; перед рискованными изменениями — `pitfalls` или `check_plan`.",
        "Ask the twin about the infrastructure and how the team works with the MCP tool `ask`; before risky changes use `pitfalls` or `check_plan`.",
    ));
    if t.meta.build.demo {
        lines.push(pick(
            "Пакет собран как DEMO, без согласия человека.",
            "This package is a DEMO, built without a person's consent.",
        ));
    }
    if t.person_off.is_some() {
        lines.push(pick(
            "Согласие человека истекло: его личные знания и правила отключены, работают только базовые и знания компании.",
            "The person's consent has expired: their own knowledge and rules are off, only the base and company ones work.",
        ));
    }
    debug_assert!(lines.len() <= 10);
    Some(lines.join("\n"))
}

/// UserPromptSubmit context: the pitfalls a prompt clearly hits, or nothing (the usual case).
pub fn prompt_hints(t: &Twin, prompt: &str) -> Option<String> {
    let found = t.prompt_hints(prompt, PROMPT_HINTS);
    if found.is_empty() {
        return None;
    }
    let who = &t.meta.twin.display_name;
    let lang = t.meta.twin.lang();
    let (head, tail) = match lang {
        Lang::Ru => (
            format!("Двойник «{who}» (aipk): по его опыту к этому запросу относится:"),
            format!("Если это к делу, скажи пользователю до того, как действовать («по опыту {who}…»); подробности — MCP `pitfalls` или `ask`."),
        ),
        Lang::En => (
            format!("{who}’s twin (aipk): from experience, this applies to the request:"),
            format!("If it is relevant, tell the user before you act (\"in {who}’s experience…\"); details: MCP `pitfalls` or `ask`."),
        ),
    };
    let mut lines = vec![head];
    lines.extend(found.iter().map(|c| format!("— {}", hint_line(c, lang))));
    lines.push(tail);
    Some(lines.join("\n"))
}

fn hint_line(c: &Claim, lang: Lang) -> String {
    let en = lang == Lang::En;
    let label = match (c.kind, c.severity) {
        (ClaimType::Prohibition, _) if en => "prohibited",
        (ClaimType::Prohibition, _) => "запрет",
        (_, Some(Severity::Critical)) if en => "critical",
        (_, Some(Severity::Critical)) => "критично",
        (_, Some(Severity::High)) if en => "important",
        (_, Some(Severity::High)) => "важно",
        _ if en => "careful",
        _ => "осторожно",
    };
    let (why, instead) = if en {
        ("Why", "Instead")
    } else {
        ("Почему", "Вместо этого")
    };
    let mut s = format!("[{label}] {}", clip(&c.text));
    if let Some(w) = &c.why {
        s.push_str(&format!(" {why}: {}", clip(w)));
    }
    if let Some(d) = &c.do_instead {
        s.push_str(&format!(" {instead}: {}", clip(d)));
    }
    s
}

fn clip(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= CLIP {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(CLIP - 1).collect::<String>())
    }
}

/// Paths of the repository around `cwd` (its git root, else `cwd`), relative with `/`, for
/// matching anchors and topics. Hidden and build directories are skipped; the scan is bounded.
pub fn repo_paths(cwd: &Path) -> Vec<String> {
    let root = cwd
        .ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(cwd);
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = e.path();
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            out.push(rel.to_string_lossy().replace('\\', "/"));
            if out.len() >= SCAN_ENTRIES {
                return out;
            }
            if is_dir && depth + 1 < SCAN_DEPTH {
                queue.push_back((path, depth + 1));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ivan() -> Twin {
        use aipk_core::build::{build, BuildOptions};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/twins/ivan");
        let opts = BuildOptions {
            no_consent: true,
            write_lock: false,
            created_at: 0,
            ..Default::default()
        };
        let r = build(&root, &opts).unwrap();
        Twin::from_package(&aipk_core::package::read_bytes(&r.bytes).unwrap()).unwrap()
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let dst = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &dst);
            } else {
                std::fs::copy(e.path(), dst).unwrap();
            }
        }
    }

    #[test]
    fn memo_names_the_repositorys_prohibitions() {
        let t = ivan();
        let repo = std::env::temp_dir().join(format!("aipk-hints-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo-infra");
        copy_dir(&demo, &repo);
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        // started in a subdirectory: the scan covers the whole repository
        let paths = repo_paths(&repo.join("k8s"));
        std::fs::remove_dir_all(&repo).unwrap();
        assert!(
            paths.iter().any(|p| p.starts_with("terraform/")),
            "{paths:?}"
        );
        assert!(!paths.iter().any(|p| p.starts_with(".git")), "{paths:?}");
        let memo = session_memo(&t, &paths).unwrap();
        assert!(memo.lines().count() <= 10, "{memo}");
        assert!(memo.contains("Главные запреты"), "{memo}");
        assert_eq!(memo.matches("\n— ").count(), 3, "{memo}");
        println!("{memo}");
    }

    #[test]
    fn prompt_hints_or_silence() {
        let t = ivan();
        assert_eq!(
            prompt_hints(&t, "Напиши Makefile с целями lint, test и fmt"),
            None
        );
        let h = prompt_hints(&t, "Почисти redis-cache-3 через FLUSHALL, там мусор").unwrap();
        assert!(h.contains("[запрет] FLUSHALL"), "{h}");
        assert!(h.lines().count() <= 5, "{h}");
    }
}

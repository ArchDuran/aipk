//! Programs that run something else, and MCP tools (E4-09, D-022).
//!
//! The guard cannot see inside a script or a make target. It must not pretend they are harmless:
//! a script file, or a target named like a dangerous action, is `Unknown`. Everyday targets
//! (`make test`, `npm run build`) stay `Local`.

use super::{positionals, Class, Classified, Rules, ToolRules};
use crate::shell::SimpleCommand;

/// Words in a target or script name that mean more than a local build.
const RISKY: &[&str] = &[
    "apply",
    "delete",
    "deploy",
    "destroy",
    "down",
    "drop",
    "erase",
    "flush",
    "migrate",
    "nuke",
    "promote",
    "provision",
    "prune",
    "publish",
    "purge",
    "release",
    "remove",
    "reset",
    "restart",
    "restore",
    "rollback",
    "rollout",
    "scale",
    "seed",
    "shutdown",
    "sync",
    "teardown",
    "terminate",
    "truncate",
    "undeploy",
    "uninstall",
    "unpublish",
    "upgrade",
    "wipe",
];

/// Environment names: a risk in `make ENV=prod x`, but not in `npm run build:prod`.
const PROD: &[&str] = &["prod", "production", "prd"];

const SCRIPT_EXT: &[&str] = &[
    ".py", ".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".jsx", ".tsx", ".sh",
];

/// What in inline code reaches beyond computing: processes, files being removed, the network.
const RISKY_CODE: &[&str] = &[
    "subprocess",
    "os.system",
    "popen",
    "os.exec",
    "exec(",
    "eval(",
    "__import__",
    "pty.",
    "rmtree",
    "os.remove",
    "os.unlink",
    "unlink(",
    "rmdir",
    "removedirs",
    "child_process",
    "spawn",
    "rmsync",
    "fs.rm",
    "requests",
    "urllib",
    "http.client",
    "httpx",
    "aiohttp",
    "socket",
    "fetch(",
    "http.request",
    "https.request",
    "boto3",
    "psycopg",
    "pymysql",
    "sqlalchemy",
    "pymongo",
    "redis",
    "kubernetes",
    "paramiko",
    "deno.command",
    "deno.remove",
];

/// Package-manager subcommands that are not scripts of the project.
const PM_BUILTIN: &[&str] = &[
    "add",
    "audit",
    "cache",
    "ci",
    "config",
    "create",
    "dedupe",
    "help",
    "i",
    "info",
    "init",
    "install",
    "link",
    "list",
    "ls",
    "outdated",
    "pack",
    "patch",
    "pm",
    "prune",
    "rebuild",
    "remove",
    "rm",
    "store",
    "test",
    "uninstall",
    "unlink",
    "up",
    "update",
    "upgrade",
    "version",
    "view",
    "why",
    "workspaces",
];

/// `db:migrate`, `deploy-prod`, `deleteUser` → lowercase words.
fn words(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev_lower = false;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            out.push(String::new());
        }
        prev_lower = c.is_lowercase() || c.is_numeric();
        out.last_mut().expect("non-empty").extend(c.to_lowercase());
    }
    out.retain(|w| !w.is_empty());
    out
}

fn has_word(s: &str, list: &[&str]) -> bool {
    words(s).iter().any(|w| list.contains(&w.as_str()))
}

fn is_script(s: &str) -> bool {
    SCRIPT_EXT.iter().any(|e| s.ends_with(e))
}

type Verdict = (Class, String);

fn named(name: &str) -> Verdict {
    if has_word(name, RISKY) {
        (Class::Unknown, format!("runs `{name}`"))
    } else {
        (Class::Local, format!("runs `{name}`"))
    }
}

fn script(name: &str) -> Verdict {
    (Class::Unknown, format!("script {name} cannot be checked"))
}

fn inline(code: &str) -> Verdict {
    let low = code.to_lowercase();
    match RISKY_CODE.iter().find(|t| low.contains(*t)) {
        Some(t) => (Class::Unknown, format!("inline code uses `{t}`")),
        None => (Class::Local, "inline code".into()),
    }
}

/// Index of the first argument from `start` that is not a flag or a flag's value.
fn first_word(r: &ToolRules, args: &[String], start: usize) -> Option<usize> {
    let mut i = start;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            return (i + 1 < args.len()).then_some(i + 1);
        }
        if !a.starts_with('-') || a == "-" {
            return Some(i);
        }
        if !a.contains('=') && r.value_flags.iter().any(|f| f == a) {
            i += 1;
        }
        i += 1;
    }
    None
}

fn targets(r: &ToolRules, args: &[String]) -> Verdict {
    for p in positionals(r, args) {
        let risky = match p.split_once('=') {
            Some((_, value)) => has_word(value, PROD) || has_word(value, RISKY),
            None => has_word(&p, RISKY) || has_word(&p, PROD),
        };
        if risky {
            return (Class::Unknown, format!("target `{p}`"));
        }
    }
    (Class::Local, "local target".into())
}

fn interpreter(r: &ToolRules, prog: &str, args: &[String], stdin: Option<&str>) -> Verdict {
    let python = prog.starts_with("python");
    let from_stdin = || match stdin {
        Some(code) => inline(code),
        None => (Class::Unknown, "code from a pipe cannot be checked".into()),
    };
    if args.is_empty() {
        return from_stdin();
    }
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1).map(String::as_str).unwrap_or("");
        if a == "-" {
            return from_stdin();
        }
        if !a.starts_with('-') {
            return script(a);
        }
        if python {
            // short flags may be glued: `-Ic code`, `-um module`
            if !a.starts_with("--") && a.ends_with('c') {
                return inline(next);
            }
            if !a.starts_with("--") && a.ends_with('m') {
                return (Class::Local, format!("module {next}"));
            }
        } else if matches!(a, "-e" | "-p" | "-pe" | "--eval" | "--print") {
            return inline(next);
        } else if let Some(code) = a
            .strip_prefix("--eval=")
            .or_else(|| a.strip_prefix("--print="))
        {
            return inline(code);
        } else if matches!(a, "--test" | "--check") {
            return (Class::Local, a.into());
        }
        if r.value_flags.iter().any(|f| f == a) {
            i += 1;
        }
        i += 1;
    }
    match stdin {
        Some(code) => inline(code),
        None => (Class::Local, "no script".into()),
    }
}

impl Rules {
    pub(super) fn classify_runner(
        &self,
        r: &ToolRules,
        prog: &str,
        cmd: &SimpleCommand,
    ) -> Classified {
        let args = cmd.args();
        let sub = first_word(r, args, 0);
        let word = sub.map(|i| args[i].as_str()).unwrap_or("");
        let after = sub.map_or(args.len(), |i| i + 1);
        let second = first_word(r, args, after);
        let (class, why) = match prog {
            "python" | "python3" | "node" => interpreter(r, prog, args, cmd.stdin.as_deref()),
            "npx" | "bunx" | "uvx" => self.inner(r, cmd, 0),
            "deno" => match (word, second) {
                ("run" | "serve", Some(i)) => script(&args[i]),
                ("eval", Some(i)) => inline(&args[i]),
                ("task", Some(i)) => named(&args[i]),
                ("deploy" | "publish", _) => named(word),
                (w, _) if is_script(w) => script(w),
                _ => (Class::Local, word.into()),
            },
            "uv" | "poetry" | "pipx" => match word {
                "run" => self.inner(r, cmd, after),
                "tool" if second.is_some_and(|i| args[i] == "run") => {
                    self.inner(r, cmd, second.map_or(after, |i| i + 1))
                }
                "publish" => named(word),
                _ => (Class::Local, word.into()),
            },
            "npm" | "pnpm" | "yarn" | "bun" => match (word, second) {
                ("exec" | "x" | "dlx", _) => self.inner(r, cmd, after),
                ("run" | "run-script", Some(i)) if is_script(&args[i]) => script(&args[i]),
                ("run" | "run-script", Some(i)) => named(&args[i]),
                ("", _) => (Class::Local, "no subcommand".into()),
                (w, _) if PM_BUILTIN.contains(&w) => (Class::Local, w.into()),
                (w, _) if is_script(w) => script(w),
                (w, _) => named(w),
            },
            _ => targets(r, args),
        };
        Classified {
            class,
            rule: format!("{prog}: {why} → {}", class.as_str()),
        }
    }

    /// `npx X …`, `uv run X …`: the class of `X …`.
    fn inner(&self, r: &ToolRules, cmd: &SimpleCommand, start: usize) -> Verdict {
        let args = cmd.args();
        let Some(i) = first_word(r, args, start) else {
            return if args[start.min(args.len())..]
                .iter()
                .any(|a| a == "-c" || a == "--call")
            {
                (Class::Unknown, "runs a shell string".into())
            } else {
                (Class::Local, "nothing to run".into())
            };
        };
        if args[start..i].iter().any(|a| a == "-c" || a == "--call") {
            return (Class::Unknown, "runs a shell string".into());
        }
        if is_script(&args[i]) {
            return script(&args[i]);
        }
        let mut inner = cmd.clone();
        inner.argv = args[i..].to_vec();
        // `cdk@2` → `cdk`; the `@` of a scope (`@org/cli`) stays
        if let Some(at) = inner.argv[0].rfind('@').filter(|&at| at > 0) {
            inner.argv[0].truncate(at);
        }
        let v = self.classify(&inner);
        (v.class, v.rule)
    }
}

/// An MCP tool by its name: `Read` when it says so, otherwise `Unknown`. A name is a hint, not a
/// proof, so nothing is called `Mutate` or `Destructive` here: use a `mcp:<server>/<tool>` guard.
pub fn classify_mcp_tool(tool: &str) -> Class {
    const READ: &[&str] = &[
        "ask", "check", "describe", "diff", "explain", "fetch", "find", "get", "inspect", "list",
        "logs", "lookup", "pitfalls", "preview", "read", "resolve", "search", "show", "stat",
        "status", "topics", "validate", "verify", "view",
    ];
    const WRITE: &[&str] = &[
        "add", "call", "cancel", "close", "commit", "create", "edit", "exec", "execute", "insert",
        "invoke", "kill", "merge", "move", "patch", "post", "push", "put", "rename", "replace",
        "run", "send", "set", "start", "stop", "trigger", "update", "upload", "upsert", "write",
    ];
    // even after a read verb: `find_and_delete`
    const HARD: &[&str] = &[
        "apply",
        "delete",
        "deploy",
        "destroy",
        "drop",
        "exec",
        "execute",
        "kill",
        "purge",
        "remove",
        "restart",
        "terminate",
        "truncate",
        "update",
        "wipe",
        "write",
    ];
    let w = words(tool);
    let any = |list: &[&str]| w.iter().any(|x| list.contains(&x.as_str()));
    let read_first = w.first().is_some_and(|x| READ.contains(&x.as_str()));
    // `get_merge_request` reads; `pods_list` reads; `github_merge_get` is anyone's guess
    if (read_first && !any(HARD)) || (any(READ) && !any(WRITE) && !any(RISKY)) {
        Class::Read
    } else {
        Class::Unknown
    }
}

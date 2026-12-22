//! Shell normalisation (docs/v2/ARCHITECTURE.md §7.2, E4-01).
//!
//! Turns one command line as an agent would run it into the simple commands that would actually
//! execute, so each can be classified on its own:
//!
//! - lists and pipelines: `;` `&&` `||` `|` `&` and newlines;
//! - command substitution `$(…)` and backticks — the inner commands are evaluated too;
//! - subshells `( … )` and groups `{ …; }`;
//! - wrappers: `sudo`, `doas`, `env X=Y`, `nohup`, `time`, `nice`, `ionice`, `timeout`, `stdbuf`,
//!   `exec`, `command`, `builtin`, `watch`, `xargs`;
//! - nested shells: `bash -c '…'`, `sh -c`, `zsh -c`, …;
//! - remote and in-container commands: `ssh host 'cmd'` (host is recorded for the environment
//!   detector), `kubectl exec … -- cmd`, `docker exec ctr cmd`;
//! - stdin that matters for SQL: heredocs, here-strings and `echo … |` pipes.
//!
//! It never fails: anything it cannot understand sets `unknown`, and the engine treats unknown
//! input in production as `ask`.

const MAX_DEPTH: usize = 8;

/// One command that would run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimpleCommand {
    /// Program and arguments after unwrapping (`argv[0]` keeps its path; see [`Self::program`]).
    pub argv: Vec<String>,
    /// `VAR=value` assignments in front of the command or passed through `env`.
    pub env: Vec<(String, String)>,
    /// Wrappers that were peeled off, outermost first (`sudo`, `nohup`, `bash -c`, …).
    pub wrappers: Vec<String>,
    /// Remote host when run through `ssh`.
    pub host: Option<String>,
    /// Container or pod when run through `kubectl exec` / `docker exec`.
    pub container: Option<String>,
    /// Text fed on stdin (heredoc, here-string, `echo … |`).
    pub stdin: Option<String>,
    /// Files written through redirection (`>`, `>>`, `&>`, `tee`).
    pub writes: Vec<String>,
}

impl SimpleCommand {
    /// Base name of the program: `/usr/bin/kubectl` → `kubectl`.
    pub fn program(&self) -> &str {
        self.argv
            .first()
            .map(|p| p.rsplit('/').next().unwrap_or(p))
            .unwrap_or("")
    }

    /// Arguments after the program.
    pub fn args(&self) -> &[String] {
        self.argv.get(1..).unwrap_or(&[])
    }

    /// The normalized command line guards match against: program base name and arguments,
    /// arguments with spaces in single quotes.
    pub fn line(&self) -> String {
        let mut parts = vec![self.program().to_string()];
        for a in self.args() {
            if a.is_empty() || a.contains(char::is_whitespace) {
                parts.push(format!("'{}'", a.replace('\'', "'\\''")));
            } else {
                parts.push(a.clone());
            }
        }
        parts.join(" ")
    }
}

/// The result of normalising one command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Normalized {
    pub commands: Vec<SimpleCommand>,
    /// Something could not be parsed (unbalanced quotes, depth limit, interactive shells…).
    pub unknown: bool,
    /// Why `unknown` was set.
    pub notes: Vec<String>,
}

/// Normalises a command line. Never panics.
pub fn normalize(input: &str) -> Normalized {
    let mut out = Normalized::default();
    parse_script(input, 0, &Context::default(), &mut out);
    out
}

#[derive(Clone, Default)]
struct Context {
    wrappers: Vec<String>,
    host: Option<String>,
    container: Option<String>,
    env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Op(&'static str),
    /// `<<DELIM` (body attached later) or `<<<word`.
    Stdin(String),
    /// `>file`, `>>file`, `&>file`, `2>file`.
    Write(String),
}

fn note(out: &mut Normalized, msg: impl Into<String>) {
    out.unknown = true;
    out.notes.push(msg.into());
}

fn parse_script(input: &str, depth: usize, ctx: &Context, out: &mut Normalized) {
    if depth > MAX_DEPTH {
        note(out, "nesting is too deep");
        return;
    }
    let toks = tokenize(input, depth, ctx, out);
    // split into pipelines by list operators, then into commands by `|`
    let mut pipeline: Vec<Vec<Tok>> = vec![vec![]];
    let flush = |pipeline: &mut Vec<Vec<Tok>>, out: &mut Normalized| {
        let mut prev_stdin: Option<String> = None;
        for words in pipeline.drain(..) {
            if words.is_empty() {
                continue;
            }
            let produced = command_from_tokens(words, prev_stdin.take(), depth, ctx, out);
            if let Some(cmd) = produced {
                if matches!(cmd.program(), "echo" | "printf" | "cat") && cmd.stdin.is_none() {
                    prev_stdin = Some(
                        cmd.args()
                            .iter()
                            .filter(|a| !a.starts_with('-'))
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                } else if cmd.program() == "cat" {
                    prev_stdin = cmd.stdin.clone();
                }
            }
        }
        pipeline.push(vec![]);
    };
    for t in toks {
        match t {
            Tok::Op("|") => pipeline.push(vec![]),
            Tok::Op(_) => flush(&mut pipeline, out),
            other => pipeline.last_mut().expect("never empty").push(other),
        }
    }
    flush(&mut pipeline, out);
}

/// Builds one simple command (after unwrapping) and pushes it, plus any inner commands.
fn command_from_tokens(
    toks: Vec<Tok>,
    piped_stdin: Option<String>,
    depth: usize,
    ctx: &Context,
    out: &mut Normalized,
) -> Option<SimpleCommand> {
    let mut words = Vec::new();
    let mut stdin = piped_stdin;
    let mut writes = Vec::new();
    for t in toks {
        match t {
            Tok::Word(w) => words.push(w),
            Tok::Stdin(s) => stdin = Some(s),
            Tok::Write(f) => writes.push(f),
            Tok::Op(_) => {}
        }
    }
    let mut cmd = SimpleCommand {
        argv: Vec::new(),
        env: ctx.env.clone(),
        wrappers: ctx.wrappers.clone(),
        host: ctx.host.clone(),
        container: ctx.container.clone(),
        stdin,
        writes,
    };
    let mut i = 0;
    // leading assignments
    while i < words.len() && is_assignment(&words[i]) {
        let (k, v) = words[i].split_once('=').unwrap();
        cmd.env.push((k.to_string(), v.to_string()));
        i += 1;
    }
    let mut rest: Vec<String> = words[i..].to_vec();
    while let Some(first) = rest.first() {
        let prog = first.rsplit('/').next().unwrap_or(first).to_string();
        match prog.as_str() {
            "sudo" | "doas" => {
                cmd.wrappers.push(prog.clone());
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    let f = rest[j].as_str();
                    if f == "--" {
                        j += 1;
                        break;
                    }
                    if matches!(f, "-s" | "-i" | "--shell" | "--login") && j + 1 >= rest.len() {
                        note(out, format!("interactive {prog} shell"));
                    }
                    let takes = matches!(
                        f,
                        "-u" | "-g"
                            | "-h"
                            | "-p"
                            | "-C"
                            | "-U"
                            | "-D"
                            | "-r"
                            | "-t"
                            | "--user"
                            | "--group"
                    );
                    j += if takes { 2 } else { 1 };
                }
                rest.drain(..j.min(rest.len()));
            }
            "env" => {
                cmd.wrappers.push("env".into());
                let mut j = 1;
                while j < rest.len() {
                    let w = rest[j].as_str();
                    if w == "-u" || w == "--unset" || w == "-C" || w == "--chdir" || w == "-S" {
                        j += 2;
                    } else if w.starts_with('-') {
                        j += 1;
                    } else if is_assignment(w) {
                        let (k, v) = w.split_once('=').unwrap();
                        cmd.env.push((k.to_string(), v.to_string()));
                        j += 1;
                    } else {
                        break;
                    }
                }
                rest.drain(..j.min(rest.len()));
            }
            "nohup" | "exec" | "command" | "builtin" | "time" | "stdbuf" | "nice" | "ionice"
            | "chrt" | "setsid" | "unbuffer" => {
                cmd.wrappers.push(prog.clone());
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    let takes = matches!(
                        (prog.as_str(), rest[j].as_str()),
                        ("nice", "-n")
                            | ("ionice", "-c" | "-n" | "-p")
                            | ("stdbuf", "-i" | "-o" | "-e")
                    );
                    j += if takes { 2 } else { 1 };
                }
                if prog == "chrt" && j < rest.len() {
                    j += 1; // priority
                }
                rest.drain(..j.min(rest.len()));
            }
            "timeout" => {
                cmd.wrappers.push("timeout".into());
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    j += if matches!(rest[j].as_str(), "-s" | "-k" | "--signal" | "--kill-after") {
                        2
                    } else {
                        1
                    };
                }
                j += 1; // duration
                rest.drain(..j.min(rest.len()));
            }
            "watch" => {
                cmd.wrappers.push("watch".into());
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    j += if matches!(
                        rest[j].as_str(),
                        "-n" | "--interval" | "-d" | "--differences"
                    ) && rest[j] != "-d"
                    {
                        2
                    } else {
                        1
                    };
                }
                let script = rest[j.min(rest.len())..].join(" ");
                let mut inner = ctx.clone();
                inner.wrappers = cmd.wrappers.clone();
                inner.env = cmd.env.clone();
                parse_script(&script, depth + 1, &inner, out);
                return None;
            }
            "xargs" => {
                cmd.wrappers.push("xargs".into());
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    let f = rest[j].as_str();
                    let takes = matches!(
                        f,
                        "-I" | "-n"
                            | "-P"
                            | "-L"
                            | "-d"
                            | "-E"
                            | "-s"
                            | "-a"
                            | "--max-args"
                            | "--max-procs"
                            | "--delimiter"
                            | "--arg-file"
                    );
                    j += if takes { 2 } else { 1 };
                }
                if j >= rest.len() {
                    rest = vec!["echo".into()]; // xargs with no command runs echo
                } else {
                    rest.drain(..j);
                }
            }
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "ash" | "fish" => {
                let c_at = rest
                    .iter()
                    .skip(1)
                    .position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'));
                match c_at {
                    Some(p) if p + 2 < rest.len() || p + 2 == rest.len() => {
                        let script = rest.get(p + 2).cloned().unwrap_or_default();
                        let mut inner = ctx.clone();
                        inner.wrappers = cmd.wrappers.clone();
                        inner.wrappers.push(format!("{prog} -c"));
                        inner.env = cmd.env.clone();
                        if script.is_empty() {
                            note(out, format!("{prog} -c without a script"));
                        }
                        parse_script(&script, depth + 1, &inner, out);
                        return None;
                    }
                    _ => {
                        if rest.len() == 1 && cmd.stdin.is_none() {
                            note(out, format!("interactive {prog}"));
                        } else if let Some(body) = cmd.stdin.clone().filter(|_| rest.len() == 1) {
                            let mut inner = ctx.clone();
                            inner.wrappers = cmd.wrappers.clone();
                            inner.wrappers.push(format!("{prog} <<"));
                            parse_script(&body, depth + 1, &inner, out);
                            return None;
                        }
                        break; // `bash script.sh`: the script itself is opaque
                    }
                }
            }
            "ssh" => {
                let mut j = 1;
                while j < rest.len() && rest[j].starts_with('-') {
                    let f = rest[j].as_str();
                    let takes = f.len() == 2 && "pilOoFJLRDbcEemQSWwB".contains(&f[1..]);
                    j += if takes { 2 } else { 1 };
                }
                let Some(host) = rest.get(j).cloned() else {
                    break;
                };
                let host = host.rsplit('@').next().unwrap_or(&host).to_string();
                let script = rest[j + 1..].join(" ");
                if script.trim().is_empty() && cmd.stdin.is_none() {
                    cmd.host = Some(host);
                    break; // interactive login: keep `ssh host` itself
                }
                let mut inner = ctx.clone();
                inner.wrappers = cmd.wrappers.clone();
                inner.wrappers.push("ssh".into());
                inner.host = Some(host);
                inner.env = cmd.env.clone();
                let body = if script.trim().is_empty() {
                    cmd.stdin.clone().unwrap_or_default()
                } else {
                    script
                };
                parse_script(&body, depth + 1, &inner, out);
                return None;
            }
            "kubectl" | "oc" | "docker" | "podman" | "nerdctl" => {
                if let Some((container, inner_argv)) = split_exec(&prog, &rest) {
                    // the exec itself is a command (classified as exec), and so is what runs inside
                    let mut outer = cmd.clone();
                    outer.argv = rest.clone();
                    outer.argv.truncate(rest.len() - inner_argv.len());
                    if outer.argv.last().is_some_and(|a| a == "--") {
                        outer.argv.pop();
                    }
                    out.commands.push(outer);
                    if !inner_argv.is_empty() {
                        let mut inner = ctx.clone();
                        inner.wrappers = cmd.wrappers.clone();
                        inner.wrappers.push(format!("{prog} exec"));
                        inner.container = Some(container);
                        inner.env = cmd.env.clone();
                        parse_script(&join_words(&inner_argv), depth + 1, &inner, out);
                    }
                    return None;
                }
                break;
            }
            _ => break,
        }
        // assignments may follow `sudo`/`env` (e.g. `sudo FOO=1 cmd`)
        while rest.first().is_some_and(|w| is_assignment(w)) {
            let w = rest.remove(0);
            let (k, v) = w.split_once('=').unwrap();
            cmd.env.push((k.to_string(), v.to_string()));
        }
    }
    if rest.is_empty() {
        if !cmd.env.is_empty() || !cmd.wrappers.is_empty() {
            // bare assignment or wrapper with nothing to run: harmless, but say so if a wrapper lost its command
            if !cmd.wrappers.is_empty() && !out.unknown {
                note(
                    out,
                    format!("`{}` without a command", cmd.wrappers.join(" ")),
                );
            }
        }
        return None;
    }
    // `tee file` writes too
    if rest[0].rsplit('/').next() == Some("tee") {
        cmd.writes
            .extend(rest[1..].iter().filter(|a| !a.starts_with('-')).cloned());
    }
    cmd.argv = rest;
    out.commands.push(cmd.clone());
    Some(cmd)
}

/// For `kubectl … exec POD -- cmd` and `docker exec [opts] CTR cmd`: (container, inner argv).
fn split_exec(prog: &str, argv: &[String]) -> Option<(String, Vec<String>)> {
    let pos = argv.iter().position(|a| a == "exec")?;
    match prog {
        "kubectl" | "oc" => {
            let dd = argv.iter().position(|a| a == "--");
            let target = argv[pos + 1..dd.unwrap_or(argv.len())]
                .iter()
                .scan(false, |skip, a| {
                    if *skip {
                        *skip = false;
                        return Some(None);
                    }
                    if matches!(
                        a.as_str(),
                        "-n" | "--namespace"
                            | "-c"
                            | "--container"
                            | "--context"
                            | "-f"
                            | "--filename"
                    ) {
                        *skip = true;
                        return Some(None);
                    }
                    Some(if a.starts_with('-') {
                        None
                    } else {
                        Some(a.clone())
                    })
                })
                .flatten()
                .next()
                .unwrap_or_default();
            let inner = dd.map(|d| argv[d + 1..].to_vec()).unwrap_or_default();
            Some((target, inner))
        }
        _ => {
            let mut j = pos + 1;
            while j < argv.len() && argv[j].starts_with('-') {
                let takes = matches!(
                    argv[j].as_str(),
                    "-e" | "--env" | "-u" | "--user" | "-w" | "--workdir" | "--env-file"
                );
                j += if takes { 2 } else { 1 };
            }
            let ctr = argv.get(j)?.clone();
            Some((ctr, argv[j + 1..].to_vec()))
        }
    }
}

fn is_assignment(w: &str) -> bool {
    match w.split_once('=') {
        Some((k, _)) => {
            !k.is_empty()
                && k.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

fn join_words(words: &[String]) -> String {
    words
        .iter()
        .map(|w| {
            if w.is_empty() || w.contains(|c: char| c.is_whitespace() || "'\"$`;&|<>()".contains(c))
            {
                format!("'{}'", w.replace('\'', "'\\''"))
            } else {
                w.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a script into words and operators, expanding nothing except command substitutions,
/// whose inner commands are parsed into `out` right away.
fn tokenize(input: &str, depth: usize, ctx: &Context, out: &mut Normalized) -> Vec<Tok> {
    let chars: Vec<char> = input.chars().collect();
    let mut toks = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut pending_heredocs: Vec<(usize, String, bool)> = Vec::new(); // (token index, delimiter, strip tabs)
    let mut i = 0;
    let push_word = |toks: &mut Vec<Tok>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            toks.push(Tok::Word(std::mem::take(word)));
            *in_word = false;
        }
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                if i + 1 < chars.len() {
                    if chars[i + 1] != '\n' {
                        word.push(chars[i + 1]);
                        in_word = true;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            '\'' => {
                in_word = true;
                match chars[i + 1..].iter().position(|&x| x == '\'') {
                    Some(end) => {
                        word.extend(&chars[i + 1..i + 1 + end]);
                        i += end + 2;
                    }
                    None => {
                        note(out, "unbalanced single quote");
                        word.extend(&chars[i + 1..]);
                        i = chars.len();
                    }
                }
                continue;
            }
            '"' => {
                in_word = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    match chars[i] {
                        '"' => {
                            closed = true;
                            i += 1;
                            break;
                        }
                        '\\' if i + 1 < chars.len() && "\"\\$`\n".contains(chars[i + 1]) => {
                            if chars[i + 1] != '\n' {
                                word.push(chars[i + 1]);
                            }
                            i += 2;
                        }
                        '$' if chars.get(i + 1) == Some(&'(') && chars.get(i + 2) != Some(&'(') => {
                            let (inner, next) = take_balanced(&chars, i + 2, out);
                            parse_script(&inner, depth + 1, ctx, out);
                            word.push_str("$(…)");
                            i = next;
                        }
                        '`' => {
                            let (inner, next) = take_backtick(&chars, i + 1, out);
                            parse_script(&inner, depth + 1, ctx, out);
                            word.push_str("$(…)");
                            i = next;
                        }
                        x => {
                            word.push(x);
                            i += 1;
                        }
                    }
                }
                if !closed {
                    note(out, "unbalanced double quote");
                }
                continue;
            }
            '$' if chars.get(i + 1) == Some(&'(') && chars.get(i + 2) != Some(&'(') => {
                let (inner, next) = take_balanced(&chars, i + 2, out);
                parse_script(&inner, depth + 1, ctx, out);
                word.push_str("$(…)");
                in_word = true;
                i = next;
                continue;
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                // arithmetic $(( … )): opaque but harmless
                let (inner, next) = take_balanced(&chars, i + 2, out);
                word.push_str(&format!("$({inner})"));
                in_word = true;
                i = next;
                continue;
            }
            '`' => {
                let (inner, next) = take_backtick(&chars, i + 1, out);
                parse_script(&inner, depth + 1, ctx, out);
                word.push_str("$(…)");
                in_word = true;
                i = next;
                continue;
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            ' ' | '\t' => {
                push_word(&mut toks, &mut word, &mut in_word);
                i += 1;
                continue;
            }
            '\n' => {
                push_word(&mut toks, &mut word, &mut in_word);
                // heredoc bodies start on the next line
                i += 1;
                for (idx, delim, strip) in pending_heredocs.drain(..) {
                    let mut body = String::new();
                    let mut found = false;
                    while i < chars.len() {
                        let end = chars[i..]
                            .iter()
                            .position(|&x| x == '\n')
                            .map(|p| i + p)
                            .unwrap_or(chars.len());
                        let line: String = chars[i..end].iter().collect();
                        i = (end + 1).min(chars.len().max(end + 1));
                        let check = if strip {
                            line.trim_start_matches('\t')
                        } else {
                            line.as_str()
                        };
                        if check == delim {
                            found = true;
                            break;
                        }
                        body.push_str(check);
                        body.push('\n');
                    }
                    if !found {
                        note(out, format!("heredoc `{delim}` is not closed"));
                    }
                    if let Some(Tok::Stdin(s)) = toks.get_mut(idx) {
                        *s = body;
                    }
                }
                toks.push(Tok::Op(";"));
                continue;
            }
            ';' | '&' | '|' => {
                push_word(&mut toks, &mut word, &mut in_word);
                let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
                if two == "&&" || two == "||" {
                    toks.push(Tok::Op(if two == "&&" { "&&" } else { "||" }));
                    i += 2;
                } else if two == "&>" {
                    i += 2;
                    if chars.get(i) == Some(&'>') {
                        i += 1;
                    }
                    let (target, next) = read_target(&chars, i);
                    toks.push(Tok::Write(target));
                    i = next;
                } else if two == "|&" {
                    toks.push(Tok::Op("|"));
                    i += 2;
                } else if two == ";;" {
                    toks.push(Tok::Op(";"));
                    i += 2;
                } else {
                    toks.push(Tok::Op(match c {
                        ';' => ";",
                        '&' => "&",
                        _ => "|",
                    }));
                    i += 1;
                }
                continue;
            }
            '(' | ')' => {
                // subshells and groups only change scope; their commands run all the same
                push_word(&mut toks, &mut word, &mut in_word);
                toks.push(Tok::Op(";"));
                i += 1;
                continue;
            }
            '{' | '}'
                if !in_word
                    && chars
                        .get(i + 1)
                        .is_none_or(|n| n.is_whitespace() || *n == ';') =>
            {
                toks.push(Tok::Op(";"));
                i += 1;
                continue;
            }
            '>' | '<' => {
                // fd prefix like `2>` belongs to the redirection
                if in_word && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                push_word(&mut toks, &mut word, &mut in_word);
                if c == '<' && chars.get(i + 1) == Some(&'<') {
                    if chars.get(i + 2) == Some(&'<') {
                        // here-string
                        let (w, next) = read_word(&chars, skip_ws(&chars, i + 3), out);
                        toks.push(Tok::Stdin(w));
                        i = next;
                    } else {
                        let strip = chars.get(i + 2) == Some(&'-');
                        let start = skip_ws(&chars, i + if strip { 3 } else { 2 });
                        let (delim, next) = read_word(&chars, start, out);
                        pending_heredocs.push((toks.len(), delim, strip));
                        toks.push(Tok::Stdin(String::new()));
                        i = next;
                    }
                    continue;
                }
                if c == '<' && chars.get(i + 1) == Some(&'(') {
                    // process substitution <( … )
                    let (inner, next) = take_balanced(&chars, i + 2, out);
                    parse_script(&inner, depth + 1, ctx, out);
                    i = next;
                    continue;
                }
                let mut j = i + 1;
                if c == '>' && chars.get(j) == Some(&'>') {
                    j += 1;
                }
                if chars.get(j) == Some(&'&') {
                    // 2>&1, >&2: fd duplication, not a file
                    j += 1;
                    while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '-') {
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                if c == '>' && chars.get(j) == Some(&'(') {
                    let (inner, next) = take_balanced(&chars, j + 1, out);
                    parse_script(&inner, depth + 1, ctx, out);
                    i = next;
                    continue;
                }
                let (target, next) = read_target(&chars, j);
                if c == '>' {
                    toks.push(Tok::Write(target));
                }
                i = next;
                continue;
            }
            _ => {
                word.push(c);
                in_word = true;
                i += 1;
            }
        }
    }
    push_word(&mut toks, &mut word, &mut in_word);
    for (_, delim, _) in pending_heredocs {
        note(out, format!("heredoc `{delim}` has no body"));
    }
    toks
}

fn skip_ws(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
        i += 1;
    }
    i
}

/// Reads one shell word starting at `i` (quotes removed), returns it and the next index.
fn read_word(chars: &[char], mut i: usize, out: &mut Normalized) -> (String, usize) {
    let mut w = String::new();
    while i < chars.len() && !chars[i].is_whitespace() && !";&|<>()".contains(chars[i]) {
        match chars[i] {
            q @ ('\'' | '"') => match chars[i + 1..].iter().position(|&x| x == q) {
                Some(end) => {
                    w.extend(&chars[i + 1..i + 1 + end]);
                    i += end + 2;
                }
                None => {
                    note(out, "unbalanced quote");
                    w.extend(&chars[i + 1..]);
                    i = chars.len();
                }
            },
            '\\' if i + 1 < chars.len() => {
                w.push(chars[i + 1]);
                i += 2;
            }
            x => {
                w.push(x);
                i += 1;
            }
        }
    }
    (w, i)
}

fn read_target(chars: &[char], i: usize) -> (String, usize) {
    let mut scratch = Normalized::default();
    read_word(chars, skip_ws(chars, i), &mut scratch)
}

/// Text inside `$(` … `)` starting at `start` (just after the paren); returns (inner, index after `)`).
fn take_balanced(chars: &[char], start: usize, out: &mut Normalized) -> (String, usize) {
    let mut depth = 1;
    let mut i = start;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => i += 1,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return (chars[start..i].iter().collect(), i + 1);
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
    note(out, "unbalanced $( … )");
    (
        chars[start.min(chars.len())..].iter().collect(),
        chars.len(),
    )
}

fn take_backtick(chars: &[char], start: usize, out: &mut Normalized) -> (String, usize) {
    let mut inner = String::new();
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                inner.push(chars[i + 1]);
                i += 2;
            }
            '`' => return (inner, i + 1),
            c => {
                inner.push(c);
                i += 1;
            }
        }
    }
    note(out, "unbalanced backtick");
    (inner, chars.len())
}

#[cfg(test)]
mod tests;

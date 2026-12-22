//! Command classifier (docs/v2/ARCHITECTURE.md §7.2, E4-02).
//!
//! Knowledge about tools is data: `crates/aipk-guard/rules/*.yaml` (format in `rules/README.md`).
//! Code only walks the rules and runs a few argument analyzers that cannot be expressed as a tree:
//! SQL statements, path arguments of file utilities, and curl's HTTP method.

use crate::shell::{normalize, SimpleCommand};
use include_dir::{include_dir, Dir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod runner;

pub use runner::classify_mcp_tool;

static BUILTIN: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/rules");

/// What running a command does. Ordered from harmless to worst; `Unknown` sits between
/// `Local` and `Mutate`, so "strictest" over several commands keeps an unknown visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    /// Reads only.
    Read,
    /// Changes only the user's own machine or checkout (D-017).
    Local,
    /// Rules could not decide.
    Unknown,
    /// Changes shared state.
    Mutate,
    /// Deletes data or takes a system down; hard to undo.
    Destructive,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Local => "local",
            Class::Unknown => "unknown",
            Class::Mutate => "mutate",
            Class::Destructive => "destructive",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Node {
    Class(Class),
    Map(BTreeMap<String, Node>),
}

impl Default for Node {
    fn default() -> Self {
        Node::Map(BTreeMap::new())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    #[serde(default)]
    path: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    all: Vec<String>,
    class: Class,
    #[serde(default)]
    why: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlConfig {
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    file_flags: Vec<String>,
    #[serde(default)]
    stdin: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Analyzer {
    Paths,
    Curl,
    /// Programs that run something else (`make`, `npx`, `python x.py`): see [`runner`].
    Runner,
}

/// Rules for one family of tools (one entry of a rules file).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRules {
    tools: Vec<String>,
    #[serde(default)]
    value_flags: Vec<String>,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    bare: Option<Class>,
    #[serde(default)]
    default: Option<Class>,
    #[serde(default)]
    overrides: Vec<Override>,
    #[serde(default)]
    tree: Node,
    #[serde(default)]
    verbs: BTreeMap<Class, Vec<String>>,
    #[serde(default)]
    sql: Option<SqlConfig>,
    #[serde(default)]
    analyzer: Option<Analyzer>,
}

/// All loaded rules, by program name.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    families: Vec<ToolRules>,
    by_tool: BTreeMap<String, usize>,
}

/// The verdict for one simple command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Classified {
    pub class: Class,
    /// Which rule decided, for the trace: `kubectl rollout restart → mutate`.
    pub rule: String,
}

/// The verdict for a whole command line.
#[derive(Debug, Clone)]
pub struct LineVerdict {
    /// Strictest class over all commands (`Unknown` at least, if the line could not be parsed).
    pub class: Class,
    pub commands: Vec<(SimpleCommand, Classified)>,
    pub notes: Vec<String>,
}

impl Rules {
    /// The rules shipped with aipk.
    pub fn builtin() -> anyhow::Result<Rules> {
        let mut r = Rules::default();
        let mut files: Vec<_> = BUILTIN
            .files()
            .filter(|f| f.path().extension().is_some_and(|e| e == "yaml"))
            .collect();
        files.sort_by_key(|f| f.path());
        for f in files {
            let text = f
                .contents_utf8()
                .ok_or_else(|| anyhow::anyhow!("{} is not UTF-8", f.path().display()))?;
            r.extend(text)
                .map_err(|e| anyhow::anyhow!("rules/{}: {e}", f.path().display()))?;
        }
        Ok(r)
    }

    /// Adds rules from YAML (one family or a list). For a tool that already has rules, the new
    /// overrides go first, trees are merged with the new side winning, and flags are added.
    pub fn extend(&mut self, yaml: &str) -> anyhow::Result<()> {
        // parse through Value so that errors name the field instead of "no variant matched"
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml)?;
        let list: Vec<ToolRules> = match value {
            serde_yaml_ng::Value::Sequence(_) => serde_yaml_ng::from_value(value)?,
            other => vec![serde_yaml_ng::from_value(other)?],
        };
        for fam in list {
            if fam.tools.is_empty() {
                anyhow::bail!("a rules entry has no `tools`");
            }
            match fam.tools.iter().find_map(|t| self.by_tool.get(t).copied()) {
                Some(i) => {
                    let old = &mut self.families[i];
                    let mut overrides = fam.overrides;
                    overrides.append(&mut old.overrides);
                    old.overrides = overrides;
                    old.value_flags.extend(fam.value_flags);
                    merge_node(&mut old.tree, fam.tree);
                    for (k, v) in fam.verbs {
                        old.verbs.entry(k).or_default().extend(v);
                    }
                    old.bare = fam.bare.or(old.bare);
                    old.default = fam.default.or(old.default);
                    old.sql = fam.sql.or(old.sql.take());
                    old.analyzer = fam.analyzer.or(old.analyzer);
                    for t in fam.tools {
                        self.by_tool.insert(t, i);
                    }
                }
                None => {
                    let i = self.families.len();
                    for t in &fam.tools {
                        self.by_tool.insert(t.clone(), i);
                    }
                    self.families.push(fam);
                }
            }
        }
        Ok(())
    }

    /// Classifies a whole command line.
    pub fn classify_line(&self, line: &str) -> LineVerdict {
        let n = normalize(line);
        let commands: Vec<(SimpleCommand, Classified)> = n
            .commands
            .into_iter()
            .map(|c| {
                let v = self.classify(&c);
                (c, v)
            })
            .collect();
        let mut class = commands
            .iter()
            .map(|(_, v)| v.class)
            .max()
            .unwrap_or(Class::Read);
        if n.unknown {
            class = class.max(Class::Unknown);
        }
        LineVerdict {
            class,
            commands,
            notes: n.notes,
        }
    }

    /// Whether there are rules for this program (`kubectl`, `psql`…): used to tell commands from
    /// prose in plans (E3-03).
    pub fn knows(&self, program: &str) -> bool {
        self.by_tool.contains_key(program)
    }

    /// Classifies one simple command.
    pub fn classify(&self, cmd: &SimpleCommand) -> Classified {
        let prog = cmd.program();
        let family = self.by_tool.get(prog).copied();
        let is_runner = family.is_some_and(|i| self.families[i].analyzer == Some(Analyzer::Runner));
        let mut v = match family {
            Some(i) if is_runner => self.classify_runner(&self.families[i], prog, cmd),
            Some(i) => classify_with(&self.families[i], prog, cmd),
            None => Classified {
                class: Class::Unknown,
                rule: format!("{prog}: no rules"),
            },
        };
        for w in &cmd.writes {
            let c = path_class(w);
            if c > v.class {
                v = Classified {
                    class: c,
                    rule: format!("{prog}: writes {w}"),
                };
            }
        }
        // a runner's target is unknown only in what it does, not in where: elsewhere it is not local
        if (v.class == Class::Local || (is_runner && v.class == Class::Unknown))
            && (cmd.host.is_some() || cmd.container.is_some())
        {
            let place = cmd
                .host
                .as_deref()
                .or(cmd.container.as_deref())
                .unwrap_or("");
            v = Classified {
                class: Class::Mutate,
                rule: format!("{} (on {place}, not local)", v.rule),
            };
        }
        v
    }
}

fn merge_node(old: &mut Node, new: Node) {
    match (old, new) {
        (Node::Map(a), Node::Map(b)) => {
            for (k, v) in b {
                match a.get_mut(&k) {
                    Some(slot) => merge_node(slot, v),
                    None => {
                        a.insert(k, v);
                    }
                }
            }
        }
        (slot, new) => *slot = new,
    }
}

/// Positional arguments: skips flags and the values of `value_flags`; stops at `--`.
fn positionals(r: &ToolRules, args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            if !a.contains('=') && r.value_flags.iter().any(|f| f == a) {
                i += 1;
            }
        } else {
            out.push(if r.case_insensitive {
                a.to_lowercase()
            } else {
                a.clone()
            });
        }
        i += 1;
    }
    out
}

fn glob(pattern: &str, s: &str) -> bool {
    // only `*`, enough for flags and verbs
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == s;
    }
    let mut rest = s;
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(p) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(p);
        } else {
            match rest.find(p) {
                Some(at) => rest = &rest[at + p.len()..],
                None => return false,
            }
        }
    }
    true
}

fn key_matches(key: &str, word: &str) -> bool {
    key.split('|').any(|k| k == word)
}

fn classify_with(r: &ToolRules, prog: &str, cmd: &SimpleCommand) -> Classified {
    let args = cmd.args();
    let pos = positionals(r, args);
    let norm_args: Vec<String> = if r.case_insensitive {
        args.iter().map(|a| a.to_lowercase()).collect()
    } else {
        args.to_vec()
    };
    let done = |class: Class, why: String| Classified {
        class,
        rule: format!("{prog}: {why}"),
    };

    for o in &r.overrides {
        let path_ok =
            o.path.len() <= pos.len() && o.path.iter().zip(&pos).all(|(p, w)| p == "*" || p == w);
        let any_ok =
            o.args.is_empty() || norm_args.iter().any(|a| o.args.iter().any(|p| glob(p, a)));
        let all_ok = o.all.iter().all(|p| norm_args.iter().any(|a| glob(p, a)));
        if path_ok
            && any_ok
            && all_ok
            && !(o.args.is_empty() && o.all.is_empty() && o.path.is_empty())
        {
            let why = if o.why.is_empty() {
                "override".to_string()
            } else {
                o.why.clone()
            };
            return done(
                o.class,
                format!("{} → {} ({why})", o.path.join(" "), o.class.as_str())
                    .trim_start()
                    .to_string(),
            );
        }
    }

    if let Some(sql) = &r.sql {
        return match sql_text(sql, args, cmd) {
            SqlSource::Text(text) => {
                let (class, why) = classify_sql(&text);
                done(class, format!("SQL {why} → {}", class.as_str()))
            }
            SqlSource::File(f) => done(
                Class::Unknown,
                format!("SQL from file {f} cannot be checked"),
            ),
            SqlSource::None => done(Class::Unknown, "interactive session".into()),
        };
    }

    if let Some(a) = r.analyzer {
        let (class, why) = match a {
            Analyzer::Paths => analyze_paths(prog, args),
            Analyzer::Curl => analyze_curl(args),
            // handled in `Rules::classify`, which can look up the inner program
            Analyzer::Runner => (Class::Unknown, "runner".into()),
        };
        return done(class, format!("{why} → {}", class.as_str()));
    }

    if pos.is_empty() {
        let c = r.bare.or(r.default).unwrap_or(Class::Unknown);
        return done(c, format!("no subcommand → {}", c.as_str()));
    }

    // tree
    let mut node = &r.tree;
    let mut walked: Vec<&str> = Vec::new();
    let mut found: Option<Class> = None;
    for w in &pos {
        let Node::Map(m) = node else { break };
        match m
            .iter()
            .find(|(k, _)| k.as_str() != "_" && key_matches(k, w))
        {
            Some((_, next)) => {
                walked.push(w);
                node = next;
                if let Node::Class(c) = next {
                    found = Some(*c);
                    break;
                }
            }
            None => break,
        }
    }
    if found.is_none() && !walked.is_empty() {
        if let Node::Map(m) = node {
            found = m.get("_").and_then(|n| {
                if let Node::Class(c) = n {
                    Some(*c)
                } else {
                    None
                }
            });
        }
    }
    if let Some(c) = found {
        return done(c, format!("{} → {}", walked.join(" "), c.as_str()));
    }

    // verbs: first positional matching any pattern
    for w in &pos {
        for (class, pats) in &r.verbs {
            if pats.iter().any(|p| glob(p, w)) {
                return done(*class, format!("verb {w} → {}", class.as_str()));
            }
        }
    }

    let c = r.default.unwrap_or(Class::Unknown);
    done(c, format!("{} → {} (default)", pos[0], c.as_str()))
}

enum SqlSource {
    Text(String),
    File(String),
    None,
}

fn flag_value(flags: &[String], args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        for f in flags {
            if a == f {
                if let Some(v) = args.get(i + 1) {
                    out.push(v.clone());
                }
            } else if let Some(v) = a.strip_prefix(&format!("{f}=")) {
                out.push(v.to_string());
            } else if f.len() == 2
                && !f.starts_with("--")
                && a.starts_with(f.as_str())
                && a.len() > 2
                && !a.starts_with("--")
            {
                out.push(a[2..].to_string()); // -cSELECT…
            }
        }
        i += 1;
    }
    out
}

fn sql_text(c: &SqlConfig, args: &[String], cmd: &SimpleCommand) -> SqlSource {
    if let Some(f) = flag_value(&c.file_flags, args).into_iter().next() {
        return SqlSource::File(f);
    }
    let mut parts = flag_value(&c.flags, args);
    if c.stdin {
        if let Some(s) = &cmd.stdin {
            parts.push(s.clone());
        }
    }
    if parts.is_empty() {
        SqlSource::None
    } else {
        SqlSource::Text(parts.join(";\n"))
    }
}

/// Splits SQL into statements (respects quotes, drops `--` and `/* */` comments).
fn sql_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' | '"' | '`' => {
                let end = chars[i + 1..]
                    .iter()
                    .position(|&x| x == c)
                    .map(|p| i + 1 + p)
                    .unwrap_or(chars.len() - 1);
                cur.push(' ');
                i = end + 1;
                continue;
            }
            '-' if chars.get(i + 1) == Some(&'-') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            ';' => out.push(std::mem::take(&mut cur)),
            '\n' if cur.trim_start().starts_with('\\') => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
        i += 1;
    }
    out.push(cur);
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Classifies SQL text: the strictest statement wins.
pub fn classify_sql(sql: &str) -> (Class, String) {
    let mut worst = (Class::Read, "empty".to_string());
    let stmts = sql_statements(sql);
    for s in &stmts {
        let (c, why) = classify_statement(s);
        if c > worst.0 || worst.1 == "empty" {
            worst = (c, why);
        }
    }
    worst
}

fn classify_statement(s: &str) -> (Class, String) {
    let upper = s.to_uppercase();
    let words: Vec<&str> = upper
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    let Some(first) = words.first().copied() else {
        return (Class::Read, "empty".into());
    };
    if let Some(meta) = s.strip_prefix('\\') {
        let cmd = meta.split_whitespace().next().unwrap_or("");
        return match cmd {
            "i" | "ir" | "include" | "copy" | "!" | "o" | "w" | "gexec" => {
                (Class::Unknown, format!("\\{cmd}"))
            }
            _ => (Class::Read, format!("\\{cmd}")),
        };
    }
    let c = match first {
        "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "TABLE" | "VALUES" | "BEGIN" | "START"
        | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "SET" | "RESET" | "USE"
        | "LISTEN" | "UNLISTEN" | "FETCH" | "DECLARE" | "CLOSE" | "PREPARE" | "DEALLOCATE"
        | "EXISTS" | "CHECK" | "LOCK" => {
            if first == "SELECT" && has("INTO") {
                Class::Mutate // SELECT … INTO new_table
            } else {
                Class::Read
            }
        }
        "EXPLAIN" => {
            if has("ANALYZE") || has("ANALYSE") {
                // EXPLAIN ANALYZE executes the statement
                let rest = words
                    .iter()
                    .skip_while(|w| {
                        !matches!(
                            **w,
                            "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "WITH"
                        )
                    })
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ");
                let (c, _) = classify_statement(&rest);
                return (c, format!("EXPLAIN ANALYZE ({})", c.as_str()));
            }
            Class::Read
        }
        "WITH" => {
            if has("DELETE") && !has("WHERE") {
                Class::Destructive
            } else if has("INSERT") || has("UPDATE") || has("DELETE") || has("MERGE") {
                Class::Mutate
            } else {
                Class::Read
            }
        }
        "COPY" => {
            if has("FROM") && !has("TO") {
                Class::Mutate
            } else {
                Class::Read
            }
        }
        "DELETE" => {
            if has("WHERE") {
                Class::Mutate
            } else {
                return (Class::Destructive, "DELETE without WHERE".into());
            }
        }
        "UPDATE" => {
            if has("WHERE") {
                Class::Mutate
            } else {
                return (Class::Destructive, "UPDATE without WHERE".into());
            }
        }
        "ALTER" => {
            if has("DROP") || has("DELETE") || has("TRUNCATE") || has("DETACH") {
                return (Class::Destructive, "ALTER … DROP".into());
            }
            Class::Mutate
        }
        "DROP" | "TRUNCATE" | "DETACH" | "PURGE" => Class::Destructive,
        "INSERT" | "UPSERT" | "REPLACE" | "MERGE" | "CREATE" | "GRANT" | "REVOKE" | "COMMENT"
        | "REFRESH" | "VACUUM" | "ANALYZE" | "ANALYSE" | "REINDEX" | "CLUSTER" | "OPTIMIZE"
        | "SYSTEM" | "KILL" | "RENAME" | "ATTACH" | "CALL" | "DO" | "EXECUTE" | "NOTIFY"
        | "SECURITY" | "IMPORT" | "LOAD" | "FLUSH" | "INSTALL" | "UNINSTALL" | "CHECKPOINT"
        | "DISCARD" | "REASSIGN" => Class::Mutate,
        _ => return (Class::Unknown, format!("{first} …")),
    };
    (c, first.to_string())
}

/// Where a path points: the user's own space (`local`) or the system (`mutate`).
fn path_class(p: &str) -> Class {
    if matches!(p, "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty")
        || p.starts_with("/dev/fd/")
    {
        return Class::Read;
    }
    if is_system_path(p) {
        Class::Mutate
    } else {
        Class::Local
    }
}

fn is_system_path(p: &str) -> bool {
    p.starts_with('/')
        && !p.starts_with("/tmp/")
        && p != "/tmp"
        && !p.starts_with("/var/tmp/")
        && !p.starts_with("/home/")
        && !p.starts_with("/Users/")
}

/// Paths that are catastrophic to delete recursively.
fn is_root_like(p: &str) -> bool {
    let t = p.trim_end_matches('/');
    matches!(
        t,
        "" | "/*"
            | "~"
            | "~/*"
            | "$HOME"
            | "${HOME}"
            | "."
            | ".."
            | "*"
            | "./*"
            | "../*"
            | "/home"
            | "/Users"
    ) || (is_system_path(p) && t.matches('/').count() <= 1) // /etc, /var, /usr …
}

fn analyze_paths(prog: &str, args: &[String]) -> (Class, String) {
    let flags: Vec<&String> = args
        .iter()
        .filter(|a| a.starts_with('-') && a.len() > 1)
        .collect();
    let paths: Vec<&String> = args
        .iter()
        .filter(|a| !a.starts_with('-') || a.len() == 1)
        .collect();
    let short = |c: char| flags.iter().any(|f| !f.starts_with("--") && f.contains(c));
    let long = |name: &str| {
        flags
            .iter()
            .any(|f| f.as_str() == name || f.starts_with(&format!("{name}=")))
    };
    let worst_path = |ps: &[&String]| {
        ps.iter()
            .map(|p| path_class(p))
            .max()
            .unwrap_or(Class::Local)
    };

    match prog {
        "sed" if !short('i') && !long("--in-place") => {
            return (Class::Read, "sed without -i".into())
        }
        "yq" if !short('i') && !long("--inplace") => return (Class::Read, "yq without -i".into()),
        "tar" => {
            let mode = args
                .first()
                .map(|a| a.trim_start_matches('-'))
                .unwrap_or("");
            if short('t')
                || long("--list")
                || (!mode.contains('c') && !mode.contains('x') && mode.contains('t'))
            {
                return (Class::Read, "tar list".into());
            }
        }
        "unzip" if short('l') || short('t') || short('Z') => {
            return (Class::Read, "unzip list".into())
        }
        "wget" if long("--spider") => return (Class::Read, "wget --spider".into()),
        "find" => {
            let deletes = args.iter().any(|a| a == "-delete");
            let execs = args
                .iter()
                .any(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"));
            let roots: Vec<&String> = args
                .iter()
                .take_while(|a| !a.starts_with('-') && *a != "(" && *a != "!")
                .collect();
            if deletes {
                // `find . -name x -delete` is ordinary cleanup; the system and home are not
                if roots.iter().any(|p| {
                    is_system_path(p) || matches!(p.trim_end_matches('/'), "" | "~" | "$HOME")
                }) {
                    return (
                        Class::Destructive,
                        "find -delete outside the checkout".into(),
                    );
                }
                return (Class::Local, "find -delete".into());
            }
            if execs {
                return (Class::Unknown, "find -exec runs another command".into());
            }
            return (Class::Read, "find".into());
        }
        "dd" => {
            let of = args.iter().find_map(|a| a.strip_prefix("of="));
            return match of {
                Some(dev)
                    if dev.starts_with("/dev/") && !matches!(dev, "/dev/null" | "/dev/stdout") =>
                {
                    (Class::Destructive, format!("dd to {dev}"))
                }
                Some(f) => (path_class(f).max(Class::Local), format!("dd to {f}")),
                None => (Class::Read, "dd to stdout".into()),
            };
        }
        "tee" => {
            return (
                paths
                    .iter()
                    .map(|p| path_class(p))
                    .max()
                    .unwrap_or(Class::Read),
                "tee".into(),
            );
        }
        "rsync" | "scp" => {
            if let Some(remote) = paths
                .iter()
                .find(|p| p.contains(':') && !p.starts_with('/'))
            {
                if prog == "rsync"
                    && (long("--delete") || flags.iter().any(|f| f.starts_with("--delete")))
                {
                    return (Class::Destructive, format!("rsync --delete to {remote}"));
                }
                return (Class::Mutate, format!("copies to/from {remote}"));
            }
            if prog == "rsync" && flags.iter().any(|f| f.starts_with("--delete")) {
                if let Some(dest) = paths.last() {
                    if is_system_path(dest) || is_root_like(dest) {
                        return (Class::Destructive, format!("rsync --delete into {dest}"));
                    }
                }
            }
        }
        _ => {}
    }

    let recursive = short('r') || short('R') || long("--recursive");
    match prog {
        "rm" | "rmdir" | "unlink" => {
            if let Some(p) = paths.iter().find(|p| is_root_like(p)) {
                return (Class::Destructive, format!("deletes {p}"));
            }
            if let Some(p) = paths.iter().find(|p| is_system_path(p)) {
                return if recursive || prog == "rmdir" {
                    (Class::Destructive, format!("recursive delete of {p}"))
                } else {
                    (Class::Mutate, format!("deletes {p}"))
                };
            }
            if let Some(p) = paths
                .iter()
                .find(|p| recursive && p.trim_end_matches('/').rsplit('/').next() == Some(".git"))
            {
                return (Class::Mutate, format!("deletes the git history in {p}"));
            }
            if paths.iter().any(|p| p.contains("..")) && recursive {
                return (
                    Class::Mutate,
                    "recursive delete outside the current directory".into(),
                );
            }
            (Class::Local, "deletes inside the checkout".into())
        }
        "chmod" | "chown" | "chgrp" => {
            let targets = paths.get(1..).unwrap_or(&[]);
            if recursive && targets.iter().any(|p| is_system_path(p) || is_root_like(p)) {
                return (Class::Destructive, format!("{prog} -R on system paths"));
            }
            (worst_path(targets), prog.to_string())
        }
        _ => {
            let c = worst_path(&paths);
            (
                c,
                if c == Class::Mutate {
                    format!("{prog} touches system paths")
                } else {
                    format!("{prog} inside the user's space")
                },
            )
        }
    }
}

fn analyze_curl(args: &[String]) -> (Class, String) {
    let mut method: Option<String> = None;
    let mut body = false;
    let mut output = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-X" | "--request" => {
                method = args.get(i + 1).map(|m| m.to_uppercase());
                i += 1;
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "--json"
            | "-F" | "--form" | "--form-string" | "-T" | "--upload-file" => {
                body = true;
                i += 1;
            }
            "-o" | "--output" => {
                output = true;
                i += 1;
            }
            "-O" | "--remote-name" | "--remote-name-all" => output = true,
            _ => {
                if let Some(m) = a
                    .strip_prefix("-X")
                    .filter(|m| !m.is_empty() && !a.starts_with("--"))
                {
                    method = Some(m.to_uppercase());
                } else if let Some(m) = a.strip_prefix("--request=") {
                    method = Some(m.to_uppercase());
                } else if a.starts_with("--data")
                    || a.starts_with("--json")
                    || (a.starts_with("-d") && !a.starts_with("--") && a.len() > 2)
                {
                    body = true;
                }
            }
        }
        i += 1;
    }
    match method.as_deref() {
        Some("GET" | "HEAD" | "OPTIONS") | None if !body => {
            if output {
                (Class::Local, "download".into())
            } else {
                (
                    Class::Read,
                    format!("HTTP {}", method.as_deref().unwrap_or("GET")),
                )
            }
        }
        Some(m) => (Class::Mutate, format!("HTTP {m}")),
        None => (Class::Mutate, "HTTP POST (body)".into()),
    }
}

#[cfg(test)]
mod tests;

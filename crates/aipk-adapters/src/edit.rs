//! Safe edits of other tools' config files (docs/v2/ARCHITECTURE.md §8.1, E5-01).
//!
//! Every edit is planned first as a [`Change`] (before → after text), shown as a diff for
//! `--dry-run`, then applied atomically. Rules:
//! - merge, never overwrite: only our entries change, foreign keys keep their order and values;
//! - our entries are recognised by content (D-019), not by extra keys a strict schema may reject;
//! - the first time aipk touches an existing file it saves a backup: `<git dir>/aipk-bak/<path>`
//!   inside a git work tree (invisible to `git add`), `<file>.aipk-bak` elsewhere;
//! - planning again after applying gives no change (idempotent);
//! - removing our entries restores the backup byte for byte when nothing else changed, and deletes
//!   a file that aipk created and that is now empty.

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const BACKUP_SUFFIX: &str = ".aipk-bak";

/// One planned file change. `None` = the file does not exist (before) or is removed (after).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Change {
    pub fn is_noop(&self) -> bool {
        self.before == self.after
    }

    /// Unified diff for `--dry-run`, paths shown relative to `root`.
    pub fn diff(&self, root: &Path) -> String {
        let name = self
            .path
            .strip_prefix(root)
            .unwrap_or(&self.path)
            .display()
            .to_string();
        let a = self.before.as_deref().unwrap_or("");
        let b = self.after.as_deref().unwrap_or("");
        let (ha, hb) = match (&self.before, &self.after) {
            (None, _) => ("/dev/null".to_string(), format!("b/{name}")),
            (_, None) => (format!("a/{name}"), "/dev/null".to_string()),
            _ => (format!("a/{name}"), format!("b/{name}")),
        };
        similar::TextDiff::from_lines(a, b)
            .unified_diff()
            .context_radius(3)
            .header(&ha, &hb)
            .to_string()
    }
}

/// Where the backup of `path` lives: under the nearest enclosing `.git` directory when there is
/// one, so it never shows up as an untracked file; next to the file otherwise.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut dir = path.parent();
    while let Some(d) = dir {
        let git = d.join(".git");
        if git.is_dir() {
            if let Ok(rel) = path.strip_prefix(d) {
                let mut s = git.join("aipk-bak").join(rel).into_os_string();
                s.push(BACKUP_SUFFIX);
                return PathBuf::from(s);
            }
        }
        dir = d.parent();
    }
    let mut s = path.as_os_str().to_owned();
    s.push(BACKUP_SUFFIX);
    PathBuf::from(s)
}

fn read_opt(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(b) => {
            Ok(Some(String::from_utf8(b).with_context(|| {
                format!("{} is not UTF-8", path.display())
            })?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The file formats we merge into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Toml,
    /// Markdown or any text with marker blocks.
    Text,
}

impl Format {
    /// Same content for the harness: parsed values equal (JSON, TOML), or equal text.
    fn same(self, a: &str, b: &str) -> bool {
        match self {
            Format::Json => match (parse_json(a), parse_json(b)) {
                (Ok(x), Ok(y)) => x == y,
                _ => false,
            },
            Format::Toml => match (a.parse::<toml::Table>(), b.parse::<toml::Table>()) {
                (Ok(x), Ok(y)) => x == y,
                _ => false,
            },
            Format::Text => a.trim_end() == b.trim_end(),
        }
    }
}

/// Plans an edit of one file. `f` gets the current text (`None` if absent) and returns the new
/// text (`None` to have no file). The result is adjusted to keep bytes stable:
/// unchanged content keeps the original text, and content equal to the backup becomes the backup.
pub fn plan(
    path: &Path,
    format: Format,
    f: impl FnOnce(Option<&str>) -> Result<Option<String>>,
) -> Result<Change> {
    let before = read_opt(path)?;
    let mut after = f(before.as_deref()).with_context(|| format!("editing {}", path.display()))?;
    if let (Some(b), Some(a)) = (&before, &after) {
        if format.same(b, a) {
            after = Some(b.clone());
        }
    }
    if after != before {
        if let (Some(a), Some(bak)) = (&after, read_opt(&backup_path(path))?) {
            if format.same(&bak, a) {
                after = Some(bak);
            }
        }
    }
    Ok(Change {
        path: path.to_path_buf(),
        before,
        after,
    })
}

/// Applies planned changes. Fails without writing anything if a file changed since planning.
/// Directories emptied by a removal are removed too, but never `root` or anything above it.
/// Returns the paths written or removed.
pub fn apply(root: &Path, changes: &[Change]) -> Result<Vec<PathBuf>> {
    for c in changes {
        if read_opt(&c.path)? != c.before {
            bail!(
                "{} changed since the plan was made; run again",
                c.path.display()
            );
        }
    }
    let mut done = Vec::new();
    for c in changes.iter().filter(|c| !c.is_noop()) {
        let bak = backup_path(&c.path);
        match &c.after {
            Some(text) => {
                if let Some(before) = &c.before {
                    if !bak.exists() {
                        if let Some(d) = bak.parent() {
                            std::fs::create_dir_all(d)
                                .with_context(|| format!("creating {}", d.display()))?;
                        }
                        std::fs::write(&bak, before)
                            .with_context(|| format!("writing {}", bak.display()))?;
                    }
                }
                write_atomic(&c.path, text)?;
            }
            None => {
                std::fs::remove_file(&c.path)
                    .with_context(|| format!("removing {}", c.path.display()))?;
                remove_empty_parents(root, &c.path);
            }
        }
        // the backup has served its purpose once the file is back to it (or gone)
        if let Ok(b) = std::fs::read_to_string(&bak) {
            if c.after.as_deref().is_none_or(|a| a == b) {
                let _ = std::fs::remove_file(&bak);
            }
        }
        done.push(c.path.clone());
    }
    Ok(done)
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(d) = dir {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.aipk-tmp-{}", std::process::id()));
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// Removes directories aipk may have created (`.claude/skills/ivan`) once empty, from the file up
/// to (not including) `root`. Stops at the first non-empty one.
fn remove_empty_parents(root: &Path, path: &Path) {
    let mut p = path.parent();
    while let Some(d) = p {
        if d == root || !d.starts_with(root) || std::fs::remove_dir(d).is_err() {
            break;
        }
        p = d.parent();
    }
}

// ── JSON ──

fn parse_json(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    Ok(serde_json::from_str(text)?)
}

/// Indent of the first indented line: two spaces, four spaces or a tab.
fn detect_indent(text: &str) -> String {
    text.lines()
        .skip(1)
        .find_map(|l| {
            let n = l.len() - l.trim_start().len();
            (n > 0).then(|| l[..n].to_string())
        })
        .unwrap_or_else(|| "  ".into())
}

/// Edits a JSON object file: absent/empty → `{}`; an empty object after `f` → no file.
/// Keeps key order and the file's indentation.
pub fn json_edit(
    before: Option<&str>,
    f: impl FnOnce(&mut Map<String, Value>),
) -> Result<Option<String>> {
    let mut v = parse_json(before.unwrap_or(""))?;
    let Value::Object(map) = &mut v else {
        bail!("expected a JSON object at the top level");
    };
    f(map);
    if map.is_empty() {
        return Ok(None);
    }
    let indent = before.map(detect_indent).unwrap_or_else(|| "  ".into());
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    serde::Serialize::serialize(&v, &mut ser)?;
    let mut s = String::from_utf8(out)?;
    s.push('\n');
    Ok(Some(s))
}

/// The object at `path` (created when missing).
pub fn json_obj<'a>(root: &'a mut Map<String, Value>, path: &[&str]) -> &'a mut Map<String, Value> {
    let mut cur = root;
    for key in path {
        let slot = cur
            .entry(key.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        cur = slot.as_object_mut().expect("object");
    }
    cur
}

/// Removes `path`'s empty objects and arrays from the leaf up.
pub fn json_prune(root: &mut Map<String, Value>, path: &[&str]) {
    if path.is_empty() {
        return;
    }
    if let Some(Value::Object(child)) = root.get_mut(path[0]) {
        json_prune(child, &path[1..]);
    }
    let empty = match root.get(path[0]) {
        Some(Value::Object(m)) => m.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    if empty {
        root.remove(path[0]);
    }
}

/// Sets `key` in the object at `path`.
pub fn json_set(root: &mut Map<String, Value>, path: &[&str], key: &str, value: Value) {
    json_obj(root, path).insert(key.to_string(), value);
}

/// Removes `key` from the object at `path` when `ours(value)`, then prunes empty parents.
pub fn json_remove(
    root: &mut Map<String, Value>,
    path: &[&str],
    key: &str,
    ours: impl Fn(&Value) -> bool,
) {
    let mut cur = &mut *root;
    for k in path {
        match cur.get_mut(*k) {
            Some(Value::Object(m)) => cur = m,
            _ => return,
        }
    }
    if cur.get(key).is_some_and(&ours) {
        cur.shift_remove(key);
    }
    json_prune(root, path);
}

/// In the array at `path` (created when missing): drops items where `ours`, then appends `item`.
/// Keeps foreign items and their order.
pub fn json_array_upsert(
    root: &mut Map<String, Value>,
    path: &[&str],
    ours: impl Fn(&Value) -> bool,
    item: Value,
) {
    let (last, parents) = path.split_last().expect("non-empty path");
    let obj = json_obj(root, parents);
    let slot = obj
        .entry(last.to_string())
        .or_insert_with(|| Value::Array(vec![]));
    if !slot.is_array() {
        *slot = Value::Array(vec![]);
    }
    let arr = slot.as_array_mut().expect("array");
    if let Some(i) = arr.iter().position(&ours) {
        arr[i] = item; // keep our place on update; drop any duplicates of ours after it
        let mut seen = false;
        arr.retain(|v| {
            if !ours(v) {
                return true;
            }
            let keep = !seen;
            seen = true;
            keep
        });
    } else {
        arr.push(item);
    }
}

/// Removes items where `ours` from the array at `path`, then prunes empty parents.
pub fn json_array_remove(
    root: &mut Map<String, Value>,
    path: &[&str],
    ours: impl Fn(&Value) -> bool,
) {
    let mut cur = Some(&mut *root);
    let (last, parents) = path.split_last().expect("non-empty path");
    for k in parents {
        cur = match cur.and_then(|m| m.get_mut(*k)) {
            Some(Value::Object(m)) => Some(m),
            _ => None,
        };
    }
    if let Some(Value::Array(a)) = cur.and_then(|m| m.get_mut(*last)) {
        a.retain(|v| !ours(v));
    }
    json_prune(root, path);
}

// ── TOML (format-preserving, toml_edit) ──

/// Edits a TOML document keeping comments and layout; an empty document after `f` → no file.
pub fn toml_edit(
    before: Option<&str>,
    f: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
) -> Result<Option<String>> {
    let mut doc: toml_edit::DocumentMut = before.unwrap_or("").parse()?;
    f(&mut doc)?;
    let s = doc.to_string();
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(s))
}

/// Sets table `path` (e.g. `["mcp_servers", "ivan"]`) to `table`, with a comment line above it.
pub fn toml_set_table(
    doc: &mut toml_edit::DocumentMut,
    path: &[&str],
    mut table: toml_edit::Table,
    comment: &str,
) {
    let (last, parents) = path.split_last().expect("non-empty path");
    let doc_empty = doc.as_table().is_empty();
    let mut cur = doc.as_table_mut();
    for k in parents {
        let item = cur.entry(k).or_insert_with(|| {
            let mut t = toml_edit::Table::new();
            t.set_implicit(true);
            toml_edit::Item::Table(t)
        });
        cur = item.as_table_mut().expect("a table");
    }
    if let Some(old) = cur.get(last).and_then(|i| i.as_table()) {
        table.decor_mut().clone_from(old.decor());
    } else {
        let lead = if doc_empty { "" } else { "\n" };
        table.decor_mut().set_prefix(format!("{lead}# {comment}\n"));
    }
    cur.insert(last, toml_edit::Item::Table(table));
}

/// Removes table `path` when `ours(table)`, and parent tables left empty and implicit.
pub fn toml_remove_table(
    doc: &mut toml_edit::DocumentMut,
    path: &[&str],
    ours: impl Fn(&toml_edit::Table) -> bool,
) {
    fn go(t: &mut toml_edit::Table, path: &[&str], ours: &dyn Fn(&toml_edit::Table) -> bool) {
        let (first, rest) = path.split_first().expect("non-empty path");
        if rest.is_empty() {
            if t.get(first).and_then(|i| i.as_table()).is_some_and(ours) {
                t.remove(first);
            }
            return;
        }
        if let Some(child) = t.get_mut(first).and_then(|i| i.as_table_mut()) {
            go(child, rest, ours);
            if child.is_empty() && child.is_implicit() {
                t.remove(first);
            }
        }
    }
    go(doc.as_table_mut(), path, &ours);
}

// ── marker blocks (AGENTS.md, CLAUDE.md, rules files) ──

/// Puts `block` (which starts with `start` and ends with `end`) into `text`: replaces an existing
/// block in place, otherwise appends it after a blank line. Absent text → just the block.
pub fn block_upsert(
    before: Option<&str>,
    start: &str,
    end: &str,
    block: &str,
) -> Result<Option<String>> {
    let block = block.trim_end_matches('\n');
    let Some(text) = before.filter(|t| !t.trim().is_empty()) else {
        return Ok(Some(format!("{block}\n")));
    };
    if let Some((a, b)) = find_block(text, start, end)? {
        return Ok(Some(format!("{}{}{}", &text[..a], block, &text[b..])));
    }
    let sep = if text.ends_with("\n\n") {
        ""
    } else if text.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    Ok(Some(format!("{text}{sep}{block}\n")))
}

/// Removes the block and the blank line put before it; a file left blank → no file.
pub fn block_remove(before: Option<&str>, start: &str, end: &str) -> Result<Option<String>> {
    let Some(text) = before else { return Ok(None) };
    let Some((a, mut b)) = find_block(text, start, end)? else {
        return Ok(Some(text.to_string()));
    };
    if text[b..].starts_with('\n') {
        b += 1;
    }
    let mut head = &text[..a];
    if head.ends_with("\n\n") {
        head = &head[..head.len() - 1];
    }
    let out = format!("{head}{}", &text[b..]);
    Ok((!out.trim().is_empty()).then_some(out))
}

/// Byte range of the block from `start` to the end of `end`.
fn find_block(text: &str, start: &str, end: &str) -> Result<Option<(usize, usize)>> {
    let Some(a) = text.find(start) else {
        return Ok(None);
    };
    let Some(rel) = text[a..].find(end) else {
        bail!("`{start}` has no matching `{end}`; fix the file by hand");
    };
    Ok(Some((a, a + rel + end.len())))
}

#[cfg(test)]
pub(crate) mod tests;

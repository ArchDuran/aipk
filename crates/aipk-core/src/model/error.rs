use std::fmt;

/// One problem in a twin source file, located as precisely as the format allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError {
    /// File name as given by the caller (e.g. `claims.jsonl`), may be empty.
    pub file: String,
    /// 1-based line, when known.
    pub line: Option<usize>,
    /// Dotted field path inside the item, e.g. `sources[0].quote`; empty for syntax errors.
    pub field: String,
    pub message: String,
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut loc = self.file.clone();
        if let Some(l) = self.line {
            loc = if loc.is_empty() {
                format!("line {l}")
            } else {
                format!("{loc}:{l}")
            };
        }
        match (loc.is_empty(), self.field.is_empty()) {
            (true, true) => write!(f, "{}", self.message),
            (true, false) => write!(f, "{}: {}", self.field, self.message),
            (false, true) => write!(f, "{loc}: {}", self.message),
            (false, false) => write!(f, "{loc}: {}: {}", self.field, self.message),
        }
    }
}

/// All problems found in one file. Validation collects every error instead of stopping at the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelErrors(pub Vec<ModelError>);

impl fmt::Display for ModelErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ModelErrors {}

/// Collects semantic validation errors with field paths.
#[derive(Default)]
pub struct Problems {
    prefix: Vec<String>,
    pub(crate) errors: Vec<(String, String)>,
}

impl Problems {
    pub(crate) fn add(&mut self, field: &str, message: impl Into<String>) {
        let mut path = self.prefix.join(".");
        if !field.is_empty() {
            if !path.is_empty() && !field.starts_with('[') {
                path.push('.');
            }
            path.push_str(field);
        }
        self.errors.push((path, message.into()));
    }

    pub(crate) fn check(&mut self, ok: bool, field: &str, message: impl Into<String>) {
        if !ok {
            self.add(field, message);
        }
    }

    pub(crate) fn nested(&mut self, field: impl Into<String>, f: impl FnOnce(&mut Self)) {
        self.prefix.push(field.into());
        f(self);
        self.prefix.pop();
    }

    pub(crate) fn into_result(self, file: &str, line: Option<usize>) -> Result<(), ModelErrors> {
        if self.errors.is_empty() {
            return Ok(());
        }
        Err(ModelErrors(
            self.errors
                .into_iter()
                .map(|(field, message)| ModelError {
                    file: file.to_string(),
                    line,
                    field,
                    message,
                })
                .collect(),
        ))
    }
}

/// Types that can check themselves beyond what serde enforces.
pub trait Validate {
    fn validate_into(&self, p: &mut Problems);

    fn validate(&self) -> Result<(), ModelErrors> {
        let mut p = Problems::default();
        self.validate_into(&mut p);
        p.into_result("", None)
    }
}

fn syntax(file: &str, line: Option<usize>, message: String) -> ModelErrors {
    ModelErrors(vec![ModelError {
        file: file.to_string(),
        line,
        field: String::new(),
        message,
    }])
}

/// Parse and validate a YAML document (persona.yaml, guards.yaml, policy.yaml).
pub fn from_yaml<T: serde::de::DeserializeOwned + Validate>(
    text: &str,
    file: &str,
) -> Result<T, ModelErrors> {
    let value: T = serde_yaml_ng::from_str(text).map_err(|e| {
        let line = e.location().map(|l| l.line());
        syntax(file, line, e.to_string())
    })?;
    let mut p = Problems::default();
    value.validate_into(&mut p);
    p.into_result(file, None)?;
    Ok(value)
}

/// Parse and validate a TOML document (aipk.toml).
pub fn from_toml<T: serde::de::DeserializeOwned + Validate>(
    text: &str,
    file: &str,
) -> Result<T, ModelErrors> {
    let value: T = toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
        syntax(file, line, e.message().to_string())
    })?;
    let mut p = Problems::default();
    value.validate_into(&mut p);
    p.into_result(file, None)?;
    Ok(value)
}

/// Parse and validate JSONL (claims.jsonl, sources.jsonl). Blank lines and lines starting with `//`
/// are skipped. Every bad line is reported, with its line number.
pub fn from_jsonl<T: serde::de::DeserializeOwned + Validate>(
    text: &str,
    file: &str,
) -> Result<Vec<T>, ModelErrors> {
    let mut items = Vec::new();
    let mut errors = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        match serde_json::from_str::<T>(line) {
            Ok(v) => {
                let mut p = Problems::default();
                v.validate_into(&mut p);
                match p.into_result(file, Some(i + 1)) {
                    Ok(()) => items.push(v),
                    Err(ModelErrors(es)) => errors.extend(es),
                }
            }
            Err(e) => errors.push(ModelError {
                file: file.to_string(),
                line: Some(i + 1),
                field: String::new(),
                message: e.to_string(),
            }),
        }
    }
    if errors.is_empty() {
        Ok(items)
    } else {
        Err(ModelErrors(errors))
    }
}

/// Serialize items as JSONL, one compact object per line.
pub fn to_jsonl<T: serde::Serialize>(items: &[T]) -> String {
    let mut out = String::new();
    for it in items {
        out.push_str(&serde_json::to_string(it).expect("model types always serialize"));
        out.push('\n');
    }
    out
}

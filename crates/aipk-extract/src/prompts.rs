//! Prompts live in `prompts/*.md` with a version on the first line (`<!-- version: extract/1 -->`).
//! A new version invalidates the resume state; the golden test pins what the pipeline does with
//! the answers.

pub const EXTRACT: &str = include_str!("../prompts/extract.md");
pub const PERSONA: &str = include_str!("../prompts/persona.md");
pub const INTERVIEW: &str = include_str!("../prompts/interview.md");

/// `extract/1` from the first line.
pub fn version(prompt: &str) -> &str {
    prompt
        .lines()
        .next()
        .and_then(|l| l.split("version:").nth(1))
        .map(|v| v.trim().trim_end_matches("-->").trim())
        .unwrap_or("unversioned")
}

/// The prompt without its version line.
pub fn body(prompt: &str) -> &str {
    match prompt.split_once('\n') {
        Some((first, rest)) if first.contains("version:") => rest.trim_start(),
        _ => prompt,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert_eq!(super::version(super::EXTRACT), "extract/3");
        assert_eq!(super::version(super::PERSONA), "persona/2");
        assert_eq!(super::version(super::INTERVIEW), "interview/2");
        assert!(!super::body(super::EXTRACT).contains("version:"));
    }
}

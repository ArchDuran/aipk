//! Repository chores: `cargo xtask <task>`.
//!
//! - `schemas`         write docs/v2/schemas/*.json from the aipk-core model
//! - `schemas --check` fail if the committed schemas are out of date (used in CI)
//! - `bench-hook [--bin target/release/aipk] [--mb 20] [--runs 100] [--budget-ms 50]
//!   [--context-budget-ms 200]` cold-start latency of `aipk hook`; fails over budget (E4-07)

mod bench;

use aipk_core::model::{Claim, Guards, Manifest, Persona, Policy, Source};
use std::path::PathBuf;
use std::process::ExitCode;

fn schemas() -> Vec<(&'static str, schemars::Schema)> {
    vec![
        ("manifest", schemars::schema_for!(Manifest)),
        ("claim", schemars::schema_for!(Claim)),
        ("source", schemars::schema_for!(Source)),
        ("persona", schemars::schema_for!(Persona)),
        ("guards", schemars::schema_for!(Guards)),
        ("policy", schemars::schema_for!(Policy)),
    ]
}

fn render(schema: &schemars::Schema) -> String {
    serde_json::to_string_pretty(schema).expect("schema serializes") + "\n"
}

fn schema_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/v2/schemas")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["schemas"] => {
            let dir = schema_dir();
            std::fs::create_dir_all(&dir).expect("create docs/v2/schemas");
            for (name, s) in schemas() {
                std::fs::write(dir.join(format!("{name}.json")), render(&s)).expect("write schema");
            }
            println!("wrote {} schemas to docs/v2/schemas", schemas().len());
            ExitCode::SUCCESS
        }
        ["schemas", "--check"] => {
            let stale: Vec<_> = schemas()
                .into_iter()
                .filter(|(name, s)| {
                    std::fs::read_to_string(schema_dir().join(format!("{name}.json"))).ok()
                        != Some(render(s))
                })
                .map(|(name, _)| name)
                .collect();
            if stale.is_empty() {
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "out of date: {} — run `cargo xtask schemas`",
                    stale.join(", ")
                );
                ExitCode::FAILURE
            }
        }
        ["bench-hook", rest @ ..] => match bench::Opts::parse(rest).and_then(|o| bench::run(&o)) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => {
                eprintln!("aipk hook is over its latency budget");
                ExitCode::FAILURE
            }
            Err(e) => {
                eprintln!("bench-hook: {e}");
                ExitCode::from(2)
            }
        },
        _ => {
            eprintln!("usage: cargo xtask schemas [--check] | bench-hook [options]");
            ExitCode::from(2)
        }
    }
}

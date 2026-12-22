//! `aipk` — AIPK v2 CLI (docs/v2/ARCHITECTURE.md §3).
//!
//! Commands that are not implemented yet print which task implements them and exit with
//! code 2. They are filled in task by task (docs/v2/TASKS.md).

mod cmd;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "aipk",
    version,
    about = "AIPK v2 — a senior engineer's digital twin for agent harnesses"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct McpArgs {
    /// The .aipk package to serve
    package: std::path::PathBuf,
    /// User e-mail for group rules in check_command/check_plan; default: `git config user.email`
    #[arg(long = "as", value_name = "EMAIL", env = "AIPK_USER")]
    user: Option<String>,
    /// Accept an unsigned package (demos); also AIPK_ALLOW_UNSIGNED=1
    #[arg(long)]
    allow_unsigned: bool,
}

#[derive(Subcommand)]
enum Command {
    // ── building a twin (senior) ──
    /// Create a twin source directory (optionally from a template)
    New(cmd::new::Args),
    /// Import chat and mail exports into staging/
    Ingest(cmd::ingest::Args),
    /// Extract candidate claims, rules, pitfalls and persona with an LLM backend
    Extract(cmd::extract::Args),
    /// Review candidates in the terminal
    Review(cmd::review::ReviewArgs),
    /// Fill knowledge gaps through an interview
    Interview(cmd::review::InterviewArgs),
    /// Sign, show or revoke the senior's consent
    Consent(cmd::consent::Args),
    /// Build a signed .aipk package from a twin source
    Build(cmd::build::Args),

    // ── connecting a twin (team) ──
    /// Attach a twin to a repository for every supported harness
    Attach(cmd::attach::AttachArgs),
    /// Remove a twin from a repository (only aipk's own entries)
    Detach(cmd::attach::DetachArgs),
    /// Install a twin into the harnesses on this machine
    Connect(cmd::connect::ConnectArgs),
    /// Remove a twin from the harnesses on this machine
    Disconnect(cmd::connect::DisconnectArgs),
    /// Show where twins are connected and whether they are healthy
    Status(cmd::connect::StatusArgs),

    // ── runtime ──
    /// Run the MCP server for a package (stdio)
    Mcp(McpArgs),
    /// Harness hook entry point (guard)
    Hook(cmd::hook::Args),
    /// Dry-run the guard on a command, or run guard eval cases
    Guard(cmd::guard::Args),

    // ── maintenance ──
    /// List and change claims
    Claims(cmd::claims::ClaimsArgs),
    /// Knowledge gaps reported by the team
    Gaps(cmd::audit::GapsArgs),
    /// Run guard, QA, incident and performance evals
    Eval(cmd::eval::Args),
    /// Verify and export the local audit log
    Audit(cmd::audit::AuditArgs),
    /// Built-in base employees (templates)
    Templates(cmd::claims::TemplatesArgs),
    /// Manage signing keys
    Keys(cmd::keys::Args),
    /// Check a twin source for quality problems
    Lint(cmd::claims::LintArgs),
    /// Convert a v1 package into a v2 twin source
    Migrate(cmd::migrate::Args),
    /// Show what is inside a package or twin source
    Info(cmd::claims::InfoArgs),
    /// Claude Desktop extension (.mcpb) or an MCP snippet for other clients
    Bundle(cmd::bundle::Args),
}

impl Command {
    /// (command name, task that implements it)
    fn pending(&self) -> (&'static str, &'static str) {
        match self {
            Command::New(_) => ("new", "done"),
            Command::Ingest(_) => ("ingest", "done"),
            Command::Extract(_) => ("extract", "done"),
            Command::Review(_) => ("review", "done"),
            Command::Interview(_) => ("interview", "done"),
            Command::Consent(_) => ("consent", "done"),
            Command::Build(_) => ("build", "done"),
            Command::Attach(_) => ("attach", "done"),
            Command::Detach(_) => ("detach", "done"),
            Command::Connect(_) => ("connect", "done"),
            Command::Disconnect(_) => ("disconnect", "done"),
            Command::Status(_) => ("status", "done"),
            Command::Mcp(_) => ("mcp", "done"),
            Command::Hook(_) => ("hook", "done"),
            Command::Guard(_) => ("guard", "done"),
            Command::Claims(_) => ("claims", "done"),
            Command::Gaps(_) => ("gaps", "done"),
            Command::Eval(_) => ("eval", "done"),
            Command::Audit(_) => ("audit", "done"),
            Command::Templates(_) => ("templates", "done"),
            Command::Keys(_) => ("keys", "done"),
            Command::Lint(_) => ("lint", "done"),
            Command::Migrate(_) => ("migrate", "done"),
            Command::Info(_) => ("info", "done"),
            Command::Bundle(_) => ("bundle", "done"),
        }
    }
}

fn main() -> ExitCode {
    // `aipk claims list | head` should end quietly, like other command-line tools
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    if let Command::Hook(args) = cli.command {
        return cmd::hook::run(args); // the harness reads stdout/exit code; no extra wrapping
    }
    let result = match cli.command {
        Command::New(args) => cmd::new::run(args),
        Command::Build(args) => cmd::build::run(args),
        Command::Mcp(args) => {
            // a relative path (`.aipk/ivan.aipk` in a harness config) is found from any subdirectory
            let cwd = std::env::current_dir().unwrap_or_default();
            let pkg = aipk_guard::hook::resolve_pkg(&args.package, &cwd);
            let trust = if args.allow_unsigned {
                aipk_core::trust::Trust::any()
            } else {
                aipk_core::trust::Trust::for_package(&pkg)
            };
            aipk_mcp::serve(&pkg, args.user.or_else(cmd::guard::git_email), &trust)
        }
        Command::Guard(args) => cmd::guard::run(args),
        Command::Attach(args) => cmd::attach::attach(args),
        Command::Keys(args) => cmd::keys::run(args),
        Command::Audit(args) => cmd::audit::audit(args),
        Command::Consent(args) => cmd::consent::run(args),
        Command::Eval(args) => cmd::eval::run(args),
        Command::Claims(args) => cmd::claims::claims(args),
        Command::Templates(args) => cmd::claims::templates(args),
        Command::Lint(args) => cmd::claims::lint(args),
        Command::Info(args) => cmd::claims::info(args),
        Command::Gaps(args) => cmd::audit::gaps(args),
        Command::Detach(args) => cmd::attach::detach(args),
        Command::Migrate(args) => cmd::migrate::run(args),
        Command::Connect(args) => cmd::connect::connect(args),
        Command::Disconnect(args) => cmd::connect::disconnect(args),
        Command::Status(args) => cmd::connect::status(args),
        Command::Bundle(args) => cmd::bundle::run(args),
        Command::Ingest(args) => cmd::ingest::run(args),
        Command::Extract(args) => cmd::extract::run(args),
        Command::Review(args) => cmd::review::review(args),
        Command::Interview(args) => cmd::review::interview_cmd(args),
        other => {
            let (name, task) = other.pending();
            eprintln!("aipk {name}: not implemented yet (docs/v2/TASKS.md, task {task})");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_maps_to_a_task() {
        for sub in Cli::command().get_subcommands() {
            let name = sub.get_name().to_string();
            let Ok(cli) = Cli::try_parse_from(["aipk", name.as_str(), "--anything", "x"]) else {
                continue; // implemented commands have real arguments
            };
            let (pending_name, task) = cli.command.pending();
            assert_eq!(pending_name, name);
            assert!(task.starts_with('E'), "{name} has no task");
        }
    }
}

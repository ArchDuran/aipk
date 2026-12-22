//! AIPK v2 MCP server for twins (docs/v2/ARCHITECTURE.md §7.1): stdio now, HTTP in stage 2.

pub mod check;
pub mod protocol;
pub mod twin;

use aipk_core::runtime::Twin;
use std::path::Path;

/// The guard engine built from the twin's own guards and policy (no second package read).
/// A failure only hides `check_*`: questions still work.
pub fn guard_for(twin: &Twin, user: Option<String>) -> Option<check::GuardCtx> {
    let engine = aipk_guard::classify::Rules::builtin().and_then(|rules| {
        aipk_guard::engine::Engine::new(
            rules,
            twin.guards.clone(),
            twin.policy.clone(),
            twin.meta.disabled_guards.clone(),
        )
    });
    match engine {
        Ok(engine) => Some(check::GuardCtx {
            engine,
            detector: aipk_guard::env::Detector::from_process(),
            user,
            now: None,
        }),
        Err(e) => {
            eprintln!("aipk mcp: guard disabled, check_* hidden: {e:#}");
            None
        }
    }
}

/// `aipk mcp <pkg>`: serve a package over stdio until stdin closes. `user` is the e-mail used for
/// group rules in `check_*`.
pub fn serve(
    pkg: &Path,
    user: Option<String>,
    trust: &aipk_core::trust::Trust,
) -> anyhow::Result<()> {
    use aipk_core::ports::IdentityProvider;
    let twin = Twin::open(pkg, trust)?;
    let identity = aipk_core::ports::LocalIdentity {
        explicit: user,
        cwd: None,
    }
    .identity(&twin.policy);
    let guard = guard_for(&twin, identity.user.clone());
    eprintln!(
        "aipk mcp: serving twin `{}` ({} claims) from {}",
        twin.id(),
        twin.claims.len(),
        pkg.display()
    );
    protocol::Server::new(twin::TwinServer::new(
        twin,
        guard,
        identity,
        Box::new(aipk_core::audit::LocalAudit::new(
            aipk_core::audit::default_dir(),
        )),
        Box::new(aipk_core::gaps::LocalGaps::new(
            aipk_core::gaps::default_dir(),
        )),
    ))
    .serve_stdio()?;
    Ok(())
}

#[cfg(test)]
mod tests;

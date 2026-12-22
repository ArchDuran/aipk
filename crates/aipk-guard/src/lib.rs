//! AIPK v2 guard (docs/v2/ARCHITECTURE.md §7.2): shell normalisation (E4-01), command classifier
//! (E4-02), environment detectors (E4-03) and the decision engine (E4-04).

pub mod classify;
pub mod engine;
pub mod env;
pub mod evals;
pub mod hook;
pub mod quality;
pub mod shell;

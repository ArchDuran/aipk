//! AIPK v2 core (docs/v2/ARCHITECTURE.md §4.1).
//!
//! Carried over from v1 in E0-02: the `.aipk` container (`format`), ed25519 signing (`sign`),
//! the claim lifecycle and lookup (`claims`) and sentence-level verification (`verify`).
//! v2: `model` (data model, E1-01), `twin` (source directory, E1-02), `package` (.aipk v2, E1-04),
//! `retrieval` (BM25, E2-01), `templates` (built-in base employees), `layers` (inheritance, E1-03).

pub mod audit;
pub mod build;
pub mod claims;
pub mod consent;
pub mod format;
pub mod gaps;
pub mod instructions;
pub mod layers;
pub mod lint;
pub mod migrate;
pub mod model;
pub mod package;
pub mod ports;
pub mod retrieval;
pub mod runtime;
pub mod sign;
pub mod templates;
pub mod trust;
pub mod twin;
pub mod verify;

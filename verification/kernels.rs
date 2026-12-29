//! Charon entry point for the very same modules compiled in the workspace crates.
#![allow(dead_code)]

#[path = "../crates/brain-store/src/bus/advance.rs"]
mod ack;
#[path = "../crates/brain-decide/src/budget_kernel.rs"]
mod budget;
#[path = "../crates/brain-verify/src/classify_kernel.rs"]
mod classify;
use self::fold as fold_kernel;
#[path = "../crates/brain-decide/src/consensus_kernel.rs"]
mod consensus;
#[path = "../crates/brain-verify/src/eq_kernel.rs"]
mod eq;
#[path = "../crates/brain-verify/src/fold_kernel.rs"]
mod fold;
#[path = "../crates/brain-verify/src/freshness_kernel.rs"]
mod freshness;
#[path = "../crates/brain-verify/src/integrity_kernel.rs"]
mod integrity;
#[path = "../crates/brain-embed/src/maxsim.rs"]
mod maxsim;
#[path = "../crates/brain-search/src/think/page.rs"]
mod page;
#[path = "../crates/brain-store/src/revision_kernel.rs"]
mod revision;
#[path = "../crates/brain-verify/src/triage_kernel.rs"]
mod triage;

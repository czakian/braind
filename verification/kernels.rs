//! Charon entry point for the very same modules compiled in the workspace crates.
#![allow(dead_code)]

#[path = "../crates/brain-store/src/bus/advance.rs"]
mod ack;
#[path = "../crates/brain-decide/src/budget_kernel.rs"]
mod budget;
#[path = "../crates/brain-decide/src/consensus_kernel.rs"]
mod consensus;
#[path = "../crates/brain-verify/src/freshness_kernel.rs"]
mod freshness;
#[path = "../crates/brain-embed/src/maxsim.rs"]
mod maxsim;
#[path = "../crates/brain-search/src/think/page.rs"]
mod page;
#[path = "../crates/brain-verify/src/triage_kernel.rs"]
mod triage;

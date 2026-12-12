//! Charon entry point for the very same modules compiled in the three crates.
#![allow(dead_code)]

#[path = "../crates/brain-store/src/bus/advance.rs"]
mod ack;
#[path = "../crates/brain-embed/src/maxsim.rs"]
mod maxsim;
#[path = "../crates/brain-search/src/think/page.rs"]
mod page;

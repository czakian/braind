//! The closed bridge set (DESIGN-v1 §9): corpus (chunk), view, and row.
//! Three internal bridges define the trait; no external bridge lands
//! until these have settled.

mod budget;
pub mod chunk;
pub mod row;
pub mod view;

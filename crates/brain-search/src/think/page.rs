//! Per-partition prefix needed by the exact row merge.

pub(super) fn reach(offset: usize, requested: usize) -> usize {
    let size = if requested == 0 { 1 } else { requested };
    offset.saturating_add(size).saturating_add(1)
}

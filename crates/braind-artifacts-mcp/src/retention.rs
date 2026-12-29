//! Pure policy shared by the reader, updater and cleanup sweep.
/// True exactly when at least 30 full days have elapsed. Both inputs are
/// unsigned Unix milliseconds. A future timestamp never triggers early deletion.
pub fn expired(created: u64, now: u64) -> bool {
    if now < created {
        return false;
    }
    now - created >= 2_592_000_000
}

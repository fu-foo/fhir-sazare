//! Hooks only tests use (the `test-hooks` feature); in any other build each is
//! a no-op.

/// Pauses before a write's compare-and-swap in the store, after it has read
/// the version it writes against: writes to one resource at once then meet in
/// the window the compare-and-swap guards, as they would on a busy server.
/// Each for ids starting with a prefix (tests run side by side, each with its
/// own; where two match, the longer). The write holds the write gate (shared) while it waits: a rebuild's
/// switch waits for it.
#[cfg(feature = "test-hooks")]
static PAUSES: std::sync::Mutex<Vec<(String, std::time::Duration)>> = std::sync::Mutex::new(Vec::new());

/// Tests: pause each write to a resource whose id starts with `prefix`, for
/// `by`, before its compare-and-swap.
#[cfg(feature = "test-hooks")]
pub fn pause_writes_to(prefix: &str, by: std::time::Duration) {
    let mut pauses = PAUSES.lock().unwrap();
    pauses.retain(|(p, _)| p != prefix);
    pauses.push((prefix.to_string(), by));
}

/// Called by each write before its compare-and-swap.
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) async fn before_compare_and_swap(_id: &str) {
    #[cfg(feature = "test-hooks")]
    {
        let pause = PAUSES
            .lock()
            .unwrap()
            .iter()
            .filter(|(prefix, _)| _id.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, by)| *by);
        if let Some(by) = pause {
            tokio::time::sleep(by).await;
        }
    }
}

//! Hooks only tests use (the `test-hooks` feature); in any other build each is
//! a no-op.

/// A pause before a write's compare-and-swap in the store, after it has read
/// the version it writes against: writes to one resource at once then meet in
/// the window the compare-and-swap guards, as they would on a busy server.
/// Only for ids starting with the prefix set (tests run side by side).
#[cfg(feature = "test-hooks")]
static PAUSE: std::sync::Mutex<Option<(String, std::time::Duration)>> = std::sync::Mutex::new(None);

/// Tests: pause each write to a resource whose id starts with `prefix`, for
/// `by`, before its compare-and-swap.
#[cfg(feature = "test-hooks")]
pub fn pause_writes_to(prefix: &str, by: std::time::Duration) {
    *PAUSE.lock().unwrap() = Some((prefix.to_string(), by));
}

/// Called by each write before its compare-and-swap.
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) async fn before_compare_and_swap(_id: &str) {
    #[cfg(feature = "test-hooks")]
    {
        let pause = PAUSE.lock().unwrap().as_ref().filter(|(prefix, _)| _id.starts_with(prefix.as_str())).map(|(_, by)| *by);
        if let Some(by) = pause {
            tokio::time::sleep(by).await;
        }
    }
}

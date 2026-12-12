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

/// Pauses the next write of one resource's index entries, once: a write to the
/// store and the index's then lie apart, as when the server is busy, and
/// another write to the resource can come between them.
#[cfg(feature = "test-hooks")]
static INDEX_PAUSES: std::sync::Mutex<Vec<(String, std::time::Duration)>> = std::sync::Mutex::new(Vec::new());

/// Tests: pause the next index write of the resource whose id is `id`, for
/// `by` (once).
#[cfg(feature = "test-hooks")]
pub fn pause_next_index_write(id: &str, by: std::time::Duration) {
    INDEX_PAUSES.lock().unwrap().push((id.to_string(), by));
}

/// Called by each write before it takes the index to write a resource's
/// entries.
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) async fn before_index_write(_id: &str) {
    #[cfg(feature = "test-hooks")]
    {
        let pause = {
            let mut pauses = INDEX_PAUSES.lock().unwrap();
            pauses.iter().position(|(id, _)| id == _id).map(|i| pauses.remove(i).1)
        };
        if let Some(by) = pause {
            tokio::time::sleep(by).await;
        }
    }
}

/// Fails the next index writes of one resource, `times` of them: the store
/// then holds a write the index doesn't, as when the index (or a read of the
/// store) fails.
#[cfg(feature = "test-hooks")]
static INDEX_FAILURES: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

/// Tests: fail the next `times` index writes of the resource whose id is `id`.
#[cfg(feature = "test-hooks")]
pub fn fail_index_writes(id: &str, times: usize) {
    INDEX_FAILURES.lock().unwrap().push((id.to_string(), times));
}

/// Whether this index write of the resource is to fail (a test said so).
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) fn index_write_fails(_id: &str) -> bool {
    #[cfg(feature = "test-hooks")]
    {
        let mut failures = INDEX_FAILURES.lock().unwrap();
        if let Some(i) = failures.iter().position(|(id, _)| id == _id) {
            failures[i].1 -= 1;
            if failures[i].1 == 0 {
                failures.remove(i);
            }
            return true;
        }
    }
    false
}

/// Fails a rebuild's replay of one resource from the store, `times` times.
#[cfg(feature = "test-hooks")]
static REPLAY_FAILURES: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

/// Tests: fail the next `times` replays of the resource whose id is `id`
/// (0: none).
#[cfg(feature = "test-hooks")]
pub fn fail_replays_of(id: &str, times: usize) {
    let mut failures = REPLAY_FAILURES.lock().unwrap();
    failures.retain(|(i, _)| i != id);
    if times > 0 {
        failures.push((id.to_string(), times));
    }
}

/// Whether this replay of the resource is to fail (a test said so).
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) fn replay_read_fails(_id: &str) -> bool {
    #[cfg(feature = "test-hooks")]
    {
        let mut failures = REPLAY_FAILURES.lock().unwrap();
        if let Some(i) = failures.iter().position(|(id, _)| id == _id) {
            failures[i].1 -= 1;
            if failures[i].1 == 0 {
                failures.remove(i);
            }
            return true;
        }
    }
    false
}

/// Pauses the next rebuild once its fill is done, before it replays the
/// writes that came meanwhile: a test writes then.
#[cfg(feature = "test-hooks")]
static FILL_PAUSE: std::sync::Mutex<Option<std::time::Duration>> = std::sync::Mutex::new(None);

/// Tests: pause the next rebuild after its fill, for `by` (once).
#[cfg(feature = "test-hooks")]
pub fn pause_after_fill(by: std::time::Duration) {
    *FILL_PAUSE.lock().unwrap() = Some(by);
}

/// Called by a rebuild after its fill.
#[cfg_attr(not(feature = "test-hooks"), inline(always))]
pub(crate) async fn after_fill() {
    #[cfg(feature = "test-hooks")]
    {
        let pause = FILL_PAUSE.lock().unwrap().take();
        if let Some(by) = pause {
            tokio::time::sleep(by).await;
        }
    }
}

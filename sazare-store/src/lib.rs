pub mod backup;
pub mod error;
mod migrate;
pub mod sqlite_store;
pub mod sqlite_index;
pub mod search_index;
pub mod sqlite_audit;
pub mod search_executor;
pub mod index_builder;
pub mod index_v2;
pub mod matcher;
#[cfg(test)]
mod differential_tests;

pub use backup::{backup_database, scan_resources};
pub use error::{Result, StoreError};
pub use sqlite_store::SqliteStore;
pub use search_index::{IndexReaders, SearchIndex};
pub use sqlite_index::{IndexUpdate, ResourceText, V1Index};
pub use sqlite_audit::{AuditLog, Operation};
pub use search_executor::{SearchExecutor, V1Executor, INDEX_NOT_READY};
pub use index_builder::{resource_text, IndexBuilder, COMPARTMENT_PARAM, INDEX_FORMAT};
pub use matcher::{judged, matches_all};

/// A write transaction, begun IMMEDIATE: it takes the write lock first,
/// waiting (`busy_timeout`) while another connection holds it.
///
/// Begun deferred, a write that reads first (a delete, a compare-and-swap)
/// opened a read transaction, and SQLite answered its upgrade to a write with
/// SQLITE_BUSY at once, without waiting, when another connection held the
/// lock for a moment: a 500 "database is locked" under load.
///
/// A read-only connection does hold the write lock for a moment: when the
/// two copies of the WAL-index header it reads disagree (a writer is
/// updating them), it takes the lock to read them again. So the server's own
/// readers were enough
/// (`writes_wait_for_readers_rereading_the_wal_index_header`).
///
/// Every write transaction is begun this way, the index's too, whatever its
/// first statement: some of the index's read first (the v1 index's full
/// text looks its key up before it deletes). A statement run on its own,
/// outside a transaction, waits anyway: nothing is open before it.
pub(crate) fn write_transaction(conn: &rusqlite::Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

/// WAL mode for each database, with the log cut back to 64 MiB after a
/// checkpoint: an `$import` or a rebuild grows it to gigabytes, and SQLite
/// otherwise keeps the file at its largest size.
pub(crate) const WAL_PRAGMAS: &str = "PRAGMA journal_mode=WAL; PRAGMA journal_size_limit=67108864;";

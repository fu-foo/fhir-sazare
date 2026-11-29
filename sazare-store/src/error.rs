use thiserror::Error;

#[derive(Error, Debug)]
pub enum StoreError {
    /// With SQLite's extended result code when there is one: "disk I/O
    /// error" alone doesn't say which I/O failed (a short read, an fsync, a
    /// lock...: https://sqlite.org/rescode.html).
    #[error("SQLite error: {}{}", .0, extended_code(.0))]
    Sqlite(#[from] rusqlite::Error),

    #[error("Resource not found: {resource_type}/{id}")]
    NotFound {
        resource_type: String,
        id: String,
    },

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

fn extended_code(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, _) if f.extended_code != f.code as i32 => {
            format!(" (extended code {})", f.extended_code)
        }
        rusqlite::Error::SqliteFailure(f, _) => format!(" (code {})", f.extended_code),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sqlite_failure_says_its_extended_code() {
        let e = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error { code: rusqlite::ffi::ErrorCode::SystemIoFailure, extended_code: 522 },
            None,
        );
        let text = super::StoreError::from(e).to_string();
        assert!(text.contains("disk I/O error") && text.contains("extended code 522"), "{text}");
    }
}

//! IDLERSS-02 (DC-IDLERSS C): a read connection keeps at most 256 KiB of pages; the writer keeps SQLite's default.
use super::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn cache_size(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "cache_size", |r| r.get(0))
}

#[tokio::test]
async fn idlerss_02_every_read_connection_has_a_small_page_cache_and_the_writer_the_default() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options.clone())?;
    // The project database has two openers: the writer's, and `open_reader`, behind both public ways to a reader
    // (the host's pool and every short-lived reader of its runner take the first). The WAL self-test's connections
    // are to a scratch file of its own.
    assert_eq!(
        include_str!("mod.rs")
            .matches("Connection::open_with_flags(")
            .count(),
        2,
        "a new opener of the project database needs its page cache decided here"
    );
    for reader in [store.reader()?, store.evidence_handle().reader()?] {
        assert_eq!(cache_size(&reader.conn)?, -256);
    }
    let writer = Connection::open(&path)?;
    let default = cache_size(&writer)?;
    configure(&writer, &options, true)?;
    assert_eq!(cache_size(&writer)?, default);
    assert_eq!(default, -2000);
    Ok(())
}

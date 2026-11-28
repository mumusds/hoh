//! CR-044 incremental payload capability: the raw handle never leaves this module.
//! The static boundary registers this complete adapter and refuses any Write implementation.
use super::{PersistError, sqlite_error};
use rusqlite::{Connection, MAIN_DB};
use std::io::{self, Read, Seek, SeekFrom};

pub(super) struct ReadEventPayload<'a> {
    blob: rusqlite::blob::Blob<'a>,
}

pub(super) fn event_payload(
    conn: &Connection,
    seq: i64,
) -> Result<ReadEventPayload<'_>, PersistError> {
    let blob = conn
        .blob_open(MAIN_DB, "events", "payload_json", seq, true)
        .map_err(sqlite_error)?;
    Ok(ReadEventPayload { blob })
}

impl Read for ReadEventPayload<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.blob.read(buf)
    }
}

impl Seek for ReadEventPayload<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.blob.seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_064_01_payload_reader_seeks_text_bytes_without_a_write_capability()
    -> Result<(), Box<dyn std::error::Error>> {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        conn.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
            INSERT INTO events(event_id,project_id,kind,payload_json,created_at) VALUES('e','p','diagnostic','{\"text\":\"中文abcdef\"}','now');")?;
        let mut source = event_payload(&conn, 1)?;
        let mut prefix = [0; 4];
        assert_eq!(source.read(&mut prefix)?, 4);
        assert_eq!(&prefix, b"{\"te");
        source.seek(SeekFrom::End(-8))?;
        let mut rest = String::new();
        source.read_to_string(&mut rest)?;
        assert_eq!(rest, "abcdef\"}");
        assert!(event_payload(&conn, 999).is_err());
        Ok(())
    }
}

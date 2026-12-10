//! S5B0-R-100/101, REQ-012: classify canonical bytes and refuse inconsistent artifact identities.
use super::*;
use std::path::Path;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn database(path: &Path) -> R<Connection> {
    let options = super::super::Options {
        wal_probe: Some(super::super::selftest::test_probe(None)),
        ..super::super::Options::new(crate::spawn::Direct::shared())
    };
    drop(super::super::Store::open(path, options)?);
    Ok(Connection::open(path)?)
}

fn object(root: &Path, body: &[u8]) -> R<ArtifactRow> {
    let sha256 = crate::objects::put_checked(root, body, 0, None)?;
    Ok(ArtifactRow {
        path: crate::objects::relative_path(&sha256),
        sha256,
        bytes: body.len() as u64,
        mime: "application/octet-stream".into(),
        kind: "raw_log".into(),
        name: "stdout.log".into(),
        text_kind: None,
    })
}

#[test]
fn register_refuses_supplied_kind_different_from_canonical_bytes() -> R {
    let dir = tempfile::tempdir()?;
    let mut conn = database(&dir.path().join(".hoh/state.db"))?;
    for (body, wrong) in [
        (b"plain text".as_slice(), TextKind::Binary),
        (b"binary\0".as_slice(), TextKind::Text),
    ] {
        let mut row = object(dir.path(), body)?;
        row.text_kind = Some(wrong);
        let tx = conn.transaction()?;
        let result = register(&tx, std::slice::from_ref(&row));
        assert!(
            matches!(result, Err(PersistError::IntegrityViolation(ref detail))
                if detail == "artifact text_kind differs from its object's bytes"),
            "canonical classification must reject the supplied opposite: {result:?}"
        );
        tx.rollback()?;
    }
    for table in ["artifacts", "ui_object_metadata"] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))?,
            0,
            "refusal leaves no partial registration"
        );
    }
    Ok(())
}

fn mismatched_object(digest: bool) -> R {
    let dir = tempfile::tempdir()?;
    let conn = database(&dir.path().join(".hoh/state.db"))?;
    let original = object(dir.path(), b"stored bytes")?;
    let mut control = original.clone();
    fill_text_kind(&conn, &mut control)?;
    assert_eq!(control.text_kind, Some(TextKind::Text));
    let mut changed = original;
    if digest {
        changed.sha256 = "f".repeat(64).into();
    } else {
        changed.bytes += 1;
    }
    let result = fill_text_kind(&conn, &mut changed);
    assert!(
        matches!(result, Err(PersistError::IntegrityViolation(ref detail))
            if detail.ends_with("stored object digest or size differs")),
        "a readable but inconsistent object must be refused: {result:?}"
    );
    assert_eq!(
        changed.text_kind, None,
        "refusal cannot fill a classification"
    );
    Ok(())
}

#[test]
fn fill_text_kind_refuses_stored_object_digest_mismatch() -> R {
    mismatched_object(true)
}

#[test]
fn fill_text_kind_refuses_stored_object_size_mismatch() -> R {
    mismatched_object(false)
}

#[test]
fn fill_text_kind_uses_database_parent_outside_hoh_layout() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("separate-store");
    std::fs::create_dir(&root)?;
    let conn = database(&root.join("state.db"))?;
    let mut row = object(&root, b"project root is the database parent\0")?;
    assert!(
        !dir.path().join(&row.path).exists(),
        "no object in the wrong grandparent"
    );
    assert_eq!(
        super::super::read_handle::Reads::project_root(&conn),
        Some(root)
    );
    fill_text_kind(&conn, &mut row)?;
    assert_eq!(row.text_kind, Some(TextKind::Binary));
    Ok(())
}

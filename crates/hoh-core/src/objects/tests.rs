use super::*;

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn an_object_is_kept_under_its_sha256_and_read_back_whole() -> R {
    let dir = tempfile::tempdir()?;
    let sha = put(dir.path(), b"hello")?;
    assert_eq!(
        sha,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    let path = object_path(dir.path(), &sha)?;
    assert_eq!(path, dir.path().join(".hoh/objects/sha256/2c").join(&sha));
    assert_eq!(std::fs::read(&path)?, b"hello");
    assert_eq!(get(dir.path(), &sha)?, b"hello");
    Ok(())
}

#[test]
fn the_same_content_twice_is_one_object_and_leaves_nothing_staged() -> R {
    let dir = tempfile::tempdir()?;
    let one = put(dir.path(), b"same")?;
    let two = put(dir.path(), b"same")?;
    assert_eq!(one, two);
    let shard = object_path(dir.path(), &one)?
        .parent()
        .ok_or("shard")?
        .to_owned();
    let names: Vec<String> = std::fs::read_dir(shard)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names, [one]);
    Ok(())
}

#[test]
fn a_damaged_object_is_refused_on_reading_and_repaired_by_its_own_bytes() -> R {
    let dir = tempfile::tempdir()?;
    let sha = put(dir.path(), b"original")?;
    let path = object_path(dir.path(), &sha)?;
    std::fs::write(&path, b"tampered")?;
    let read = get(dir.path(), &sha);
    assert!(read.is_err(), "{read:?}");
    // Its name says what it must hold: the next write of those bytes puts them back.
    assert_eq!(put(dir.path(), b"original")?, sha);
    assert_eq!(get(dir.path(), &sha)?, b"original");
    let shard = path.parent().ok_or("shard")?;
    assert_eq!(std::fs::read_dir(shard)?.count(), 1, "no staged file left");
    Ok(())
}

#[test]
fn a_staged_file_a_crash_left_does_not_stand_in_the_way() -> R {
    let dir = tempfile::tempdir()?;
    let sha = sha256_hex(b"after a crash");
    let shard = object_path(dir.path(), &sha)?
        .parent()
        .ok_or("shard")?
        .to_owned();
    std::fs::create_dir_all(&shard)?;
    // Whatever a dead writer of the same process id left, under the next names this process would use.
    let next = STAGED.load(std::sync::atomic::Ordering::Relaxed);
    for n in next..next + 64 {
        std::fs::write(
            shard.join(format!(".{sha}.{}.{n}", std::process::id())),
            b"half",
        )?;
    }
    assert_eq!(put(dir.path(), b"after a crash")?, sha);
    assert_eq!(get(dir.path(), &sha)?, b"after a crash");
    Ok(())
}

#[test]
fn many_writers_of_the_same_bytes_at_once_all_get_one_whole_object() -> R {
    let dir = tempfile::tempdir()?;
    let bytes = vec![7u8; 1 << 20];
    let shas: Vec<ObjectHash> = std::thread::scope(|scope| -> Result<Vec<ObjectHash>, String> {
        let handles: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| put(dir.path(), &bytes)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().map_err(|_| "panicked".to_owned()).and_then(|r| r))
            .collect()
    })?;
    assert!(shas.windows(2).all(|w| w[0] == w[1]));
    assert_eq!(get(dir.path(), &shas[0])?, bytes);
    let shard = object_path(dir.path(), &shas[0])?
        .parent()
        .ok_or("shard")?
        .to_owned();
    assert_eq!(std::fs::read_dir(shard)?.count(), 1, "no staged file left");
    Ok(())
}

#[test]
fn only_a_lower_case_sha256_names_an_object() -> R {
    let dir = tempfile::tempdir()?;
    for bad in [
        "",
        "../../etc/passwd",
        &"A".repeat(64),
        &"0".repeat(63),
        &format!("{}/", "0".repeat(63)),
    ] {
        assert!(object_path(dir.path(), bad).is_err(), "{bad}");
        assert!(get(dir.path(), bad).is_err(), "{bad}");
    }
    let missing = get(dir.path(), &"0".repeat(64));
    assert!(missing.is_err(), "{missing:?}");
    Ok(())
}

#[test]
fn the_resource_bundle_version_is_the_crate_version_and_a_digest_of_every_resource() {
    let v = resource_bundle_version();
    let (crate_version, digest) = v.split_once('+').unwrap_or_default();
    assert_eq!(crate_version, env!("CARGO_PKG_VERSION"));
    assert!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "{v}"
    );
    assert_eq!(v, resource_bundle_version());
    // The packing format is part of it: another format, another version.
    assert_eq!(
        digest_of(&with_format(&RESOURCES, crate::context::FORMAT)),
        digest
    );
    assert_ne!(digest_of(&with_format(&RESOURCES, "hoh-context/0")), digest);
    let paths: Vec<&str> = RESOURCES.iter().map(|(p, _)| *p).collect();
    for want in [
        "resources/prompts/commander.md",
        "resources/prompts/cto.md",
        "resources/prompts/developer.md",
        "resources/prompts/qa.md",
        "resources/prompts/researcher.md",
        "resources/prompts/reviewer.md",
        "contracts/protocol.schema.json",
        "contracts/independent-report.schema.json",
        "contracts/acceptance-observation.schema.json",
    ] {
        assert!(paths.contains(&want), "{want} not in the bundle");
    }
    // Order does not matter; any byte of any resource does.
    let a = [("x", "1"), ("y", "2")];
    let b = [("y", "2"), ("x", "1")];
    let c = [("x", "1"), ("y", "3")];
    assert_eq!(digest_of(&a), digest_of(&b));
    assert_ne!(digest_of(&a), digest_of(&c));
    // A path cannot be confused with content.
    assert_ne!(digest_of(&[("ab", "c")]), digest_of(&[("a", "bc")]));
}

#[test]
fn every_directory_on_the_way_to_an_object_is_synced_after_its_link() -> R {
    let dir = tempfile::tempdir()?;
    let synced = std::cell::RefCell::new(Vec::new());
    let sha = put_with(dir.path(), b"durable", &|d| {
        synced.borrow_mut().push(d.to_owned());
        Ok(())
    })?;
    let shard = object_path(dir.path(), &sha)?
        .parent()
        .ok_or("shard")?
        .to_owned();
    let objects = dir.path().join(".hoh/objects");
    assert_eq!(
        synced.into_inner(),
        [
            shard,
            objects.join("sha256"),
            objects.clone(),
            dir.path().join(".hoh")
        ],
        "the object's own directory first, then each parent whose entry names the next"
    );
    // A sync that fails fails the put: the caller must not name an object that may not outlive a power loss.
    let failed = put_with(dir.path(), b"durable", &|_| {
        Err(std::io::Error::other("no sync"))
    });
    assert!(failed.is_err(), "{failed:?}");
    Ok(())
}

#[test]
fn the_first_object_of_a_project_makes_its_state_dir_ignored_by_git() -> R {
    // docs/adr/ADR-027.md decision 3: whatever makes `.hoh/` writes its `.gitignore` holding `*`.
    let dir = tempfile::tempdir()?;
    put(dir.path(), b"first")?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".hoh/.gitignore"))?,
        crate::state_dir::IGNORE_ALL
    );
    let other = tempfile::tempdir()?;
    let file = other.path().join("log");
    std::fs::write(&file, b"raw")?;
    put_file(other.path(), &file)?;
    assert_eq!(
        std::fs::read_to_string(other.path().join(".hoh/.gitignore"))?,
        crate::state_dir::IGNORE_ALL
    );
    Ok(())
}

#[test]
fn a_file_is_kept_as_an_object_by_streaming_it_whatever_its_size() -> R {
    // docs/adr/ADR-026.md decision 10: a turn's raw logs are not bounded; they are copied and hashed in pieces.
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("stdout.jsonl");
    let bytes: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(&file, &bytes)?;
    let (sha, size) = put_file(dir.path(), &file)?;
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(sha, sha256_hex(&bytes));
    assert_eq!(get(dir.path(), &sha)?, bytes);
    // Again: the same object, nothing staged left.
    assert_eq!(put_file(dir.path(), &file)?, (sha.clone(), size));
    let staging = dir.path().join(".hoh/objects/staging");
    assert!(!staging.exists() || std::fs::read_dir(&staging)?.next().is_none());
    Ok(())
}

#[test]
fn a_file_is_hashed_in_pieces_and_an_object_checked_without_reading_it_whole() -> R {
    // M2T09R-02: keeping a large raw log again checks the object there by hashing it in pieces.
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("big.log");
    let bytes = vec![b'z'; 5 << 20];
    std::fs::write(&file, &bytes)?;
    assert_eq!(hash_file(&file)?, (sha256_hex(&bytes), bytes.len() as u64));
    let (sha, _) = put_file(dir.path(), &file)?;
    let object = object_path(dir.path(), &sha)?;
    assert!(holds(&object, &sha)?);
    // Damaged: keeping it again puts the right bytes back.
    std::fs::write(&object, b"damaged")?;
    assert!(!holds(&object, &sha)?);
    put_file(dir.path(), &file)?;
    assert!(holds(&object, &sha)?);
    Ok(())
}

#[test]
fn an_object_that_cannot_be_read_is_repaired_like_a_damaged_one() -> R {
    // M2T09R-156: an object there that cannot even be opened is no reason to refuse the write: its name says what it
    // must hold.
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    let sha = put(dir.path(), b"original")?;
    let path = object_path(dir.path(), &sha)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::read(&path).is_ok() {
        eprintln!(
            "skipped: this user reads mode-000 files (root), so the object cannot be made unreadable"
        );
        return Ok(());
    }
    assert_eq!(put(dir.path(), b"original")?, sha);
    assert_eq!(get(dir.path(), &sha)?, b"original");
    Ok(())
}

#[test]
fn only_a_regular_file_is_hashed_and_nothing_else_blocks() -> R {
    // M2T10R-04: a FIFO or a device in a hashed path is refused at once, never read (a FIFO would block its reader
    // until someone writes, a device may never end).
    let dir = tempfile::tempdir()?;
    let fifo = dir.path().join("fifo");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(made.success());
    let (tx, rx) = std::sync::mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let _ = tx.send(hash_file(&path));
    });
    let refused = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| "hashing a FIFO blocked")?;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("not a regular file")),
        "{refused:?}"
    );
    let device = hash_file(std::path::Path::new("/dev/zero"));
    assert!(
        device
            .as_ref()
            .is_err_and(|e| e.contains("not a regular file")),
        "{device:?}"
    );
    let _ = std::fs::write(dir.path().join("plain"), b"x");
    assert!(hash_file(&dir.path().join("plain")).is_ok());
    Ok(())
}

#[test]
fn put_file_checked_skips_preflight_and_staging_when_object_already_held() -> R {
    // M4T03B-104: idempotent put_file_checked on an already-held object must hash first
    // and skip preflight and staging under low space, while still repairing damaged objects.
    let dir = tempfile::tempdir()?;
    let bytes = vec![b'H'; 32 << 10];
    let file = dir.path().join("held.bin");
    std::fs::write(&file, &bytes)?;

    let sha = put_checked(
        dir.path(),
        &bytes,
        space::DEFAULT_MIN_FREE_BYTES,
        Some(256 << 20),
    )?;
    let staging = dir.path().join(".hoh/objects/staging");
    assert!(!staging.exists(), "put_checked should not create staging");

    let (got_sha, got_size) =
        put_file_checked(dir.path(), &file, space::DEFAULT_MIN_FREE_BYTES, Some(1024))?;
    assert_eq!(got_sha, sha);
    assert_eq!(got_size, bytes.len() as u64);
    assert!(
        !staging.exists(),
        "already-held object must skip staging without creating staging dir"
    );

    // Damaged object fails holds(), so low-space preflight must reject it until room recovers.
    let obj_path = object_path(dir.path(), &sha)?;
    std::fs::write(&obj_path, b"corrupted")?;
    let err = put_file_checked(dir.path(), &file, space::DEFAULT_MIN_FREE_BYTES, Some(1024))
        .expect_err("damaged object must run preflight under low space");
    assert!(matches!(err, PutError::LowSpace(_)), "{err:?}");

    let (repaired_sha, repaired_size) = put_file_checked(
        dir.path(),
        &file,
        space::DEFAULT_MIN_FREE_BYTES,
        Some(256 << 20),
    )?;
    assert_eq!(repaired_sha, sha);
    assert_eq!(repaired_size, bytes.len() as u64);
    assert_eq!(get(dir.path(), &sha)?, bytes);
    Ok(())
}

#[test]
fn put_reservation_is_shared_and_survives_until_the_result_is_released() -> R {
    let dir = tempfile::tempdir()?;
    let pins = pins::Pins::for_project(dir.path())?;
    let sha = put_checked(dir.path(), b"reservation", 0, None)?;
    assert_eq!(
        pins.count(&sha),
        1,
        "put must reserve before reuse and return the reservation"
    );
    let clone = sha.clone();
    drop(sha);
    assert_eq!(pins.count(&clone), 1);
    let hash = clone.to_string();
    drop(clone);
    assert_eq!(pins.count(&hash), 0);
    Ok(())
}

#[test]
fn staged_objects_keep_a_pin_while_the_write_is_in_progress()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let pins = super::pins::Pins::for_project(root.path())?;
    for public in [false, true] {
        let fault = |step| {
            if step == super::PutStep::WriteTemp {
                for shard in std::fs::read_dir(root.path().join(".hoh/objects/sha256"))? {
                    for file in std::fs::read_dir(shard?.path())? {
                        let file = file?;
                        if file.file_name().to_string_lossy().starts_with('.') {
                            let path = file.path();
                            let relative = path
                                .strip_prefix(root.path())
                                .map_err(std::io::Error::other)?
                                .to_string_lossy();
                            assert_eq!(
                                pins.count(&format!("staged:{relative}")),
                                1,
                                "an ongoing stage is not stale garbage"
                            );
                        }
                    }
                }
            }
            Ok(())
        };
        if public {
            super::put_public_with_fault(root.path(), b"public stage", 0, None, &fault)?;
        } else {
            super::put_with_fault(root.path(), b"ordinary stage", 0, None, &fault)?;
        }
    }
    Ok(())
}

#[test]
fn in_place_publication_reserves_and_classifies_without_canonical_proof() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("raw.log");
    let pins = pins::Pins::for_project(dir.path())?;
    for (bytes, text) in [
        (b"text".as_slice(), true),
        (b"text\0tail".as_slice(), false),
    ] {
        std::fs::write(&path, bytes)?;
        let (sha, size) = reserve_in_place(dir.path(), &path)?;
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(sha.text_classification(), Some(text));
        assert_eq!(pins.count(&sha), 1);
        assert!(!sha.published_canonical());
        assert!(!object_path(dir.path(), &sha)?.exists());
        let restored: ObjectHash = serde_json::from_str(&serde_json::to_string(&sha)?)?;
        assert!(restored.reservation().is_none());
        assert_eq!(restored.text_classification(), None);
        assert!(!restored.published_canonical());
        let digest = sha.to_string();
        drop(sha);
        assert_eq!(pins.count(&digest), 0);
        let materialized = put_checked(dir.path(), bytes, 0, None)?;
        assert!(materialized.published_canonical());
    }
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&path, &link)?;
    assert!(reserve_in_place(dir.path(), &link).is_err());
    Ok(())
}

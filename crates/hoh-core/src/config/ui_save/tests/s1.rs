//! S0 review deferrals and AC-016-03 save safety. Product filesystem, no live agents.
use super::super::*;
use super::{accept_all, kb, write_config};
type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn s1_201_only_canonical_temp_names_are_owned() {
    for body in [
        "00123-0123456789abcdef-0",
        "123-DEADBEEF00000000-0",
        "123-0123456789abcdef-00",
        "symlink",
    ] {
        let name = format!("{TEMP_PREFIX}{body}{TEMP_SUFFIX}");
        assert_eq!(parse_own_temp_pid(&name), None, "{name}");
        assert!(!is_own_temp_name(&name));
    }
    assert_eq!(
        parse_own_temp_pid(&format!("{TEMP_PREFIX}123-0123456789abcdef-0{TEMP_SUFFIX}")),
        Some(123)
    );
}

#[test]
fn s1_202_mixed_endings_are_refused_without_touching_any_bytes() -> R {
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\r\n# mixed\n[ui]\r\nmouse = true\r\n";
    let path = write_config(dir.path(), original)?;
    let result = update_keybindings(
        dir.path(),
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
    );
    assert!(
        result.is_err(),
        "cannot silently normalize unrelated mixed-EOL bytes"
    );
    assert_eq!(std::fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn s1_203_inline_restore_preserves_every_other_byte() -> R {
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\nui = { mouse = false, keybindings = [{action='palette.open',scope='global',key='Ctrl+O'}] } # keep\n";
    let path = write_config(dir.path(), original)?;
    restore_default_keybindings(dir.path(), accept_all)?;
    assert_eq!(
        std::fs::read_to_string(path)?,
        "config_version = '1.0'\nui = { mouse = false } # keep\n"
    );
    Ok(())
}

#[test]
fn s1_203_inline_save_restore_roundtrip_preserves_other_keys_exactly() -> R {
    for original in [
        "config_version='1.0'\nui={ mouse = false, icons = 'ascii' } # keep\n",
        "config_version='1.0'\nui={mouse=false,icons='ascii'}",
    ] {
        let dir = tempfile::tempdir()?;
        let path = write_config(dir.path(), original)?;
        update_keybindings(
            dir.path(),
            &[kb("palette.open", "global", "Ctrl+O")],
            accept_all,
        )?;
        restore_default_keybindings(dir.path(), accept_all)?;
        assert_eq!(std::fs::read_to_string(path)?, original);
    }
    Ok(())
}

#[test]
fn s1_204_foreign_regular_temp_shape_is_never_cleaned() -> R {
    let dir = tempfile::tempdir()?;
    write_config(dir.path(), "config_version='1.0'\n")?;
    let foreign = dir.path().join(".hoh/config.toml.ui-save.symlink.tmp");
    std::fs::write(&foreign, "belongs to another writer")?;
    let file = std::fs::File::open(&foreign)?;
    file.set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))?;
    restore_default_keybindings(dir.path(), accept_all)?;
    assert_eq!(
        std::fs::read_to_string(foreign)?,
        "belongs to another writer"
    );
    Ok(())
}

#[test]
fn s1_012_inconsistent_snapshot_is_refused_before_writing() -> R {
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\n[ui]\nmouse = true\n";
    let path = write_config(dir.path(), original)?;
    let mut snapshot = read_snapshot::<String>(dir.path())?;
    snapshot.raw_bytes =
        Some(b"config_version = '1.0'\n# forged bytes\n[ui]\nmouse = true\n".to_vec());
    let result = save_keybindings_cas(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
    );
    assert!(result.is_err(), "caller-built snapshots must be validated");
    assert_eq!(std::fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn s1_204_intended_bindings_are_verified() -> R {
    let dir = tempfile::tempdir()?;
    write_config(dir.path(), "config_version = '1.0'\n")?;
    let snapshot = read_snapshot::<String>(dir.path())?;
    assert!(matches!(
        verify_edited_config(
            "config_version = '1.0'\n",
            &snapshot,
            &[kb("palette.open", "global", "Ctrl+O")],
            accept_all
        ),
        Err(UiSaveError::VerificationFailed(_))
    ));
    Ok(())
}

/// Sequential, not concurrent: a write that lands after the temp file is synced and before the final digest recheck
/// (the pre-rename recheck of decision Q8) is refused, the other write kept and no temp left. Real concurrency is
/// [`test_016_03_concurrent_hoh_writers_from_one_snapshot_commit_exactly_once`] and its process variant.
#[test]
fn test_016_03_cas_write_before_the_final_recheck_is_refused() -> R {
    let dir = tempfile::tempdir()?;
    let path = write_config(dir.path(), "config_version = '1.0'\n")?;
    let snapshot = read_snapshot::<String>(dir.path())?;
    let external = "config_version = '1.0'\n# concurrent writer wins before recheck\n";
    let result = save_keybindings_with_hook(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
        || std::fs::write(&path, external).unwrap(),
    );
    assert!(matches!(result, Err(UiSaveError::CasConflict { .. })));
    assert_eq!(std::fs::read_to_string(&path)?, external);
    assert_eq!(own_temps(dir.path())?, 0);
    Ok(())
}

fn own_temps(root: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    Ok(std::fs::read_dir(root.join(".hoh"))?
        .filter_map(Result::ok)
        .filter(|e| is_own_temp_name(&e.file_name().to_string_lossy()))
        .count())
}

/// What one HoH writer of a race did, and the change it meant to commit.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Raced {
    Ok,
    Conflict,
}

fn raced<E: std::fmt::Debug>(result: Result<SaveOutcome, UiSaveError<E>>) -> Raced {
    match result {
        Ok(_) => Raced::Ok,
        Err(UiSaveError::CasConflict { .. }) => Raced::Conflict,
        Err(other) => panic!("a racing save failed otherwise: {other:?}"),
    }
}

/// One trial of two HoH writers from one snapshot `snapshot`, released together: exactly one commits, and the file
/// holds that writer's change and nothing of the refused one (no lost update). `first`/`second` save and report;
/// `holds(config, i)` says whether writer i's change is in `config`.
fn race_once(
    root: &Path,
    first: &(dyn Fn() -> Raced + Sync),
    second: &(dyn Fn() -> Raced + Sync),
    holds: &dyn Fn(&Config, usize) -> bool,
) -> Result<[Raced; 2], Box<dyn std::error::Error>> {
    let gate = std::sync::Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            gate.wait();
            first()
        });
        let b = scope.spawn(|| {
            gate.wait();
            second()
        });
        [a.join(), b.join()]
    });
    let [Ok(a), Ok(b)] = outcomes else {
        return Err("a racing writer panicked".into());
    };
    let text = std::fs::read_to_string(root.join(FILE))?;
    let config = parse(&text)?;
    let committed: Vec<usize> = [a, b]
        .iter()
        .enumerate()
        .filter(|(_, r)| **r == Raced::Ok)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        committed.len(),
        1,
        "exactly one writer from one snapshot may commit: {a:?} {b:?}"
    );
    let winner = committed[0];
    assert!(holds(&config, winner), "the committed change is on disk");
    assert!(
        !holds(&config, 1 - winner),
        "the refused change is not on disk (no lost update)"
    );
    assert_eq!(own_temps(root)?, 0);
    Ok([a, b])
}

const TRIALS: usize = 200;

/// R-200 (decision Q8 re-judged): two HoH writers from the same snapshot, no hook, released together, for a bounded
/// number of trials, over an existing file and over an absent one. Every trial has exactly one Ok and no lost update.
#[test]
fn test_016_03_concurrent_hoh_writers_from_one_snapshot_commit_exactly_once() -> R {
    let ones = [
        vec![kb("palette.open", "global", "Ctrl+O")],
        vec![kb("palette.open", "global", "Ctrl+K")],
    ];
    for existing in [true, false] {
        for _ in 0..TRIALS {
            let dir = tempfile::tempdir()?;
            std::fs::create_dir_all(dir.path().join(".hoh"))?;
            if existing {
                write_config(dir.path(), "config_version = '1.0'\n[ui]\nmouse = false\n")?;
            }
            let snapshot = read_snapshot::<String>(dir.path())?;
            let save = |i: usize| {
                raced(save_keybindings_cas(
                    dir.path(),
                    &snapshot,
                    &ones[i],
                    accept_all,
                ))
            };
            race_once(dir.path(), &|| save(0), &|| save(1), &|c, i| {
                c.ui.keybindings == ones[i]
            })?;
        }
    }
    Ok(())
}

/// R-200: a keybindings save and a statusline save from the same snapshot share the one commit path (decision Q9):
/// exactly one commits and the other's change is not silently dropped.
#[test]
fn test_016_03_concurrent_keybindings_and_statusline_saves_commit_exactly_once() -> R {
    let bindings = vec![kb("palette.open", "global", "Ctrl+O")];
    for _ in 0..TRIALS {
        let dir = tempfile::tempdir()?;
        write_config(
            dir.path(),
            "config_version = '1.0'\n[ui]\nstatusline = 'standard'\n",
        )?;
        let snapshot = read_snapshot::<String>(dir.path())?;
        race_once(
            dir.path(),
            &|| {
                raced(save_keybindings_cas(
                    dir.path(),
                    &snapshot,
                    &bindings,
                    accept_all,
                ))
            },
            &|| {
                raced(save_statusline_cas::<String>(
                    dir.path(),
                    &snapshot,
                    "minimal",
                    None,
                ))
            },
            &|c, i| {
                if i == 0 {
                    c.ui.keybindings == bindings
                } else {
                    c.ui.statusline == "minimal"
                }
            },
        )?;
    }
    Ok(())
}

/// R-200: the same race between two processes (re-executions of this test). Each child reads its own snapshot of the
/// same file, says it is ready, and saves when the parent's go file appears; it writes what it got.
#[test]
fn test_016_03_concurrent_hoh_writer_processes_commit_exactly_once() -> R {
    const CHILD: &str = "HOH_M4T08S1_RACE_CHILD";
    if let Some(spec) = std::env::var_os(CHILD) {
        let spec = PathBuf::from(spec);
        let root = spec
            .parent()
            .ok_or("child spec has a parent")?
            .to_path_buf();
        let index: usize = spec
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("child-"))
            .ok_or("child index")?
            .parse()?;
        let snapshot = read_snapshot::<String>(&root)?;
        std::fs::write(root.join(format!("ready-{index}")), "")?;
        while !root.join("go").exists() {
            std::hint::spin_loop();
        }
        let key = ["Ctrl+O", "Ctrl+K"][index];
        let got = raced(save_keybindings_cas(
            &root,
            &snapshot,
            &[kb("palette.open", "global", key)],
            accept_all,
        ));
        std::fs::write(root.join(format!("result-{index}")), format!("{got:?}"))?;
        return Ok(());
    }
    const PROCESS_TRIALS: usize = 40;
    for _ in 0..PROCESS_TRIALS {
        let dir = tempfile::tempdir()?;
        write_config(dir.path(), "config_version = '1.0'\n[ui]\nmouse = false\n")?;
        let children = (0..2)
            .map(|i| {
                std::process::Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "config::ui_save::tests::s1::test_016_03_concurrent_hoh_writer_processes_commit_exactly_once",
                        "--test-threads=1",
                    ])
                    .env(CHILD, dir.path().join(format!("child-{i}")))
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let ready = std::time::Instant::now();
        while !(0..2).all(|i| dir.path().join(format!("ready-{i}")).exists()) {
            assert!(
                ready.elapsed() < std::time::Duration::from_secs(60),
                "children ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::fs::write(dir.path().join("go"), "")?;
        for child in children {
            let out = child.wait_with_output()?;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let got: Vec<String> = (0..2)
            .map(|i| std::fs::read_to_string(dir.path().join(format!("result-{i}"))))
            .collect::<Result<_, _>>()?;
        let committed: Vec<usize> = (0..2).filter(|i| got[*i] == "Ok").collect();
        assert_eq!(committed.len(), 1, "exactly one process commits: {got:?}");
        let on_disk = parse(&std::fs::read_to_string(dir.path().join(FILE))?)?;
        assert_eq!(
            on_disk.ui.keybindings,
            vec![kb(
                "palette.open",
                "global",
                ["Ctrl+O", "Ctrl+K"][committed[0]]
            )],
            "the committed process's change is on disk (no lost update)"
        );
        assert_eq!(own_temps(dir.path())?, 0);
    }
    Ok(())
}

/// R-200: when the snapshot saw no file, the rename may not replace one that appeared after the final recheck, even
/// one written by a writer that takes no lock (RENAME_NOREPLACE): refused, the other file kept, no temp left.
#[test]
fn test_016_03_absent_snapshot_never_replaces_a_file_created_before_rename() -> R {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".hoh"))?;
    let path = dir.path().join(FILE);
    let snapshot = read_snapshot::<String>(dir.path())?;
    let external = "config_version = '1.0'\n# created by another editor after the recheck\n";
    let result = save_keybindings_with_seams(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
        Seams {
            before_cas_check: &mut || {},
            before_rename: &mut || std::fs::write(&path, external).unwrap(),
            sync_file: &mut |file: &std::fs::File| file.sync_all(),
            sync_dir: &mut sync_directory,
        },
    );
    assert!(
        matches!(
            result,
            Err(UiSaveError::CasConflict {
                expected: None,
                actual: Some(_)
            })
        ),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(&path)?, external);
    assert_eq!(own_temps(dir.path())?, 0);
    Ok(())
}

/// R-203: the temp file is synced strictly before rename(2): when its fsync runs, the target still holds the original
/// bytes, and the synced file is the inode that then becomes the target.
#[test]
fn test_016_03_temp_fsync_completes_before_rename() -> R {
    use std::os::unix::fs::MetadataExt as _;
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\n[ui]\nmouse = false\n";
    let path = write_config(dir.path(), original)?;
    let snapshot = read_snapshot::<String>(dir.path())?;
    let mut synced = Vec::new();
    save_keybindings_with_seams(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
        Seams {
            before_cas_check: &mut || {},
            before_rename: &mut || {},
            sync_file: &mut |file: &std::fs::File| {
                synced.push((file.metadata()?.ino(), std::fs::read_to_string(&path)?));
                file.sync_all()
            },
            sync_dir: &mut sync_directory,
        },
    )?;
    assert_eq!(synced.len(), 1, "the temp file is synced once");
    assert_eq!(
        synced[0].1, original,
        "synced before the rename replaced the target"
    );
    assert_eq!(
        synced[0].0,
        std::fs::metadata(&path)?.ino(),
        "the synced file is the one renamed into place"
    );
    assert_eq!(
        parse(&std::fs::read_to_string(&path)?)?.ui.keybindings,
        vec![kb("palette.open", "global", "Ctrl+O")]
    );
    Ok(())
}

/// R-203: a failing temp fsync leaves the target byte-identical and removes the temp.
#[test]
fn test_016_03_temp_fsync_failure_keeps_the_target_and_removes_the_temp() -> R {
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\n[ui]\nmouse = false\n";
    let path = write_config(dir.path(), original)?;
    let snapshot = read_snapshot::<String>(dir.path())?;
    let result = save_keybindings_with_seams(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
        Seams {
            before_cas_check: &mut || {},
            before_rename: &mut || {},
            sync_file: &mut |_: &std::fs::File| {
                Err(std::io::Error::other("injected temp fsync failure"))
            },
            sync_dir: &mut sync_directory,
        },
    );
    assert!(matches!(result, Err(UiSaveError::Io(_))), "{result:?}");
    assert_eq!(std::fs::read_to_string(&path)?, original);
    assert_eq!(own_temps(dir.path())?, 0);
    Ok(())
}

/// R-204 (S0-202 for the statusline caller of the same API): mixed line endings are refused, no byte changed.
#[test]
fn s1_204_statusline_refuses_mixed_endings_without_touching_any_bytes() -> R {
    let dir = tempfile::tempdir()?;
    let original = "config_version = '1.0'\r\n# mixed\n[ui]\r\nmouse = true\r\n";
    let path = write_config(dir.path(), original)?;
    let result = update_statusline::<String>(dir.path(), "minimal", None);
    assert!(result.is_err(), "{result:?}");
    assert_eq!(std::fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn test_016_03_crash_after_temp_fsync_leaves_only_complete_original_and_temp() -> R {
    const CHILD: &str = "HOH_M4T08S1_CRASH_PROJECT";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let snapshot = read_snapshot::<String>(&root)?;
        save_keybindings_with_hook(
            &root,
            &snapshot,
            &[kb("palette.open", "global", "Ctrl+O")],
            accept_all,
            || {
                // Real fatal signal to this re-executed test only; no production fault switch.
                let pid = std::process::id();
                assert!(pid > 1);
                let identity = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
                std::fs::write(root.join("child-identity"), identity.as_bytes()).unwrap();
                assert_eq!(
                    std::fs::read_to_string(format!("/proc/{pid}/stat"))
                        .unwrap()
                        .rsplit(')')
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(19),
                    identity
                        .rsplit(')')
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(19)
                );
                rustix::process::kill_process(
                    rustix::process::getpid(),
                    rustix::process::Signal::KILL,
                )
                .unwrap();
            },
        )?;
        panic!("SIGKILL must not return");
    }
    let dir = tempfile::Builder::new()
        .prefix("m4t08s1-crash-")
        .tempdir()?;
    let original = "config_version = '1.0'\n# original intact\n[ui]\nmouse = false\n";
    let path = write_config(dir.path(), original)?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "config::ui_save::tests::s1::test_016_03_crash_after_temp_fsync_leaves_only_complete_original_and_temp", "--nocapture"])
        .env(CHILD, dir.path()).output()?;
    use std::os::unix::process::ExitStatusExt as _;
    assert_eq!(
        output.status.signal(),
        Some(9),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.path().join("child-identity").is_file());
    assert_eq!(std::fs::read_to_string(path)?, original);
    let files = std::fs::read_dir(dir.path().join(".hoh"))?.collect::<Result<Vec<_>, _>>()?;
    let temps: Vec<_> = files
        .iter()
        .filter(|e| is_own_temp_name(&e.file_name().to_string_lossy()))
        .collect();
    assert_eq!(temps.len(), 1, "one fsynced uncommitted temp");
    assert!(files.iter().all(|e| e.file_name() == "config.toml"
        || e.file_name() == ".gitignore"
        || is_own_temp_name(&e.file_name().to_string_lossy())));
    let temporary = std::fs::read_to_string(temps[0].path())?;
    assert_eq!(
        parse(&temporary)?.ui.keybindings,
        vec![kb("palette.open", "global", "Ctrl+O")]
    );
    Ok(())
}

#[test]
fn s1_204_permission_denied_probe_keeps_the_owner_alive() {
    assert!(pid_probe_is_alive(Err(rustix::io::Errno::PERM)));
    assert!(pid_probe_is_alive(Ok(())));
    assert!(!pid_probe_is_alive(Err(rustix::io::Errno::SRCH)));
    assert!(pid_probe_is_alive(Err(rustix::io::Errno::IO)));
}

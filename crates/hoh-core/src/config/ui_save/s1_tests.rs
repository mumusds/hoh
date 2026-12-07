//! S0 review deferrals and AC-016-03 save safety. Product filesystem, no live agents.
use super::tests::{accept_all, kb, write_config};
use super::*;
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

#[test]
fn test_016_03_cas_concurrent_writer_after_temp_fsync_is_refused() -> R {
    let dir = tempfile::tempdir()?;
    let path = write_config(dir.path(), "config_version = '1.0'\n")?;
    let snapshot = read_snapshot::<String>(dir.path())?;
    let external = "config_version = '1.0'\n# concurrent writer wins before recheck\n";
    let result = save_keybindings_with_hook(
        dir.path(),
        &snapshot,
        &[kb("palette.open", "global", "Ctrl+O")],
        accept_all,
        || {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| std::fs::write(&path, external).unwrap())
                    .join()
                    .unwrap();
            });
        },
    );
    assert!(matches!(result, Err(UiSaveError::CasConflict { .. })));
    assert_eq!(std::fs::read_to_string(&path)?, external);
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap())?
            .filter_map(Result::ok)
            .filter(|e| is_own_temp_name(&e.file_name().to_string_lossy()))
            .count(),
        0
    );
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
        .args(["--exact", "config::ui_save::s1_tests::test_016_03_crash_after_temp_fsync_leaves_only_complete_original_and_temp", "--nocapture"])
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

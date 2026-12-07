//! AC-016-03, real PTY/client/host with T07's scripted-agent harness (product, not live).
use super::*;

fn shown(client: &Client) -> R<String> {
    pty::snapshot(&client.pty.output(), ROWS, COLS)
}

fn choose(client: &mut Client, shortcut: &[u8], label: &str) -> R {
    client.send(shortcut)?;
    assert!(shown(client)?.contains("命令面板"));
    for _ in 0..40 {
        if shown(client)?
            .lines()
            .any(|row| row.contains(&format!("> {label}")))
        {
            return client.send(b"\r");
        }
        client.send(b"\x1b[B")?;
    }
    Err(format!("palette action not reachable: {label}").into())
}

fn bind(client: &mut Client, shortcut: &[u8], line: &str) -> R {
    choose(client, shortcut, "键位设置")?;
    client.send(line.as_bytes())?;
    client.send(b"\r")?;
    assert!(shown(client)?.contains("键位已保存"), "{}", shown(client)?);
    Ok(())
}

#[test]
fn test_016_03_keys_completion_focus_save_restart_restore() -> R {
    let fixture = Fixture::with_ui(
        "# UI comment preserved\n[ui]\nmouse = false\nmode_cycle = ['BUILD','PLAN']\n",
    )?;
    let path = fixture.world.project().join(hoh_core::config::FILE);
    let original = std::fs::read_to_string(&path)?;
    let mut client = fixture.open("m4t08s1-completion")?;
    client.send(b"/he\t")?;
    assert_eq!(client.draft()?, "/help");
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.send(b"\x03/\t")?;
    assert_eq!(client.draft()?, "/");
    assert!(shown(&client)?.contains("焦点 list"));
    client.send(b"\x1b")?;
    assert_eq!(client.draft()?, "/");
    client.send(b"\x03? / f y n")?;
    assert_eq!(client.draft()?, "? / f y n");
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 list"));
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 editor"));
    client.send(b"\x10\t")?;
    assert!(shown(&client)?.contains("> 团队"), "dialog Tab focus");
    client.send(b"\x1b")?;
    assert_eq!(client.draft()?, "? / f y n");
    // The CAS snapshot belongs to the open dialog. An external edit must survive refusal.
    choose(&mut client, b"\x10", "键位设置")?;
    let external = format!("{original}# concurrent edit preserved\n");
    std::fs::write(&path, &external)?;
    client.send(b"palette.open global Ctrl+O\r")?;
    assert!(shown(&client)?.contains("concurrently"));
    assert_eq!(std::fs::read_to_string(&path)?, external);
    client.send(b"\x1b")?;
    bind(&mut client, b"\x10", "palette.open global Ctrl+O")?;
    bind(&mut client, b"\x0f", "list.search list Ctrl+F")?;
    bind(&mut client, b"\x0f", "mode.cycle global Ctrl+T")?;
    assert_eq!(client.draft()?, "? / f y n");
    client.send(b"\x10")?;
    assert!(
        !shown(&client)?.contains("命令面板"),
        "old palette key removed"
    );
    client.send(b"\t\x06")?;
    assert!(shown(&client)?.contains("列表搜索"));
    client.send(b"\x1b")?;
    client.send(b"\x1b")?;
    assert_eq!(client.draft()?, "? / f y n");
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.close()?;
    drop(client);
    let mut client = fixture.open("m4t08s1-restart")?;
    client.send(b"\x0f")?;
    let palette = shown(&client)?;
    assert!(palette.contains("命令面板") && palette.contains("Ctrl+O"));
    client.send(b"\x1b")?;
    client.no_bound_commands()?;
    fixture.untouched()?;
    choose(&mut client, b"\x0f", "恢复默认键位")?;
    assert_eq!(
        std::fs::read_to_string(&path)?,
        external,
        "only overrides removed, all other bytes retained"
    );
    client.send(b"\x10")?;
    assert!(shown(&client)?.contains("命令面板"));
    client.send(b"\x1b")?;
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.close()?;
    Ok(())
}

#[test]
fn test_016_03_mode_order_and_ui_saves_preserve_host_identity() -> R {
    let fixture = Fixture::with_ui(
        "# mode order preserved\n[ui]\nmouse = false\nmode_cycle = ['BUILD','PLAN']\n",
    )?;
    let path = fixture.world.project().join(hoh_core::config::FILE);
    let original = std::fs::read(&path)?;
    let identity_sql = format!(
        "SELECT a.attempt_id,a.role_epoch,a.config_revision FROM attempts a JOIN tasks t ON t.task_id=a.task_id WHERE t.run_id={} AND t.role='developer' ORDER BY a.attempt_id",
        quote(&fixture.run)
    );
    let identity = fixture.world.rows(&identity_sql)?;
    let roles_sql = format!(
        "SELECT role,role_epoch,config_revision FROM role_bindings WHERE run_id={} ORDER BY role",
        quote(&fixture.run)
    );
    let roles = fixture.world.rows(&roles_sql)?;
    let snapshot_sql = format!(
        "SELECT config_snapshot_json FROM runs WHERE run_id={}",
        quote(&fixture.run)
    );
    let snapshot = fixture.world.query(&snapshot_sql)?;
    let team_count = fixture
        .world
        .query("SELECT count(*) FROM commands WHERE kind='ConfigureTeam'")?;
    let revision = fixture
        .world
        .query("SELECT max(revision) FROM team_revisions")?;
    let mut client = fixture.open("m4t08s1-host-save")?;
    bind(&mut client, b"\x10", "mode.cycle global Ctrl+T")?;
    bind(&mut client, b"\x10", "palette.open global Ctrl+O")?;
    // StartRun is the real sync_config entry; save itself must not issue any POST.
    client.no_bound_commands()?;
    fixture.runtime.block_on(world::start_run(
        fixture.host.as_ref().ok_or("host")?,
        "s1-sync-after-save",
        "fixture sync",
    ))?;
    assert_eq!(
        fixture
            .world
            .query("SELECT count(*) FROM commands WHERE kind='ConfigureTeam'")?,
        team_count
    );
    assert_eq!(
        fixture
            .world
            .query("SELECT max(revision) FROM team_revisions")?,
        revision
    );
    assert_eq!(fixture.world.rows(&identity_sql)?, identity);
    assert_eq!(fixture.world.rows(&roles_sql)?, roles);
    assert_eq!(fixture.world.query(&snapshot_sql)?, snapshot);
    client.close()?;
    drop(client);
    let mut client = fixture.open("m4t08s1-mode-restart")?;
    client.send(b"\x1b[Z")?;
    assert_eq!(
        fixture
            .world
            .query("SELECT count(*) FROM commands WHERE kind='SetMode'")?,
        "0",
        "old mode key removed"
    );
    client.send(b"\x14")?;
    fixture.world.wait(
        "SELECT count(*) FROM commands WHERE kind='SetMode'",
        "1",
        WAIT,
    )?;
    client.fence()?;
    client.send(b"\x14")?;
    fixture.world.wait(
        "SELECT count(*) FROM commands WHERE kind='SetMode'",
        "2",
        WAIT,
    )?;
    let modes = fixture.world.rows("SELECT json_extract(payload_json,'$.mode') AS mode FROM commands WHERE kind='SetMode' ORDER BY rowid")?;
    assert_eq!(modes, vec![json!({"mode":"BUILD"}), json!({"mode":"PLAN"})]);
    choose(&mut client, b"\x0f", "恢复默认键位")?;
    assert_eq!(std::fs::read(&path)?, original);
    fixture.runtime.block_on(world::start_run(
        fixture.host.as_ref().ok_or("host")?,
        "s1-sync-after-reset",
        "fixture sync reset",
    ))?;
    assert_eq!(
        fixture
            .world
            .query("SELECT count(*) FROM commands WHERE kind='ConfigureTeam'")?,
        team_count
    );
    assert_eq!(
        fixture
            .world
            .query("SELECT max(revision) FROM team_revisions")?,
        revision
    );
    assert_eq!(fixture.world.rows(&identity_sql)?, identity);
    assert_eq!(fixture.world.rows(&roles_sql)?, roles);
    assert_eq!(fixture.world.query(&snapshot_sql)?, snapshot);
    assert_eq!(
        fixture.world.query(
            "SELECT count(*) FROM commands WHERE kind IN ('SendInput','PauseRun','CancelRun')"
        )?,
        "0"
    );
    client.send(b"\x10")?;
    assert!(shown(&client)?.contains("命令面板"));
    client.close()?;
    Ok(())
}

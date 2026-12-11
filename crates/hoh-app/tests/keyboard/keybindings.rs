//! AC-016-03, real PTY/client/host with T07's scripted-agent harness (product, not live).
use super::*;

fn shown(client: &Client) -> R<String> {
    let screen = pty::snapshot(&client.pty.output(), ROWS, COLS)?;
    if let Some(root) = std::env::var_os("HOH_S1_EVIDENCE") {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let at = PathBuf::from(root).join(&client.label);
        std::fs::create_dir_all(&at)?;
        std::fs::write(
            at.join(format!(
                "screen-{:04}.txt",
                SEQ.fetch_add(1, Ordering::Relaxed)
            )),
            &screen,
        )?;
    }
    Ok(screen)
}

/// Read-only product facts beside the raw PTY stream, never live-agent evidence.
fn audit(fixture: &Fixture, phase: &str) -> R {
    let Some(root) = std::env::var_os("HOH_S1_EVIDENCE") else {
        return Ok(());
    };
    let at = PathBuf::from(root).join("checkpoints");
    std::fs::create_dir_all(&at)?;
    let run = quote(&fixture.run);
    let facts = json!({
        "phase": phase, "source": "product-client-host/scripted-agent-fixture", "run_id": fixture.run,
        "commands": fixture.world.rows("SELECT kind,count(*) AS count FROM commands GROUP BY kind ORDER BY kind")?,
        "team_revisions": fixture.world.rows("SELECT revision,json_extract(config_json,'$.source') AS source FROM team_revisions ORDER BY revision")?,
        "bindings": fixture.world.rows(&format!("SELECT role,role_epoch,config_revision FROM role_bindings WHERE run_id={run} ORDER BY role"))?,
        "attempts": fixture.world.rows(&format!("SELECT a.attempt_id,a.role_epoch,a.config_revision FROM attempts a JOIN tasks t ON t.task_id=a.task_id WHERE t.run_id={run} ORDER BY a.attempt_id"))?,
        "run_snapshot": fixture.world.query(&format!("SELECT config_snapshot_json FROM runs WHERE run_id={run}"))?,
        "config_text": std::fs::read_to_string(fixture.world.project().join(hoh_core::config::FILE))?
    });
    std::fs::write(
        at.join(format!("{phase}.json")),
        serde_json::to_vec_pretty(&facts)?,
    )?;
    Ok(())
}

/// The highest event seq (`#N kind ...` rows) on `screen`: where the body is reading.
fn newest_event(screen: &str) -> R<u64> {
    screen
        .lines()
        .filter_map(|line| {
            let digits: String = line
                .trim_start()
                .strip_prefix('#')?
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().ok()
        })
        .max()
        .ok_or_else(|| format!("no event row on screen: {screen}").into())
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

#[allow(dead_code)] // Registered by tui_pty; the shared keyboard module also compiles in tui_matrix.
pub(crate) fn test_016_03_keys_completion_focus_save_restart_restore() -> R {
    let fixture = Fixture::with_ui(
        "# UI comment preserved\n[ui]\nmouse = false\nmode_cycle = ['BUILD','PLAN']\n[budget]\nmax_iterations = 100\n",
    )?;
    let path = fixture.world.project().join(hoh_core::config::FILE);
    let original = std::fs::read_to_string(&path)?;
    audit(&fixture, "keys-before")?;
    let prompt_path = fixture.world.project().join(".hoh/prompts/developer.md");
    std::fs::create_dir_all(prompt_path.parent().ok_or("prompt parent")?)?;
    let prompt = "# Fixture developer Prompt\nKeep this customization byte for byte.\n";
    std::fs::write(&prompt_path, prompt)?;
    let mut client = fixture.open("m4t08s1-completion")?;
    client.send(b"/he\t")?;
    assert_eq!(client.draft()?, "/help");
    assert!(
        shown(&client)?.contains("> 焦点 editor"),
        "completion keeps the editor focus"
    );
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.send(b"\x03/\t")?;
    assert_eq!(client.draft()?, "/");
    assert!(shown(&client)?.contains("焦点 list"));
    client.escaped()?;
    assert_eq!(client.draft()?, "/");
    client.send(b"\x03? / f y n")?;
    assert_eq!(client.draft()?, "? / f y n");
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 list"));
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 editor"));
    client.send(b"\x10\t")?;
    assert!(shown(&client)?.contains("> 团队"), "dialog Tab focus");
    client.escaped()?;
    assert_eq!(client.draft()?, "? / f y n");
    // The CAS snapshot belongs to the open dialog. An external edit must survive refusal.
    choose(&mut client, b"\x10", "键位设置")?;
    let external = format!("{original}# concurrent edit preserved\n");
    std::fs::write(&path, &external)?;
    client.send(b"palette.open global Ctrl+O\r")?;
    assert!(shown(&client)?.contains("concurrently"));
    assert_eq!(std::fs::read_to_string(&path)?, external);
    client.escaped()?;
    bind(&mut client, b"\x10", "palette.open global Ctrl+O")?;
    bind(&mut client, b"\x0f", "list.search list Ctrl+F")?;
    bind(&mut client, b"\x0f", "mode.cycle global Ctrl+T")?;
    audit(&fixture, "keys-after-save")?;
    assert_eq!(client.draft()?, "? / f y n");
    client.send(b"\x10")?;
    assert!(
        !shown(&client)?.contains("命令面板"),
        "old palette key removed"
    );
    client.send(b"\x0e")?;
    let before = shown(&client)?;
    let anchor = before
        .lines()
        .find(|line| line.contains("锚 "))
        .ok_or("visible original anchor")?
        .trim()
        .to_owned();
    let tail = newest_event(&before)?;
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 list"));
    // List focus moves the reading position (PageUp twice), so restoring it on Esc is observable.
    client.send(b"\x1b[5~\x1b[5~")?;
    let moved = newest_event(&shown(&client)?)?;
    assert!(moved < tail, "list focus scrolled: #{moved} < #{tail}");
    client.send(b"\x06")?;
    assert!(shown(&client)?.contains("列表搜索"));
    client.escaped()?;
    client.escaped()?;
    assert_eq!(client.draft()?, "? / f y n");
    let after = shown(&client)?;
    assert!(
        newest_event(&after)? >= tail,
        "Esc returned to the original reading position: {after}"
    );
    assert!(
        after.lines().any(|line| line.trim() == anchor),
        "Esc restored the original anchor"
    );
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.close()?;
    drop(client);
    let mut client = fixture.open("m4t08s1-restart")?;
    client.send(b"\x0f")?;
    let palette = shown(&client)?;
    assert!(palette.contains("命令面板") && palette.contains("Ctrl+O"));
    client.escaped()?;
    // TEST-016-03 tail (Q7, A2): one Ctrl+F opens list search. list.search is
    // list-scoped, so focus the list first (the same Tab this test already uses)
    // and press Ctrl+F once. Tab then Ctrl+F is the accepted fallback.
    client.send(b"\t")?;
    assert!(shown(&client)?.contains("焦点 list"), "{}", shown(&client)?);
    client.send(b"\x06")?;
    assert!(shown(&client)?.contains("列表搜索"), "{}", shown(&client)?);
    client.escaped()?;
    client.no_bound_commands()?;
    fixture.untouched()?;
    choose(&mut client, b"\x0f", "恢复默认键位")?;
    assert_eq!(
        std::fs::read_to_string(&path)?,
        external,
        "only overrides removed, all other bytes retained"
    );
    assert_eq!(std::fs::read_to_string(&prompt_path)?, prompt);
    audit(&fixture, "keys-after-reset")?;
    client.send(b"\x10")?;
    assert!(shown(&client)?.contains("命令面板"));
    client.escaped()?;
    client.no_bound_commands()?;
    fixture.untouched()?;
    client.close()?;
    Ok(())
}

#[allow(dead_code)] // Registered by tui_pty; the shared keyboard module also compiles in tui_matrix.
pub(crate) fn test_016_03_mode_order_and_ui_saves_preserve_host_identity() -> R {
    let fixture = Fixture::with_ui(
        "# mode order preserved\n[ui]\nmouse = false\nmode_cycle = ['BUILD','PLAN']\n[budget]\nmax_iterations = 100\n",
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
    audit(&fixture, "host-before")?;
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
    audit(&fixture, "host-after-save-sync")?;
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
    // T07 Fixture starts in BUILD; configured [BUILD, PLAN] therefore cycles PLAN, then BUILD.
    let modes = fixture.world.rows("SELECT json_extract(payload_json,'$.mode') AS mode FROM commands WHERE kind='SetMode' ORDER BY rowid")?;
    assert_eq!(modes, vec![json!({"mode":"PLAN"}), json!({"mode":"BUILD"})]);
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
    audit(&fixture, "host-after-reset-sync")?;
    client.send(b"\x10")?;
    assert!(shown(&client)?.contains("命令面板"));
    client.close()?;
    Ok(())
}

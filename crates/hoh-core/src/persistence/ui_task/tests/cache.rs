use super::*;

#[test]
fn s5_impl5_704_ui_task_warm_second_read_compiles_nothing() -> R {
    let fixture = db()?;
    add_task(&fixture, "t", "RUNNING", "developer", 1, 1)?;
    add_attempt(&fixture, "a", "t", "RUNNING", Some("2026-11-29T00:00:00Z"))?;
    let h = crate::persistence::commands::max_seq(&fixture)?;
    let (_dir, conn) = crate::persistence::query_sql::tests::configured_copy(&fixture)?;
    conn.execute_batch("BEGIN")?;
    let mut cold = QueryStats::default();
    let first = ui_task_in_counted(&conn, "r1", h, &mut cold)?;
    assert!(first.is_some());
    let mut warm = QueryStats::default();
    assert_eq!(ui_task_in_counted(&conn, "r1", h, &mut warm)?, first);
    assert!(cold.compiled_statements > 0);
    eprintln!("S5D_CACHE ui_task cold={cold:?} warm={warm:?}");
    assert_eq!(warm.compiled_statements, 0);
    conn.execute_batch("COMMIT")?;
    Ok(())
}

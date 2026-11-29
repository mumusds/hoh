use super::*;

#[test]
fn s5_impl5_704_evidence_warm_second_page_compiles_nothing() -> R {
    let (fixture, _, _) = seed_evidence_scale(1000, "filler_events_dense")?;
    let (_dir, conn) = crate::persistence::query_sql::tests::configured_copy(&fixture)?;
    let (first, cold) = query_with_stats(&conn, "r1", None, None, 1, None).expect("query page");
    let cursor = first.next_cursor.expect("multiple evidence pages");
    let (second, warm) =
        query_with_stats(&conn, "r1", None, None, 1, Some(&cursor)).expect("query page");
    assert_eq!(second.items.len(), 1);
    assert!(cold.compiled_statements > 0);
    eprintln!("S5D_CACHE evidence cold={cold:?} warm={warm:?}");
    assert_eq!(warm.compiled_statements, 0);
    Ok(())
}

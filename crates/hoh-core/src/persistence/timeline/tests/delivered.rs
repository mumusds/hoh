//! S5B-F1 (REQ-015, REQ-064): an accepted text has no Attempt in its own event; the Timeline of an Attempt, and of its
//! session, adds it by the committed delivery at or below H, in the order of the message's own seq.
use super::*;

/// Run r1 (and a second run) with the developer's attempts A1, A2 and A3 in session `s` and B1 of the reviewer in
/// session `sb`, each created in its session; no input yet.
fn world() -> R<Connection> {
    let conn = seeded_db()?;
    conn.execute_batch(
        "INSERT INTO specs VALUES('spec','p',printf('%064d',0),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r2','p','spec','RUNNING','BUILD','now');
         INSERT INTO sessions VALUES('s','codex','developer',NULL,NULL,'fixture','{}'),('sb','codex','reviewer',NULL,NULL,'fixture','{}');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
           ('t','r1','spec','RUNNING','developer',1,0),('tb','r1','spec','RUNNING','reviewer',0,1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,session_id) VALUES
           ('A1','t','FAILED',7,1,1,'s'),('A2','t','RUNNING',7,1,1,'s'),('A3','t','FAILED',7,1,1,'s'),
           ('B1','tb','RUNNING',2,1,1,'sb');",
    )?;
    Ok(conn)
}

fn fact(conn: &Connection, id: &str, kind: &str, payload: &Value) -> R<i64> {
    insert_indexed(conn, id, Some("r1"), kind, payload)
}

/// The two events of one accepted text, as one transaction of the store writes them; the message's seq.
fn accepted(conn: &Connection, input: &str, role: &str, epoch: i64, text: &str) -> R<i64> {
    fact(
        conn,
        &format!("{input}/queued"),
        "input.queued",
        &json!({"input_id":input,"kind":"STEER","to":"QUEUED","target_role":role,"role_epoch":epoch}),
    )?;
    fact(
        conn,
        &format!("{input}/public"),
        "public.message",
        &json!({"block_id":format!("block-{input}"),"input_id":input,"speaker":"user","role":role,"role_epoch":epoch,
            "attempt_id":null,"session_id":null,"stream":"text","first_offset":0,"text":text,"complete":true}),
    )
}

fn delivered(conn: &Connection, input: &str, attempt: &str) -> R<i64> {
    fact(
        conn,
        &format!("{input}/delivered"),
        "input.delivered",
        &json!({"input_id":input,"from":"QUEUED","to":"DELIVERED","attempt_id":attempt}),
    )
}

fn moved(conn: &Connection, attempt: &str, to: &str) -> R<i64> {
    fact(
        conn,
        &format!("{attempt}/{to}"),
        "attempt.moved",
        &json!({"attempt_id":attempt,"task_id":"t","to":to}),
    )
}

/// One message of the agent in `attempt`, of the session it runs in.
fn output(conn: &Connection, attempt: &str, session: &str, n: usize) -> R<i64> {
    fact(
        conn,
        &format!("{attempt}/m{n}"),
        "public.message",
        &json!({"block_id":format!("{attempt}-m{n}"),"speaker":"assistant","attempt_id":attempt,"role":"developer",
            "role_epoch":7,"session_id":session,"text":format!("output {n}")}),
    )
}

/// What the client's Focus asks (`FocusQuery::for_attempt`) for A1's binding, for `attempt`.
fn focus(attempt: &str, h: i64) -> TimelineFilter {
    TimelineFilter {
        run_id: Some("r1".into()),
        level: Some(Layer::Agent),
        role: Some("developer".into()),
        role_epoch: Some(7),
        attempt_id: Some(attempt.into()),
        session_id: Some("s".into()),
        watermark: Some(h),
        limit: 100,
        ..Default::default()
    }
}

/// Every page of `filter`, in order: each page's items, no page over its limit or the 256 KiB body.
fn pages(conn: &Connection, filter: &TimelineFilter) -> R<Vec<Vec<BlockDescriptor>>> {
    let route = if filter.run_id.is_some() {
        "run_timeline"
    } else {
        "project_timeline"
    };
    let mut filter = filter.clone();
    let mut out = Vec::new();
    loop {
        let page = query(conn, route, &filter).map_err(|e| format!("{filter:?}: {e:?}"))?;
        assert!(page.items.len() <= filter.limit);
        assert!(serde_json::to_vec(&page.items)?.len() <= MAX_PAGE_BODY_BYTES);
        out.push(page.items);
        assert!(out.len() < 1000, "no progress: {filter:?}");
        filter.cursor = page.next_cursor;
        if filter.cursor.is_none() {
            return Ok(out);
        }
    }
}

fn seqs(pages: &[Vec<BlockDescriptor>]) -> Vec<i64> {
    pages.iter().flatten().map(|b| b.seq).collect()
}

fn ids(pages: &[Vec<BlockDescriptor>]) -> Vec<String> {
    pages.iter().flatten().map(|b| b.block_id.clone()).collect()
}

/// AC-015-03, CR-028 (分类表, public.message): A1's timeline from below the delivery's seq has no block of the text; from
/// the delivery on it has it once, at the message's own place, named with the Attempt and session it went to.
#[test]
fn s5b_f1_a_text_is_in_the_attempt_from_its_delivery_on_and_nowhere_before() -> R {
    let conn = world()?;
    let first = output(&conn, "A1", "s", 0)?;
    let early = accepted(&conn, "early", "developer", 7, "the same text")?;
    let second = output(&conn, "A1", "s", 1)?;
    let twin = accepted(&conn, "twin", "developer", 7, "the same text")?;
    let before = output(&conn, "A1", "s", 2)?;
    let d_twin = delivered(&conn, "twin", "A1")?;
    let d_early = delivered(&conn, "early", "A1")?;
    let last = output(&conn, "A1", "s", 3)?;
    for (h, want) in [
        (before, vec![first, second, before]),
        (d_twin, vec![first, second, twin, before]),
        (d_early, vec![first, early, second, twin, before]),
        (last, vec![first, early, second, twin, before, last]),
    ] {
        assert_eq!(seqs(&pages(&conn, &focus("A1", h))?), want, "H={h}");
        assert!(
            pages(&conn, &focus("A2", h))?.concat().is_empty(),
            "another Attempt of the same binding, H={h}"
        );
    }
    let all = pages(&conn, &focus("A1", last))?.concat();
    assert_eq!(
        (all[1].block_id.as_str(), all[3].block_id.as_str()),
        ("block-early", "block-twin"),
        "two inputs of one text are two blocks"
    );
    for block in [&all[1], &all[3]] {
        assert_eq!(block.attempt_id.as_deref(), Some("A1"), "{block:?}");
        assert_eq!(block.session_id.as_deref(), Some("s"), "{block:?}");
        assert_eq!(
            (block.role.as_deref(), block.role_epoch),
            (Some("developer"), Some(7)),
            "{block:?}"
        );
        assert_eq!(block.summary, "the same text");
    }
    // The role's timeline keeps the event's own identity.
    let mut role = focus("A1", last);
    (role.attempt_id, role.session_id) = (None, None);
    let of_role = pages(&conn, &role)?.concat();
    let block = of_role
        .iter()
        .find(|b| b.seq == early)
        .ok_or("the role's block")?;
    assert_eq!(
        (block.attempt_id.clone(), block.session_id.clone()),
        (None, None)
    );
    Ok(())
}

/// A text that is queued, reserved for an Attempt that never started, refused, or reported to no Attempt is in no
/// Attempt's timeline; its role's has it.
#[test]
fn s5b_f1_a_text_without_a_delivery_is_in_no_attempt() -> R {
    let conn = world()?;
    output(&conn, "A1", "s", 0)?;
    let mut role_only = Vec::new();
    for input in ["queued", "rejected", "reserved", "moved"] {
        role_only.push(accepted(&conn, input, "developer", 7, input)?);
    }
    fact(
        &conn,
        "rejected/rejected",
        "input.rejected",
        &json!({"input_id":"rejected","to":"REJECTED","attempt_id":"A1","reason":"UNKNOWN_DELIVERY"}),
    )?;
    for kind in ["input.reserved", "input.released"] {
        fact(
            &conn,
            kind,
            kind,
            &json!({"input_id":"reserved","attempt_id":"A1","reason":"attempt_not_started"}),
        )?;
    }
    fact(
        &conn,
        "moved/moved",
        "input.moved",
        &json!({"input_id":"moved","from":"QUEUED","to":"DELIVERED"}),
    )?;
    let h = output(&conn, "A1", "s", 1)?;
    for attempt in ["A1", "A2", "A3"] {
        let shown = ids(&pages(&conn, &focus(attempt, h))?);
        assert!(
            shown.iter().all(|id| !id.starts_with("block-")),
            "{attempt}: {shown:?}"
        );
    }
    let mut role = focus("A1", h);
    (role.attempt_id, role.session_id) = (None, None);
    let of_role = seqs(&pages(&conn, &role)?);
    assert!(role_only.iter().all(|seq| of_role.contains(seq)));
    Ok(())
}

/// A Commander's input is delivered to the role, and carried by each supervision turn allocated for it that started: a
/// turn refused before RUNNING did not get it, one that failed and the one after it both did, each once; the session
/// they share has it once.
#[test]
fn s5b_f1_a_text_carried_again_by_the_next_attempt_is_in_each_that_started() -> R {
    let conn = world()?;
    let text = accepted(&conn, "ask", "developer", 7, "progress?")?;
    fact(
        &conn,
        "ask/delivered",
        "input.delivered",
        &json!({"input_id":"ask","from":"QUEUED","to":"DELIVERED","attempt_id":null}),
    )?;
    let allocated = |attempt: &str| {
        fact(
            &conn,
            &format!("{attempt}/allocated"),
            "supervisor.allocated",
            &json!({"input_id":"ask","task_id":"t","attempt_id":attempt,"role_epoch":7}),
        )
    };
    let shown =
        |attempt: &str, h: i64| -> R<Vec<i64>> { Ok(seqs(&pages(&conn, &focus(attempt, h))?)) };
    // A3 is refused before it starts; A1 starts and fails; A2 starts.
    allocated("A3")?;
    let h_refused = moved(&conn, "A3", "FAILED")?;
    let h_allocated = allocated("A1")?;
    let h_running = moved(&conn, "A1", "RUNNING")?;
    moved(&conn, "A1", "FAILED")?;
    allocated("A2")?;
    let h = moved(&conn, "A2", "RUNNING")?;
    assert!(shown("A3", h_refused)?.is_empty());
    assert!(shown("A1", h_allocated)?.is_empty(), "leased, not started");
    assert_eq!(shown("A1", h_running)?, [text]);
    assert!(
        shown("A2", h_running)?.is_empty(),
        "not yet carried again at that H"
    );
    assert!(shown("A3", h)?.is_empty());
    for attempt in ["A1", "A2"] {
        let blocks = pages(&conn, &focus(attempt, h))?.concat();
        assert_eq!(
            blocks
                .iter()
                .map(|b| (b.seq, b.attempt_id.as_deref()))
                .collect::<Vec<_>>(),
            [(text, Some(attempt))]
        );
    }
    let mut session = focus("A1", h);
    (session.attempt_id, session.role, session.role_epoch) = (None, None, None);
    let blocks = pages(&conn, &session)?.concat();
    let own: Vec<_> = blocks
        .iter()
        .map(|b| (b.seq, b.attempt_id.as_deref()))
        .collect();
    assert_eq!(own, [(text, Some("A1"))], "once in their session");
    // The project's route finds the same without a run.
    session.run_id = None;
    assert_eq!(pages(&conn, &session)?.concat(), blocks);
    let mut attempt = focus("A2", h);
    let named = pages(&conn, &attempt)?;
    attempt.run_id = None;
    assert_eq!(pages(&conn, &attempt)?, named);
    // Another role's session and Attempt never have it.
    let mut other = focus("B1", h);
    (other.role, other.role_epoch) = (None, None);
    other.session_id = Some("sb".into());
    assert!(pages(&conn, &other)?.concat().is_empty());
    other.attempt_id = None;
    assert!(pages(&conn, &other)?.concat().is_empty());
    Ok(())
}

/// A history of texts and outputs with deliveries out of the order of acceptance: 40 texts for the developer (every
/// third for A2, every fifth never delivered), agents' requests (an `input.queued` without a public message), texts of
/// the other role, and outputs between them. H, A1's expected seqs.
fn history() -> R<(Connection, i64, Vec<i64>)> {
    let conn = world()?;
    let mut want = Vec::new();
    let mut waiting: Vec<String> = Vec::new();
    for i in 0..40 {
        let input = format!("i{i}");
        let text = accepted(&conn, &input, "developer", 7, "twice the same")?;
        if i % 5 != 4 {
            waiting.push(input);
            if i % 3 != 0 {
                want.push(text);
            }
        }
        fact(
            &conn,
            &format!("request{i}/queued"),
            "input.queued",
            &json!({"input_id":format!("request{i}"),"kind":"ASK","target_role":"reviewer","role_epoch":2}),
        )?;
        accepted(&conn, &format!("b{i}"), "reviewer", 2, "for the other role")?;
        delivered(&conn, &format!("b{i}"), "B1")?;
        want.push(output(&conn, "A1", "s", i)?);
        if i % 4 == 3 {
            // The latest of the waiting ones first.
            for input in waiting.drain(..).rev() {
                let n: usize = input[1..].parse()?;
                delivered(&conn, &input, if n.is_multiple_of(3) { "A2" } else { "A1" })?;
            }
        }
    }
    let h = output(&conn, "A1", "s", 40)?;
    want.push(h);
    Ok((conn, h, want))
}

/// The union has no gap and no double over pages of any size, in both directions and from any bound; a cursor's next
/// page and every page at the same H are the same after later deliveries, one of them of a text accepted before H.
#[test]
fn s5b_f1_pages_at_one_h_have_no_gap_or_double_and_do_not_move() -> R {
    let (conn, h, want) = history()?;
    let filters = |h: i64| {
        let mut out = Vec::new();
        for limit in [1, 2, 3, 7, 50, 500] {
            for descending in [false, true] {
                out.push(TimelineFilter {
                    limit,
                    descending,
                    ..focus("A1", h)
                });
            }
        }
        out
    };
    let mut before = Vec::new();
    for filter in filters(h) {
        let got = pages(&conn, &filter)?;
        let mut order = want.clone();
        if filter.descending {
            order.reverse();
        }
        assert_eq!(
            seqs(&got),
            order,
            "limit {} desc {}",
            filter.limit,
            filter.descending
        );
        before.push(got);
    }
    // From every bound: what is after it (ascending) and what is before it (descending).
    for at in 1..=h {
        let newer = TimelineFilter {
            after_seq: Some(at),
            ..focus("A1", h)
        };
        let after: Vec<i64> = want.iter().copied().filter(|s| *s > at).collect();
        assert_eq!(seqs(&pages(&conn, &newer)?), after, "after {at}");
        let older = TimelineFilter {
            before_seq: Some(at),
            descending: true,
            ..focus("A1", h)
        };
        let mut before: Vec<i64> = want.iter().copied().filter(|s| *s < at).collect();
        before.reverse();
        assert_eq!(seqs(&pages(&conn, &older)?), before, "before {at}");
    }
    let mut first = focus("A1", h);
    first.limit = 3;
    let page = query(&conn, "run_timeline", &first).map_err(|e| format!("{e:?}"))?;
    first.cursor = page.next_cursor;
    let next = query(&conn, "run_timeline", &first).map_err(|e| format!("{e:?}"))?;
    // i39 waited at H (39 % 5 == 4 was never delivered); a later text too.
    delivered(&conn, "i39", "A1")?;
    accepted(&conn, "later", "developer", 7, "later")?;
    let h2 = delivered(&conn, "later", "A1")?;
    assert_eq!(
        query(&conn, "run_timeline", &first).map_err(|e| format!("{e:?}"))?,
        next,
        "a cursor's replay"
    );
    for (filter, pages_before) in filters(h).iter().zip(&before) {
        assert_eq!(&pages(&conn, filter)?, pages_before);
    }
    assert_eq!(
        seqs(&pages(&conn, &focus("A1", h2))?).len(),
        want.len() + 2,
        "the two later deliveries are there at the later H"
    );
    Ok(())
}

/// One page reads a bounded number of rows whatever the Run holds: texts of others after an ended Attempt add no
/// request and no work, and a page over a history of undelivered ones ends at its window with a cursor.
#[test]
fn s5b_f1_a_page_does_not_walk_the_inputs_of_the_run() -> R {
    let seed = |n: usize| -> R<(Connection, i64, i64, Vec<i64>)> {
        let conn = world()?;
        conn.execute_batch("BEGIN")?;
        for i in 0..n {
            accepted(&conn, &format!("old{i}"), "reviewer", 2, "older, of others")?;
        }
        let mut want = vec![output(&conn, "A1", "s", 0)?];
        want.push(accepted(&conn, "mine", "developer", 7, "mine")?);
        delivered(&conn, "mine", "A1")?;
        want.push(output(&conn, "A1", "s", 1)?);
        let ended = *want.last().ok_or("no row")?;
        for i in 0..n {
            accepted(&conn, &format!("new{i}"), "reviewer", 2, "newer, of others")?;
        }
        let h = output(&conn, "B1", "sb", 0)?;
        conn.execute_batch("COMMIT")?;
        Ok((conn, ended, h, want))
    };
    let small = seed(1_000)?;
    let large = seed(16_000)?;
    let mut stats = Vec::new();
    for (conn, _, h, want) in [&small, &large] {
        let newest = TimelineFilter {
            descending: true,
            limit: 3,
            ..focus("A1", *h)
        };
        let (page, first) =
            query_with_stats(conn, "run_timeline", &newest).map_err(|e| format!("{e:?}"))?;
        let mut order = want.clone();
        order.reverse();
        assert_eq!(
            page.items.iter().map(|b| b.seq).collect::<Vec<_>>(),
            order,
            "the newest page of an ended Attempt is its own, in one request"
        );
        // An ascending first page: the window of older texts of others, ended by a cursor.
        let oldest = TimelineFilter {
            descending: false,
            ..newest
        };
        let (page, scan) =
            query_with_stats(conn, "run_timeline", &oldest).map_err(|e| format!("{e:?}"))?;
        assert!(page.next_cursor.is_some(), "{page:?}");
        assert_eq!(scan.payloads_decoded, 0, "{scan:?}");
        stats.push((first, scan));
    }
    let [(first, scan), (first_16n, scan_16n)] = stats.as_slice() else {
        return Err("two sizes".into());
    };
    assert_bounded_16n("newest page", *first, *first_16n);
    assert!(
        scan_16n.vm_steps * 2 <= scan.vm_steps * 3 && scan_16n.fullscan_steps == 0,
        "one window's work: N={scan:?} 16N={scan_16n:?}"
    );
    eprintln!(
        "S5B_F1_COST newest N={first:?} 16N={first_16n:?} window N={scan:?} 16N={scan_16n:?}"
    );
    // The whole Timeline stays reachable through its cursors.
    for (conn, ended, h, want) in [&small, &large] {
        assert_eq!(seqs(&pages(conn, &focus("A1", *h))?), *want);
        assert_eq!(seqs(&pages(conn, &focus("A1", *ended))?), *want);
    }
    Ok(())
}

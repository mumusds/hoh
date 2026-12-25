# Review record: M4-T10, the host's memory between answers (AC-064-02)

Product: `crates/hoh-app/src/host/arenas.rs`, `main.rs`, `crates/hoh-core/src/spawn.rs`, `spawn/ledger.rs`. Design: DC-RSS with Amendments 1 to 3 (lead). Author: Claude. Reviewers: Codex (start, identity, children, threads), Grok (memory, latency, proof).

**Failure.** After a million events the idle host and one TUI held 182,060 KiB; AC-064-02 allows 153,600. glibc gives each thread a malloc arena of its own and an arena keeps most of its heap.

**Now.** `hoh __host` limits itself to four malloc arenas and ends a blocking thread after 100 ms without work. Each child of the host is started by a thread made for it, which lives until nobody waits for the child: the kernel sends a parent's death signal when the starting thread ends. On the small store the host and one TUI hold about 104,000 KiB (mean of four sessions); calculated for a million events at most 135,000. With eight clients the slowest p95 is 23.9 ms (main 16.8; AC-064-01 allows 500). The real number comes from the next joint round.

## Round 1 (another design, four read threads): FAIL, given up

Codex: T10RSS-R-100 and R-101, high: four read threads turn memory into a queue; a cancel, a shutdown and other Runs' queries waited behind them for up to 19 s. R-102, R-103, low. Grok: PASS with R-150, R-151, low (sentences about those threads). The lead gave the design up and took the arena limit; R-100, R-101, R-150 and R-151 went with it.
R-102 (a source guard misses `Handle::spawn_blocking` written as a function) is in the backlog; R-103 (guard and deadline of the memory test) is fixed in the test that lands.

## Round 2, half 1 (Codex, 366d55e17): FAIL

| Finding | Severity | Disposition |
|---|---|---|
| T10RSS-R-200 | high | an agent that asks for the parent's death signal was ended when the host's thread that started it ended; on main too, but rarely. Fixed: one thread that lives as long as the host starts every child (A5). Red on 737c82161 after 0.14 to 2.1 s. The words "on main after 10 idle seconds" were too strong: an idle main kept the agent for 14 s in three of three runs, a main that had stood still for 13 s lost it in three of eight. |
| T10RSS-R-201 | high | the mark of the host's own limit named only a pid. Fixed: pid, start time, limit and name; removed from every child (A6). |
| T10RSS-R-202 | high | a name that stands twice in the environment changed. Fixed: such a host does not run itself again and logs the name (A7). |
| T10RSS-R-203 | high | a test left its host running after a failed line. Fixed: the test's project stops every host of its own, by pid and start time (A8); the same in `idle_rss_host.rs`. |
| T10RSS-R-204 | medium | the first close's error was lost. Fixed: with something to report the host does not run itself again (A9). |
| T10RSS-R-205 | medium | the process name came from argv[0]. Fixed: the kernel's name is carried in the mark and written back (A10). |

## Round 2, half 2 (Grok, 737c82161): PASS

T10RSS-R-250, medium: the start test accepted two to eight arenas. Fixed by the lead: exactly four; with eight in the product two tests fail. T10RSS-R-251, low: ADR-016 gave the ratio of events (51 %) with the times of getRun: corrected. Its second half (the idle minute) is not taken: the four records say 3370 to 3470 ms and 7 to 10 threads, as the ADR does; the finding read one of the two logs.

## Round 3 (fix diff; Codex: the thread that starts children; Grok: mark, environment, tests, documents)

Both FAIL on 0690a31e8; all accepted. R-200 to R-205's reproductions, R-250 and R-251 are closed. The same two classes for the second time, so a design correction came first: DC-RSS Amendment 3.

| Finding | Severity | Disposition |
|---|---|---|
| T10RSS-R-300 | high | one thread started every child: a start that hung held back another Run's cancel and the host's shutdown. Fixed: a thread for each child, no queue (A11). Red: the cancel not done in 10 s, the stop not in its limit. |
| T10RSS-R-301 | high | a child given up unwaited stayed on that thread's list, where the reaper does not look. Fixed: the child's thread ends when its registration goes; the child then belongs to the main thread's list (A11). |
| T10RSS-R-302, R-350 (Grok) | high | taking away a mark that this process never set rebuilt the child's environment: a name that stood twice was lost. Fixed: a process takes from its children only the limit and the mark it set itself (A12); R-201's test now expects a foreign mark to be passed on. |
| T10RSS-R-303 | high | one unreadable start time, and the host handed its own limit to its children. Fixed: read three times; if it stays unreadable beside a mark, the host does not start and exits 1 (A13). |
| T10RSS-R-304, R-305 | high | two tests of the fix fail on a healthy tree (`SigQ`; a release build). Fixed: `SigQ` is left out of the comparison, the hold points are compiled for tests too (A14); 30 runs beside changing signal counts green. |
| T10RSS-R-306 | medium | the caller did not get its command back. Fixed with A11: it comes back after a failed start, a panic and a thread that cannot be made. |

Checks of fix 2: 10 of 11 mutants killed; the survivor (the thread ends before the ledger entry goes) leaves the same end state, and Rust's drop order rules it out. One memory session was 48 KiB over the lead's line of 1 MiB beside the round before; four sessions of each head in turn gave means of 104,202 (new) and 105,356 KiB, so the lead accepted it as spread. A start costs 10 to 50 microseconds more.

## Round 4, the cap (fix diff)

Both PASS on 776dd733f, no critical or high. Codex (the child's thread, the ledger; ids 400-449): R-200 and R-300 to R-305 closed by its own reproductions; 768 starts by 32 callers left no thread, no registration and no child behind. Grok (mark, tests, documents, cost; ids 450-499): no finding; R-350 closed, a start costs 34 microseconds more at the median.

| Finding | Severity | Disposition |
|---|---|---|
| T10RSS-R-400 | medium | a start that panics with something that panics again as it is dropped ended the process; seen only with such a value injected at a debug hold point. Fixed by the lead, red first (SIGABRT): the thread catches the panic, never drops what it carries, and answers with the error. Checked by the lead, as the rule of the cap says. |
| T10RSS-R-401 | low | a test can take a host that ended and is not reaped yet for a live one: backlog. |

Backlog, outside the diff: `hoh doctor` and the client's launch edit their environment, so a name that stands twice becomes one there, as in the WAL probe.

Reports: `.hoh-dev/m4t10/rss/`.

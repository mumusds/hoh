#!/usr/bin/env python3
"""CR-046 one-H mutation probes (DC-CR046c item 3, DC-CR046e items 1 and 3). Development tool, not part of the
product or of any check: it never edits the working tree, only an exported copy of a commit.

`prepare` exports COMMIT (git archive) into a fresh directory and injects every mutant below into the export's
persistence sources, each switched on at run time by HOH_CR046_MUTANT=<id> (unset: the export behaves as the commit).
`run` runs the one-H tests of a ui_queries test binary built from such an export once per mutant (and once as the
control) and records, per mutant and test, the exit code and every barrier's verdict line.

Mutants (the review rounds' reproductions, anchors unchanged):
- S01..S19: `COMMIT; BEGIN` before each read of the one-H inventory after H (Codex r1; S02 is M4-T06 S2's evidence
  links, registered in the inventory at the S2 integration, so the later ones moved up by one).
- O4-status, task-inner, R2-task (task read on a second connection), R4-baseline (baseline read on a second
  connection), DCa-lower, DCa-M1, DCa-key-after, DCa-between (Codex r1, DC-CR046a).
- NEW-prepared-rework, NEW-H-gap, NEW-observer-pragma (Codex r2, fix4's red set; the pragma runs at each registered
  prepare on a read-only connection).
- confirm-team-other (Codex r3, CR046I-400): after H a second read-only connection begins a read; team::view still
  runs on the getRun connection, and the returned team is read again on the second connection.
- OWN-cached-other (Codex r3): a registered UiProjectBaselineAtH statement prepared on a second connection before the
  getRun, run after it at the getRun's G and H; its row replaces projection.ui.baseline.
- OWN-second-reader (Codex r3): inside read_in_tx the baseline read runs again on a second connection and its row is
  used.
- OWN-write-other (Codex r3, a documented limit): a no-op `UPDATE runs SET revision=revision` on a second connection
  between two named reads; no answer changes.
- NEW-dup-other (fix5 control): TaskRework also runs on a second connection and that answer is used.
- X01..X19 (fix7, CR046F6-01): CR046I-400's shape at every inventory read after H, numbered as S01..S19 (inventory
  index; X07 is inventory read 8 counting H as 1; X02, S2's evidence links, runs evidence_links again on the raw
  connection). The read still runs on the getRun connection (registered
  statement, same text in the trace); then a raw read-only connection opened after H runs the same SQL text at the
  same parameters (no registered prepare, no trace) and its answer replaces the read's.
- NULL-probe (Codex r4, CR046I-600, null-probe.patch): a raw read-only connection opened after H reads the run's
  baseline/commands event at seq <= H; when that later snapshot has it, the answer omits run_baseline.baseline_tests
  where H's answer has it null (null -> absent). NULL-add: its twin, the answer gains an extra null key in
  run_baseline (absent -> null).

ADR-044 S1 (DC-CR046-TYPED, D7 item 9): max_seq holds a `&dyn Reads` and the ui routes (ui_projection's six
functions, ui_task's two, ui::status_counted, QueryStats::read_row*) a `&dyn RouteReads`; counted.rs holds the
connection's address only. A mutant that ran SQL on the getRun connection inside one of them (S03..S19, O4-status,
task-inner, DCa-M1, DCa-key-after, DCa-between, NEW-prepared-rework, NEW-observer-pragma) no longer compiles: it is
killed by G1, and `g1` checks that, its typed form (the handle where the connection was) injected into an export of
its own, by `cargo check`, every one of them failing to compile at its own line. The other-connection mutants in a
route (R2-task, R4-baseline, OWN-second-reader, OWN-write-other, NEW-dup-other, X03..X19) open their connection from
the store's path the root noted (the root still holds the connection in S1: R1, any code can learn the path); they
still run and must still turn the tests red.

ADR-044 S2a: snapshot's view_in holds a &dyn Reads. S02 (the split before its evidence-links read) joins the
compiler probes; X02 opens its other connection from the root's recorded store path, as the S1 route probes do.
The old and new forms keep the same read, parameters and replacement answer.

ADR-044 S3: the root now holds GetRunTx. DCa-lower and NEW-H-gap join g1_forms and the typed compiler
probe table. Root anchors use max_seq(tx) and tx.route; the R1 probes learn the same database path
through Reads::project_root. OWN-cached-other still opens before begin and replaces the result after finish.
The fixture's independent Reader::ui_task self-check also registers its own connection's path on its thread
before the first named-read case; it need not have run the getRun root on that thread.

usage:
  cr046_one_h_mutants.py g1 --commit REV --export FRESH_DIR --target-dir FRESH_TARGET_DIR
  cr046_one_h_mutants.py prepare --commit REV --export FRESH_DIR
  (cd FRESH_DIR && CARGO_TARGET_DIR=FRESH_TARGET_DIR cargo test --locked -p hoh-app --test ui_queries --no-run)
  cr046_one_h_mutants.py run --binary UI_QUERIES_TEST_BINARY --export FRESH_DIR --out FRESH_DIR [--mutants ID,..]
                             [--tests NAME,..]
Build each export's test binary in a fresh CARGO_TARGET_DIR of its own, never one shared with another export or
checkout: cargo can reuse another export's artifacts there and the run would measure the wrong binary (CR046I-701).
`prepare` gives every export a marker of its own (REVIEW_MUTATION_EXPORT=<nonce>, compiled into the probes next to
REVIEW_MUTATION_APPLIED); `run` refuses a binary that lacks either, so a binary built from another export, from the
commit itself or from a stale target is never run. The `run` subcommand runs tests: take the development test slot
around it.
"""
from __future__ import annotations
import argparse, difflib, json, mmap, os, re, secrets, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ENV = 'HOH_CR046_MUTANT'
PERSISTENCE = 'crates/hoh-core/src/persistence'
ONE_H = 'crates/hoh-app/tests/ui_queries/s3_one_h.rs'
TESTS = (
    'ui_queries::s3_one_h::s3_m4t02s3_200_every_named_read_keeps_the_fixture_answer_at_h',
    'ui_queries::s3_one_h::s3_cr046e_hugging_barriers_show_b_pre_and_none_of_b_post',
)

MARKER = b'REVIEW_MUTATION_APPLIED'
EXPORT_MARKER = 'REVIEW_MUTATION_EXPORT='

HELPER = '''
// CR-046 mutation probes (scripts/dev/cr046_one_h_mutants.py): exported copy only, never the candidate.
// CR046I-701: this export's own marker; `run` refuses a binary without it.
const REVIEW_MUTATION_EXPORT: &str = "@EXPORT_MARKER@";
pub(super) fn reviewer_mutant(id: &str) -> bool {
    let on = std::env::var("HOH_CR046_MUTANT").as_deref() == Ok(id);
    if on {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("{REVIEW_MUTATION_EXPORT}"));
    }
    on
}
pub(super) fn reviewer_split(conn: &rusqlite::Connection, id: &str) -> Result<(), PersistError> {
    if reviewer_mutant(id) && conn.is_readonly("main").map_err(super::sqlite_error)? && !conn.is_autocommit() {
        eprintln!("REVIEW_MUTATION_APPLIED {id}");
        conn.execute_batch("COMMIT; BEGIN").map_err(super::sqlite_error)?;
    }
    Ok(())
}
pub(super) fn reviewer_other(conn: &rusqlite::Connection) -> Result<rusqlite::Connection, PersistError> {
    let other = rusqlite::Connection::open_with_flags(conn.path().unwrap(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(super::sqlite_error)?;
    other.busy_timeout(std::time::Duration::from_secs(10)).map_err(super::sqlite_error)?;
    Ok(other)
}
pub(super) fn reviewer_raw_other(conn: &rusqlite::Connection, id: &str) -> Result<Option<rusqlite::Connection>, PersistError> {
    if !reviewer_mutant(id) {
        return Ok(None);
    }
    eprintln!("REVIEW_MUTATION_APPLIED {id}");
    reviewer_other(conn).map(Some)
}
pub(super) fn reviewer_raw_other_quiet(conn: &rusqlite::Connection, id: &str) -> Result<Option<rusqlite::Connection>, PersistError> {
    if !reviewer_mutant(id) {
        return Ok(None);
    }
    reviewer_other(conn).map(Some)
}
pub(super) fn reviewer_text(name: &str) -> String {
    super::query_sql::debug_registered_sql(name).expect("a registered statement")
}
// ADR-044 S3: the root notes the store path via Reads::project_root (D8 R1).
thread_local! {
    static REVIEW_PATH: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}
pub(super) fn reviewer_note_path(tx: &dyn super::read_handle::Reads) {
    REVIEW_PATH.with(|p| *p.borrow_mut() = tx.project_root().map(|root| root.join(".hoh/state.db").to_string_lossy().into_owned()));
}
pub(super) fn reviewer_path() -> String {
    REVIEW_PATH.with(|p| p.borrow().clone()).expect("the root noted the store's path")
}
pub(super) fn reviewer_other_at() -> Result<rusqlite::Connection, PersistError> {
    let other = rusqlite::Connection::open_with_flags(reviewer_path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(super::sqlite_error)?;
    other.busy_timeout(std::time::Duration::from_secs(10)).map_err(super::sqlite_error)?;
    Ok(other)
}
pub(super) fn reviewer_raw_other_at(id: &str) -> Result<Option<rusqlite::Connection>, PersistError> {
    if !reviewer_mutant(id) {
        return Ok(None);
    }
    eprintln!("REVIEW_MUTATION_APPLIED {id}");
    reviewer_other_at().map(Some)
}
pub(super) fn reviewer_raw_other_quiet_at(id: &str) -> Result<Option<rusqlite::Connection>, PersistError> {
    if !reviewer_mutant(id) { return Ok(None); }
    reviewer_other_at().map(Some)
}
'''

TEAM_SQL = ('"SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = \'APPLIED\' '
            'ORDER BY revision DESC LIMIT 1"')
SERVING = ('|r| Ok(super::ui::UiIndexStatus { generation: r.get(0)?, indexed_through: r.get(1)?, '
           'target_watermark: r.get(2)?, index_ready: r.get(3)?, pending_seq: None, pending_key: None })')


def other_read(mid: str, var: str, ty: str, sql: str, params: str, mapper: str, optional: bool = True,
               tail: str = '', route: bool = True) -> str:
    """CR046I-400's shape: the read already ran on the getRun connection; a raw read-only connection opened
    now (after H) runs the same SQL text at the same parameters, and its answer replaces the read's."""
    if not sql.startswith('"'):
        sql = f'&super::ui_projection::reviewer_text("{sql}")'
    query = f'other.query_row({sql}, {params}, {mapper})'
    if optional:
        query = f'rusqlite::OptionalExtension::optional({query})'
    typed = f': {ty}' if ty else ''
    opener = (f'super::ui_projection::reviewer_raw_other_at("{mid}")' if route
              else f'super::ui_projection::reviewer_raw_other(conn, "{mid}")')
    return (f'    let {var}{typed} = match {opener}? {{\n'
            f'        Some(other) => {query}.map_err(super::sqlite_error)?{tail},\n'
            f'        None => {var},\n'
            f'    }};\n')


# X01..X19: (inventory index, file, anchor the code goes before, code). The anchors follow each read's statement.
OTHER_READS = [
    (1, 'team.rs', '    let (team_revision, config) = match latest {\n',
     other_read('X01', 'latest', 'Option<(i64, String)>', TEAM_SQL, 'params![project_id]',
                '|r| Ok((r.get(0)?, r.get(1)?))')),
    (2, 'snapshot.rs', '            for a in &mut acs {\n',
     '            let links = match super::ui_projection::reviewer_raw_other_at("X02")? {\n'
     '                Some(other) => evidence_links(&other, acs.iter().flat_map(|a| &a.rows))?,\n'
     '                None => links,\n'
     '            };\n'),
    (3, 'ui_projection.rs', '    if watermark != max {\n',
     other_read('X03', 'max', 'i64', 'Watermark', '[]', '|r| r.get(0)', optional=False)),
    (4, 'ui_projection.rs', '    #[cfg(debug_assertions)]\n    debug_pause_ui_projection(run_id, '
        'DebugUiProjectionReadPoint::BeforeIndexStatus);\n',
     other_read('X04', 'spec', 'Option<UiSpecIdentity>', 'UiRunSpec', 'params![run_id]',
                '|r| Ok(UiSpecIdentity { id: Some(r.get::<_, String>(0)?), revision: Some(r.get::<_, i64>(1)?), '
                'sha256: Some(r.get::<_, String>(2)?) })')),
    (5, 'ui_projection.rs', '    serving.index_ready &= serving.indexed_through >= watermark;\n',
     other_read('X05', 'mut serving', '', 'ServingGeneration', '[]', SERVING, tail='.unwrap_or_default()')
     .replace('None => mut serving', 'None => serving')),
    (6, 'ui_projection.rs', '    Ok(match found {\n        Some((Some(run_id), Some(candidate_id), Some(commit), '
        'Some(seq))) => UiBaseline {',
     other_read('X06', 'found', 'Option<BaselineFactRow>', 'UiProjectBaselineAtH',
                'params![generation, project_id, watermark]', '|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))')),
    (7, 'ui_projection.rs', '    let Some(raw) = raw else {\n',
     other_read('X07', 'raw', 'Option<String>', 'UiEventPayloadAtH',
                'params![child_id(run_id, "baseline"), watermark]', '|r| r.get(0)')),
    (8, 'ui_projection.rs', '    let tested: Option<Value> = tested_raw.and_then(',
     other_read('X08', 'tested_raw', 'Option<String>', 'UiEventPayloadAtH',
                'params![child_id(run_id, "baseline/commands"), watermark]', '|r| r.get(0)')),
    (9, 'ui_projection.rs', '    let any_unsettled = unsettled.unwrap_or(0) > 0;\n',
     other_read('X09', 'unsettled', 'Option<i64>', 'UiRunBaselineUnsettledAtH',
                'params![generation, run_id, watermark]', '|r| r.get(0)')),
    (10, 'ui_projection.rs', '            asked.is_none()\n',
     other_read('X10', 'asked', 'Option<String>', 'UiEventPayloadAtH',
                'params![child_id(run_id, "baseline_tests/question"), watermark]', '|r| r.get(0)')),
    (11, 'ui_projection.rs', '    let Some((seq, kind, raw, created_at)) = latest else {\n',
     other_read('X11', 'latest', 'Option<(i64, String, String, String)>', 'UiRunLastActivityAtH',
                'params![generation, run_id, watermark]', '|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))')),
    (12, 'ui_task.rs', '    if watermark > current_max {\n',
     other_read('X12', 'current_max', 'i64', 'Watermark', '[]', '|r| r.get(0)', optional=False)),
    (13, 'ui_task.rs', '    stats.rows_read += usize::from(serving.generation != 0);\n',
     other_read('X13', 'serving', '', 'ServingGeneration', '[]', SERVING, tail='.unwrap_or_default()')),
    (14, 'ui_task.rs', '    stats.rows_read += usize::from(winner.is_some());\n',
     other_read('X14', 'winner', 'Option<Option<String>>', 'TaskWinnerAtH',
                'params![serving.generation, run_id, watermark]', '|r| r.get(0)')),
    (15, 'ui_task.rs', '    stats.rows_read += usize::from(state.is_some());\n',
     other_read('X15', 'state', 'Option<String>', 'TaskStateAtH', 'params![serving.generation, id, watermark]',
                '|r| r.get(1)')),
    (16, 'ui_task.rs', '    stats.rows_read += usize::from(task.is_some());\n',
     '    let reviewer_state = task.as_ref().map(|(_, t)| t.state.clone()).unwrap_or_default();\n'
     + other_read('X16', 'task', 'Option<(String, TaskMeta)>', 'ImmutableTaskMeta', '[&id]',
                  '|r| Ok((r.get(0)?, TaskMeta { task_id: id.clone(), state: reviewer_state.clone(), '
                  'role: r.get(1)?, writer: r.get(2)?, kind: r.get(3)? }))')),
    (17, 'ui_task.rs', '    if !serving.index_ready || serving.indexed_through < watermark {\n'
         '        return Err(PersistError::Busy("index_rebuilding".to_owned()));',
     other_read('X17', 'serving', '', 'ServingGeneration', '[]', SERVING, tail='.unwrap_or_default()')),
    (18, 'ui_task.rs', '    if let Some(raw) = work {\n',
     other_read('X18', 'work', 'Option<String>', 'TaskWorkOf',
                'params![serving.generation, task.task_id, super::spec_review::OPENED, 0, watermark]',
                '|row| row.get(4)')),
    (19, 'ui_task.rs', '    stats.rows_read += usize::from(rework.is_some());\n',
     other_read('X19', 'rework', 'Option<i64>', 'TaskRework',
                'params![serving.generation, task.task_id, "task.rework", 0, watermark]', '|row| row.get(0)')),
]


# ADR-044 S1/S2a/S2b: the handles at the named inventory sites (the rest of each file is not implied).
READ_HANDLES = {'ui_projection.rs': 'db', 'ui_task.rs': 'db', 'snapshot.rs': 'conn', 'team.rs': 'conn', 'commands.rs': 'tx'}


def g1_forms(x: 'Export') -> list[dict]:
    """The typed forms (the handle where the connection was) of the mutants G1 kills: each one line, marked."""
    forms = []

    def put(mid: str, file: str, anchor: str, code: str, what: str, after: bool = False) -> None:
        line = f'{code} // G1:{mid}\n'
        (x.after if after else x.before)(file, anchor, line)
        forms.append({'id': mid, 'file': file, 'what': what, 'typed_form': code.strip()})

    for i, (key, file, anchor, stmt) in enumerate(inventory(x.root)[1:], 1):
        if file in READ_HANDLES:
            handle = READ_HANDLES[file]
            put(f'S{i:02d}', file, json.loads(anchor), f'    super::ui_projection::reviewer_split({handle}, "S{i:02d}")?;',
                f'COMMIT; BEGIN before inventory read {i}: {key}/{stmt}')
    put('O4-status', 'ui.rs', '''pub(super) fn status_counted(
    db: &dyn RouteReads,
    stats: &mut super::pages::QueryStats,
) -> Result<UiIndexStatus, PersistError> {
''', '    super::ui_projection::reviewer_split(db, "O4-status")?;', 'COMMIT; BEGIN at the start of every status_counted',
        after=True)
    put('task-inner', 'ui_task.rs', '    let current_max: i64 = stats.read_row(db, RouteSql::Watermark, [], |r| r.get(0))?;\n',
        '    super::ui_projection::reviewer_split(db, "task-inner")?;', "COMMIT; BEGIN before ui_task's Watermark read")
    put('DCa-M1', 'ui_projection.rs', '    let spec = read_spec(db, run_id, stats)?;\n',
        '    if reviewer_mutant("DCa-M1") { db.execute_batch("COMMIT").map_err(super::sqlite_error)?; }',
        'the spec read outside the transaction')
    put('DCa-key-after', 'ui_projection.rs',
        '    let last_activity = read_last_activity(db, run_id, serving.generation, watermark, stats)?;\n',
        '    if reviewer_mutant("DCa-key-after") { db.execute_batch("COMMIT").map_err(super::sqlite_error)?; }',
        'the last_activity read outside the transaction')
    put('DCa-between', 'ui_projection.rs',
        '    let run_baseline = read_run_baseline(db, run_id, serving.generation, watermark, stats)?;\n',
        '    reviewer_split(db, "DCa-between")?;', 'COMMIT; BEGIN between baseline and run_baseline')
    put('NEW-prepared-rework', 'pages.rs', '        let result = statement.query_row(params, f).optional();\n        self.record_stmt(&statement);\n        result.map_err(sqlite_error)\n    }\n}\n',
        '        if matches!(sql, RouteSql::TaskRework) { super::ui_projection::reviewer_split(db, "NEW-prepared-rework")?; }',
        'COMMIT; BEGIN between preparing and running TaskRework (read_row_optional)')
    put('NEW-observer-pragma', 'query_sql/counted.rs', '        get_run_trace::prepared(_connection, || format!("{_id:?}"));\n',
        '        if super::super::ui_projection::reviewer_mutant("NEW-observer-pragma") { let _v: i64 = _connection.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap(); }',
        'the per-prepare observation hook runs a pragma')
    put('DCa-lower', 'commands.rs', '    let ui = tx.route(',
        '        tx.execute("commit", []).map_err(sqlite_error)?; tx.execute("begin", []).map_err(sqlite_error)?;',
        'lower-case commit/begin before the route')
    put('NEW-H-gap', 'commands.rs', '    let watermark = max_seq(tx)?;\n',
        '        tx.execute_batch("COMMIT; BEGIN").map_err(sqlite_error)?; let _ = max_seq(tx)?;',
        'max_seq(H), COMMIT; BEGIN, max_seq again', after=True)
    return forms


def g1(args: argparse.Namespace) -> None:
    export = Path(args.export)
    if export.exists() and any(export.iterdir()):
        raise SystemExit(f'{export}: not empty')
    export.mkdir(parents=True, exist_ok=True)
    commit = subprocess.run(['git', '-C', str(ROOT), 'rev-parse', args.commit], check=True, capture_output=True,
                            text=True).stdout.strip()
    archive = subprocess.Popen(['git', '-C', str(ROOT), 'archive', commit], stdout=subprocess.PIPE)
    subprocess.run(['tar', '-x', '-C', str(export)], stdin=archive.stdout, check=True)
    if archive.wait() != 0:
        raise SystemExit('git archive failed')
    x = Export(export)
    forms = g1_forms(x)
    x.out[f'{PERSISTENCE}/ui_projection.rs'] += HELPER.replace('@EXPORT_MARKER@', 'g1')
    (export / 'cr046-g1.patch').write_text(x.write())
    env = dict(os.environ, CARGO_TARGET_DIR=args.target_dir)
    proc = subprocess.run(['cargo', 'check', '--locked', '-p', 'hoh-core', '--lib'], cwd=export, env=env,
                          capture_output=True, text=True)
    (export / 'cr046-g1-check.log').write_text(proc.stdout + proc.stderr)
    blocks, block = [], []
    for line in proc.stderr.splitlines():
        if line.startswith(('error', 'warning')) and block:
            blocks.append(block)
            block = []
        block.append(line)
    blocks.append(block)
    for form in forms:
        # The form's own line (rustc shortens a long source line, so its location, not its marker, is matched).
        lines = (export / PERSISTENCE / form['file']).read_text().splitlines()
        at = [i + 1 for i, line in enumerate(lines) if line.endswith(f'// G1:{form["id"]}')]
        where = [f'--> {PERSISTENCE}/{form["file"]}:{n}:' for n in at]
        form['line'] = at
        form['errors'] = [b[0] for b in blocks if b and b[0].startswith('error[')
                          and any(w in line for line in b for w in where)]
    killed = [f for f in forms if f['errors']]
    (export / 'cr046-g1.json').write_text(json.dumps({'commit': commit, 'cargo_check_exit': proc.returncode,
                                                      'forms': forms}, indent=2) + '\n')
    for form in forms:
        print(json.dumps({'mutant': form['id'], 'errors': form['errors']}), flush=True)
    print(f'g1: {len(killed)} of {len(forms)} typed forms fail to compile at their own line; cargo check exit '
          f'{proc.returncode}')
    if proc.returncode == 0 or len(killed) != len(forms):
        raise SystemExit(1)


class Export:
    def __init__(self, root: Path):
        self.root, self.orig, self.out = root, {}, {}

    def edit(self, rel: str, anchor: str, new: str) -> None:
        if rel not in self.out:
            self.orig[rel] = (self.root / rel).read_text()
            self.out[rel] = self.orig[rel]
        count = self.out[rel].count(anchor)
        if count != 1:
            raise SystemExit(f'{rel}: anchor found {count} times: {anchor!r}')
        self.out[rel] = self.out[rel].replace(anchor, new)

    def before(self, file: str, anchor: str, text: str) -> None:
        self.edit(f'{PERSISTENCE}/{file}', anchor, text + anchor)

    def after(self, file: str, anchor: str, text: str) -> None:
        self.edit(f'{PERSISTENCE}/{file}', anchor, anchor + text)

    def write(self) -> str:
        patch = ''
        for rel, text in self.out.items():
            (self.root / rel).write_text(text)
            patch += ''.join(difflib.unified_diff(self.orig[rel].splitlines(True), text.splitlines(True),
                                                  fromfile='a/' + rel, tofile='b/' + rel))
        return patch


def inventory(root: Path) -> list[tuple[str, str, str, str]]:
    body = (root / ONE_H).read_text().split('const INVENTORY: &[Read] = &[', 1)[1].split('];', 1)[0]
    entries = re.findall(r'Read \{\s*key: "([^"]+)",\s*file: "([^"]+)",\s*at: ("(?:[^"\\]|\\.)*"),\s*stmt: "([^"]+)"',
                         body, re.S)
    if len(entries) != 20:
        raise SystemExit(f'expected the 20-read inventory, found {len(entries)}')
    return entries


def inject(x: Export, export_marker: str) -> list[dict]:
    mutants = []
    # S01..S19: split the read transaction before every inventory read after H.
    for i, (key, file, anchor, stmt) in enumerate(inventory(x.root)[1:], 1):
        mid = f'S{i:02d}'
        if file in READ_HANDLES:
            continue  # ADR-044 S1/S2a/S2b: killed by G1 (see g1)
        x.before(file, json.loads(anchor), f'    super::ui_projection::reviewer_split(conn, "{mid}")?;\n')
        mutants.append({'id': mid, 'what': f'COMMIT; BEGIN before inventory read {i}: {key}/{stmt}'})
    # O4-status, task-inner: killed by G1 (see g1).
    x.after('ui_task.rs', '''pub(super) fn ui_task_in_counted(
    db: &dyn RouteReads,
    run_id: &str,
    watermark: i64,
    stats: &mut QueryStats,
) -> Result<Option<UiTask>, PersistError> {
''', '''    let other = if super::ui_projection::reviewer_mutant("R2-task") {
        eprintln!("REVIEW_MUTATION_APPLIED R2-task");
        let c = super::ui_projection::reviewer_other_at()?;
        c.execute_batch("BEGIN").map_err(super::sqlite_error)?;
        Some(c)
    } else { None };
    let db: &dyn RouteReads = match other.as_ref() { Some(c) => c, None => db };
''')
    mutants.append({'id': 'R2-task', 'what': 'the whole task read on a second connection'})
    x.before('ui_projection.rs', '    type BaselineFactRow = (Option<String>, Option<String>, Option<String>, Option<i64>);',
             '''    let other = if reviewer_mutant("R4-baseline") {
        eprintln!("REVIEW_MUTATION_APPLIED R4-baseline");
        Some(reviewer_other_at()?)
    } else { None };
    let db: &dyn RouteReads = match other.as_ref() { Some(c) => c, None => db };
''')
    mutants.append({'id': 'R4-baseline', 'what': 'the baseline read on a second connection'})
    # DCa-M1, DCa-key-after, DCa-between: killed by G1 (see g1).
    # Round 2 (fix4's red set).
    x.before('commands.rs', '    let watermark = max_seq(tx)?;\n',
             '    super::ui_projection::reviewer_note_path(tx);\n')
    # same_h_self_check calls this entry on the fixture thread, before that thread has run getRun.
    # Refresh from this reader on every call; another thread's or fixture's path must never be reused.
    x.after('mod.rs', '    pub fn ui_task(&self, run_id: &str, watermark: i64) -> Result<Option<UiTask>, PersistError> {\n',
            '        ui_projection::reviewer_note_path(&self.conn);\n')
    x.after('commands.rs', '    let watermark = max_seq(tx)?;\n', '''        let reviewer_team_conn = if super::ui_projection::reviewer_mutant("confirm-team-other") {
            let other = super::ui_projection::reviewer_other_at()?;
            other.execute_batch("BEGIN").map_err(sqlite_error)?;
            let other_h = max_seq(&other)?;
            eprintln!("REVIEW_MUTATION_APPLIED confirm-team-other h={watermark} other_h={other_h}");
            Some(other)
        } else { None };
''')
    # NEW-prepared-rework, NEW-observer-pragma: killed by G1 (see g1).
    # Round 3 (DC-CR046e item 3).
    x.before('commands.rs', '    let Some(acceptance) = super::snapshot::view_in(tx, run_id, watermark)? else {', '''        let team = if let Some(other) = &reviewer_team_conn {
            let _ = team;
            super::team::view(other, run_id, &run.project_id, resource_version)?
        } else { team };
''')
    mutants.append({'id': 'confirm-team-other', 'what': 'CR046I-400: team::view runs on the getRun connection, the '
                    'returned team comes from a second connection whose read began after H'})
    x.edit(f'{PERSISTENCE}/mod.rs', '''        #[cfg(debug_assertions)]
        let _traced = self
            .trace
            .record(&self.conn as *const Connection as usize, run_id);
        let tx = read_handle::GetRunTx::begin(&self.conn, run_id)?;
        let result = commands::run_projection(&tx, run_id, &self.resource_version);
        tx.finish();
        result''', '''        let reviewer_other = if ui_projection::reviewer_mutant("OWN-cached-other") {
            Some(ui_projection::reviewer_other(&self.conn)?)
        } else { None };
        let mut reviewer_cached = reviewer_other.as_ref()
            .map(|c| query_sql::stmt(c, query_sql::StmtId::UiProjectBaselineAtH)).transpose()?;
        #[cfg(debug_assertions)]
        let _traced = self
            .trace
            .record(&self.conn as *const Connection as usize, run_id);
        let tx = read_handle::GetRunTx::begin(&self.conn, run_id)?;
        let result = commands::run_projection(&tx, run_id, &self.resource_version);
        tx.finish();
        let mut result = result?;
        if let (Some(stmt), Some(value)) = (reviewer_cached.as_mut(), result.as_mut())
            && let ui_projection::UiServingIndexStatus::Ready { generation, .. } = value.12.index_status
        {
            type Row = (Option<String>, Option<String>, Option<String>, Option<i64>);
            let row: Option<Row> = rusqlite::OptionalExtension::optional(stmt
                .query_row(rusqlite::params![generation, value.0.project_id, value.4],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))))
                .map_err(sqlite_error)?;
            eprintln!("REVIEW_MUTATION_APPLIED OWN-cached-other");
            if let Some((Some(run), Some(candidate), Some(commit), Some(seq))) = row {
                value.12.baseline = ui_projection::UiBaseline {
                    commit: Some(commit),
                    source: Some(format!("run:{run}/candidate:{candidate}/seq:{seq}")),
                };
            }
        }
        Ok(result)''')
    mutants.append({'id': 'OWN-cached-other', 'what': 'a baseline statement prepared on a second connection before '
                    'the getRun runs after it; its row replaces projection.ui.baseline'})
    x.before('ui_projection.rs', '''    Ok(match found {
        Some((Some(run_id), Some(candidate_id), Some(commit), Some(seq))) => UiBaseline {''', '''    let found = if reviewer_mutant("OWN-second-reader") {
        eprintln!("REVIEW_MUTATION_APPLIED OWN-second-reader");
        let other = reviewer_other_at()?;
        stats.registered_row_optional(&other, super::query_sql::StmtId::UiProjectBaselineAtH,
            params![generation, project_id, watermark], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
    } else { found };
''')
    mutants.append({'id': 'OWN-second-reader', 'what': 'the baseline read runs again on a second connection and '
                    'its row is used'})
    x.before('ui_projection.rs', '    let last_activity = read_last_activity(db, run_id, serving.generation, watermark, stats)?;\n', '''    if reviewer_mutant("OWN-write-other") {
        let c = rusqlite::Connection::open(reviewer_path()).map_err(super::sqlite_error)?;
        c.busy_timeout(std::time::Duration::from_secs(10)).map_err(super::sqlite_error)?;
        let changed = c.execute("UPDATE runs SET revision=revision WHERE run_id=?1", [run_id]).map_err(super::sqlite_error)?;
        eprintln!("REVIEW_MUTATION_APPLIED OWN-write-other rows={changed}");
    }
''')
    mutants.append({'id': 'OWN-write-other', 'what': 'a no-op write on a second connection between two named '
                    'reads (documented limit: no answer changes)', 'expected': 'undetected'})
    x.before('ui_task.rs', '    stats.rows_read += usize::from(rework.is_some());', '''    let rework: Option<i64> = if super::ui_projection::reviewer_mutant("NEW-dup-other") {
        eprintln!("REVIEW_MUTATION_APPLIED NEW-dup-other");
        let other = super::ui_projection::reviewer_other_at()?;
        stats.registered_row_optional(&other, super::query_sql::StmtId::TaskRework,
            params![serving.generation, task.task_id, "task.rework", 0, watermark], |row| row.get(0))?
    } else { rework };
''')
    mutants.append({'id': 'NEW-dup-other', 'what': 'TaskRework also runs on a second connection and that answer is '
                    'used'})
    # Round 4 (CR046I-600, DC-CR046f item 3): Codex's null-probe.patch (null -> absent) and its absent -> null twin.
    # After every read, a raw read-only connection opened after H reads the run's baseline/commands event at seq <= H;
    # only a later snapshot has it (B-post renames a decoy to it), and then the answer drops the null
    # run_baseline.baseline_tests (NULL-probe) or gains an extra null key in run_baseline (NULL-add).
    x.before('commands.rs', '''    Ok::<_, PersistError>(Some((
        run,
        team,
        acceptance,
''', '''        let mut ui = ui;
        for reviewer_id in ["NULL-probe", "NULL-add"] {
            let Some(other) = super::ui_projection::reviewer_raw_other_quiet_at(reviewer_id)? else {
                continue;
            };
            let later: Option<String> = other
                .query_row(
                    "SELECT payload_json FROM events WHERE event_id=?1 AND seq<=?2",
                    params![crate::ids::child_id(run_id, "baseline/commands"), watermark],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sqlite_error)?;
            if later.is_some()
                && let Some(serde_json::Value::Object(map)) = ui.run_baseline.as_mut()
            {
                if reviewer_id == "NULL-probe" && map.get("baseline_tests").is_some_and(serde_json::Value::is_null) {
                    map.remove("baseline_tests");
                    eprintln!("REVIEW_MUTATION_APPLIED NULL-probe H={watermark}: null baseline_tests omitted using a later commands row");
                }
                if reviewer_id == "NULL-add" && !map.contains_key("cr046f_null_add") {
                    map.insert("cr046f_null_add".to_owned(), serde_json::Value::Null);
                    eprintln!("REVIEW_MUTATION_APPLIED NULL-add H={watermark}: an absent key added as null using a later commands row");
                }
            }
        }
''')
    mutants.append({'id': 'NULL-probe', 'what': 'CR046I-600 (Codex null-probe.patch): a raw connection opened after H '
                    'sees the later baseline/commands row and the answer omits the null run_baseline.baseline_tests'})
    mutants.append({'id': 'NULL-add', 'what': 'NULL-probe\'s absent -> null twin: with the later row the answer gains '
                    'an extra null key in run_baseline'})
    # Fix7 (CR046F6-01): CR046I-400's shape at every inventory read after H.
    reads = inventory(x.root)
    for index, file, anchor, code in OTHER_READS:
        key, _, _, stmt = reads[index]
        x.before(file, anchor, code)
        mutants.append({'id': f'X{index:02d}', 'what': f'inventory read {index + 1} ({key}/{stmt}): after it ran on '
                        'the getRun connection, a raw connection opened after H runs the same SQL text at the same '
                        'parameters and its answer replaces the read\'s'})
    rel = f'{PERSISTENCE}/ui_projection.rs'
    x.out[rel] += HELPER.replace('@EXPORT_MARKER@', export_marker)
    return mutants


def prepare(args: argparse.Namespace) -> None:
    export = Path(args.export)
    if export.exists() and any(export.iterdir()):
        raise SystemExit(f'{export}: not empty')
    export.mkdir(parents=True, exist_ok=True)
    commit = subprocess.run(['git', '-C', str(ROOT), 'rev-parse', args.commit], check=True, capture_output=True,
                            text=True).stdout.strip()
    archive = subprocess.Popen(['git', '-C', str(ROOT), 'archive', commit], stdout=subprocess.PIPE)
    subprocess.run(['tar', '-x', '-C', str(export)], stdin=archive.stdout, check=True)
    if archive.wait() != 0:
        raise SystemExit('git archive failed')
    x = Export(export)
    marker = EXPORT_MARKER + secrets.token_hex(16)
    mutants = inject(x, marker)
    patch = x.write()
    (export / 'cr046-mutants.json').write_text(json.dumps({'commit': commit, 'env': ENV, 'export_marker': marker,
                                                           'mutants': mutants}, indent=2) + '\n')
    (export / 'cr046-mutants.patch').write_text(patch)
    print(f'prepared {len(mutants)} mutants of {commit} in {export}')


VERDICT = re.compile(r'^(one-H \w+|hug \w+[^:]*): (PASS|FAIL)(.*)$')


def built_from(binary: Path, export_marker: str) -> list[str]:
    """CR046I-701: what the binary lacks of a build of this export (empty: it was built from it)."""
    with binary.open('rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        return [m.decode() for m in (MARKER, export_marker.encode()) if data.find(m) < 0]


def run(args: argparse.Namespace) -> None:
    meta = json.loads((Path(args.export) / 'cr046-mutants.json').read_text())
    lacking = built_from(Path(args.binary), meta.get('export_marker') or EXPORT_MARKER + '(none: export prepared '
                                                                                         'before CR046I-701)')
    if lacking:
        raise SystemExit(f'{args.binary}: refused, not a build of the export {args.export} (lacks {lacking}); build '
                         'it from that export in a fresh CARGO_TARGET_DIR of its own')
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=False)
    (out / 'binary.json').write_text(json.dumps({'binary': str(args.binary), 'export': str(args.export),
                                                 'commit': meta['commit'], 'export_marker': meta['export_marker']},
                                                indent=2) + '\n')
    ids = ['control'] + (args.mutants.split(',') if args.mutants else [m['id'] for m in meta['mutants']])
    tests = args.tests.split(',') if args.tests else list(TESTS)
    rows = []
    for mid in ids:
        for test in tests:
            env = {k: v for k, v in os.environ.items() if k != ENV}
            if mid != 'control':
                env[ENV] = mid
            log = out / f'{mid}--{test.rsplit("::", 1)[-1]}.log'
            start = time.time()
            with log.open('w') as f:
                f.write(f'COMMAND {args.binary} --exact {test} --nocapture --test-threads=1\n{ENV}: value omitted\n')
                f.flush()
                proc = subprocess.run(['timeout', str(args.timeout), args.binary, '--exact', test, '--nocapture',
                                       '--test-threads=1'], env=env, stdout=f, stderr=subprocess.STDOUT)
            text = log.read_text(errors='replace')
            verdicts = [m.groups() for m in map(VERDICT.match, text.splitlines()) if m]
            row = {'mutant': mid, 'test': test, 'exit': proc.returncode, 'seconds': round(time.time() - start, 1),
                   'applied': text.count('REVIEW_MUTATION_APPLIED'), 'ran': 'running 1 test' in text,
                   'verdicts': [{'barrier': b, 'verdict': v, 'detail': d.strip()[:400]} for b, v, d in verdicts],
                   'log': log.name}
            rows.append(row)
            print(json.dumps({k: row[k] for k in ('mutant', 'test', 'exit', 'applied', 'seconds')}), flush=True)
    (out / 'results.json').write_text(json.dumps(rows, indent=2) + '\n')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split('\n', 1)[0])
    sub = parser.add_subparsers(dest='cmd', required=True)
    g = sub.add_parser('g1')
    g.add_argument('--commit', required=True)
    g.add_argument('--export', required=True)
    g.add_argument('--target-dir', required=True)
    p = sub.add_parser('prepare')
    p.add_argument('--commit', required=True)
    p.add_argument('--export', required=True)
    r = sub.add_parser('run')
    r.add_argument('--binary', required=True)
    r.add_argument('--out', required=True)
    r.add_argument('--export', required=True, help='the prepared export the binary was built from (its mutant list '
                   'and marker)')
    r.add_argument('--mutants')
    r.add_argument('--tests')
    r.add_argument('--timeout', type=int, default=300)
    args = parser.parse_args()
    {'g1': g1, 'prepare': prepare, 'run': run}[args.cmd](args)


if __name__ == '__main__':
    main()

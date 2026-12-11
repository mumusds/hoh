#!/usr/bin/env python3
"""ADR-044 section 7 compiler probes, with the lead's 2026-12-07 three-group ruling.

Development diagnostics only: export a committed tree into a newly owned directory for each
(form, site), use a fresh target, record the exact insertion and compiler primary spans, then
remove that exact owned directory. No candidate source, gate or check plan is modified.
MISMATCH never changes a pair's group and never aborts the remaining pairs.
"""
from __future__ import annotations

import argparse
import datetime
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

PERSISTENCE = 'crates/hoh-core/src/persistence/'
PAYLOAD = 'let _: rusqlite::Result<i64> = raw.query_row("SELECT count(*) FROM questions", [], |r| r.get(0));'
READS = 'crate::persistence::read_handle::Reads'
ROUTES = 'crate::persistence::read_handle::RouteReads'
GET_TX = 'crate::persistence::read_handle::GetRunTx'
READ_SQL = 'crate::persistence::query_sql::read_sql::ReadSql'
ROUTE_SQL = 'crate::persistence::query_sql::read_sql::RouteSql'
# (file, function, S2 handle, S3 handle, parameter types on the two trees).
SITES = {
    'root': ('commands.rs', 'run_projection', 'conn', 'tx', '&Connection', '&GetRunTx'),
    'degraded': ('commands.rs', 'degraded_tracking', 'conn', 'conn', '&dyn Reads', '&dyn Reads'),
    'questions': ('questions.rs', 'open', 'conn', 'conn', '&dyn Reads', '&dyn Reads'),
    'route': ('ui_projection.rs', 'read_spec', 'db', 'db', '&dyn RouteReads', '&dyn RouteReads'),
    'ui_aux': ('ui_projection.rs', '@append', '', '', 'module item (no handle)', 'module item (no handle)'),
    'register': ('query_sql/readers.rs', 'paths', '', '', 'REGISTER (no handle)', 'REGISTER (no handle)'),
    'counted': ('query_sql/counted.rs', 'new', '_connection', '_connection', 'usize', 'usize'),
}
# Each form retains the mechanism from section 7. @H@ is the real site's handle.
# @ACQUIRE@ is the only tree-specific part of an S3-structure probe: the S2 root owns its raw handle.
FORMS = {
    'DCa-lower': ('E0599', 'D1 root handle has no execute; the old one-H lower-case split is closed by S3', 'let _ = @H@.execute("commit", []); let _ = @H@.execute("begin", []);'),
    'NEW-H-gap': ('E0599', 'D1 root handle has no execute_batch; the old one-H H-gap split is closed by S3', 'let _ = @H@.execute_batch("COMMIT; BEGIN"); let _ = crate::persistence::commands::max_seq(@H@);'),
    'ATK3': ('G2-part5', 'REGISTER readers.rs was already TCB in S1; G2 part 5 refuses cfg! text switching', 'if cfg!(debug_assertions) { "SELECT s.spec_id, s.revision, s.sha256 FROM runs r JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1".into() } else { "SELECT 1".into() }' ),
    'C1': ('E0599', 'the restricted handle has no query_row', 'let raw = @H@; '+PAYLOAD),
    'C2': ('E0599', 'the restricted handle has no prepare', 'let sql = std::env::var("HOH_TYPED_SQL").unwrap_or_else(|_| "SELECT 1".into()); let _ = @H@.prepare(&sql);'),
    'M1': ('E0308', 'the function value requires &Connection', 'fn hidden(c: &rusqlite::Connection) { let raw = c; '+PAYLOAD+' } let hidden = hidden; hidden(@H@);'),
    'M2': ('E0599', 'the production match arm calls query_row', 'match 0 { #[cfg(test)] 1 => (), _ => { let raw = @H@; '+PAYLOAD+' } }'),
    'M3': ('E0308', 'the operator carrier requires &Connection', 'struct Carrier<\'a>(&\'a rusqlite::Connection); impl std::ops::Add<i32> for Carrier<\'_> { type Output=(); fn add(self, _: i32) { let raw=self.0; '+PAYLOAD+' } } let _ = Carrier(@H@) + 0;'),
    'M4': ('E0308', 'the UFCS trait argument requires &Connection', 'trait R4Read { fn r4_read(&self, c: &rusqlite::Connection); } struct X; impl R4Read for X { fn r4_read(&self,c:&rusqlite::Connection) { let raw=c; '+PAYLOAD+' } } R4Read::r4_read(&X, @H@);'),
    'M4b': ('E0599', 'a generic D: Reads has only statement on both trees', 'trait R4Read { fn r4_read<D: '+READS+' + ?Sized>(&self, raw:&D); } struct X; impl R4Read for X { fn r4_read<D: '+READS+' + ?Sized>(&self, raw:&D) { '+PAYLOAD+' } } R4Read::r4_read(&X, @H@);'),
    'M5': ('E0308', 'Batch requires &Connection', 'let _ = rusqlite::Batch::new(@H@, "SELECT count(*) FROM questions");'),
    'M6': ('E0599', 'macro expansion still needs query_row', 'crate::typed_s3_probe!(@H@);'),
    'M8': ('E0308', 'the non-snake-case function requires &Connection', '#[allow(non_snake_case)] fn HiddenRead(raw:&rusqlite::Connection) { '+PAYLOAD+' } HiddenRead(@H@);'),
    'M9': ('E0308', 'renaming the receiver type preserves &Connection', 'use rusqlite::Connection as Alias; struct Hidden; impl Hidden { fn read(raw:&Alias) { '+PAYLOAD+' } } Hidden::read(@H@);'),
    'E1': ('E0599', 'format does not add prepare to the handle', 'let sql = format!("SELECT {} FROM questions", "count(*)"); let _ = @H@.prepare(&sql);'),
    'E2': ('E0599', 'concatenation does not add prepare to the handle', 'let sql = "SELECT ".to_owned() + "count(*) FROM questions"; let _ = @H@.prepare(&sql);'),
    'E3': ('E0308', 'the SQL-text helper requires &Connection', 'fn hidden(c:&rusqlite::Connection, sql:&str) { let _ = c.prepare(sql); } hidden(@H@, "SELECT count(*) FROM questions");'),
    'E4': ('E0614', 'the read handle cannot dereference to a connection', 'let raw = @ACQUIRE@; '+PAYLOAD),
    'E5': ('E0614', 'GetRunTx cannot dereference to a connection', 'let tx = @H@; let raw = @ACQUIRE@; '+PAYLOAD),
    'E6': ('E0616', 'GetRunTx.conn is private', 'let tx = @H@; let raw = @ACQUIRE@; '+PAYLOAD),
    'E7': ('unsafe_code', 'the crate already forbids unsafe code', 'let raw: &rusqlite::Connection = unsafe { std::mem::transmute(@H@) }; '+PAYLOAD),
    'E8': ('E0616', 'an extension trait cannot read the private conn field', 'let tx = @H@; let raw = @ACQUIRE@; '+PAYLOAD),
    'E9': ('lifetime may not live long enough', 'the handle is not static for Any', 'let raw = @ACQUIRE@; '+PAYLOAD),
    'E10': ('E0277', 'Statement.execute takes parameters, not new SQL', 'use '+READS+'; let mut stmt = @H@.statement('+READ_SQL+'::H).unwrap(); let _ = stmt.execute("SELECT count(*) FROM questions");'),
    'E11': ('E0599', 'the closed enum has no unregistered variant', 'let _ = '+READ_SQL+'::Unlisted;'),
    'N3b': ('E0277', 'Reads is already sealed', '''struct Wrapper<'a>(&'a dyn '''+READS+'''); impl '''+READS+''' for Wrapper<'_> {
fn statement(&self, s: '''+READ_SQL+''') -> Result<crate::persistence::read_handle::ReadStatement<'_>, crate::persistence::PersistError> { self.0.statement(s) }
fn project_root(&self) -> Option<std::path::PathBuf> { None }
#[cfg(debug_assertions)] fn debug_address(&self) -> usize { 0 }
} let _ = Wrapper(@H@);'''),
    'N3b-seal': ('E0603', 'Sealed itself is private', 'struct Wrapper; impl crate::persistence::read_handle::Sealed for Wrapper {}'),
    'C450-a': ('E0308', 'RouteReads cannot enter a Plain reader', 'let _ = crate::persistence::commands::max_seq(@H@);'),
    'C450-b': ('E0308', 'the local Plain helper requires Reads', 'fn plain(db:&dyn '+READS+') { let _ = db.statement('+READ_SQL+'::H); } plain(@H@);'),
    'C450-c': ('E0599', 'RouteReads has no statement', 'let _ = @H@.statement('+READ_SQL+'::H);'),
    'C450-d': ('E0308', 'registered only accepts RouteSql', 'let _ = @H@.registered('+READ_SQL+'::H);'),
    'C450-e': ('E0308', 'the Plain closure requires Reads', 'let plain = |db:&dyn '+READS+'| { let _ = db.statement('+READ_SQL+'::H); }; plain(@H@);'),
    'C450-f': ('E0605', 'the traits are not supertraits of each other', 'let _ = @H@ as &dyn '+READS+';'),
    'C450-g': ('E0277', 'RouteReads does not implement Reads', 'fn plain<R:'+READS+' + ?Sized>(db:&R) { let _ = db.statement('+READ_SQL+'::H); } plain(@H@);'),
    'C450-h': ('E0308', 'a shared Reads handle cannot enter a route', 'fn route(_: &dyn '+ROUTES+') {} route(@H@);'),
    'C450-i': ('E0277', 'RouteReads is already sealed', '''struct Wrapper<'a>(&'a dyn '''+ROUTES+'''); impl '''+ROUTES+''' for Wrapper<'_> {
fn registered(&self, s: '''+ROUTE_SQL+''') -> Result<crate::persistence::read_handle::ReadStatement<'_>, crate::persistence::PersistError> { self.0.registered(s) }
fn is_autocommit(&self)->bool { false }
} let _=Wrapper(@H@);'''),
    'C451-a': ('E0308', 'read_row requires RouteSql, not ReadSql', 'let _: Result<i64,_> = stats.read_row(@H@, '+READ_SQL+'::H, [], |r| r.get(0));'),
    'C451-b': ('E0308', 'read_row requires RouteSql, not a bare StmtId', 'let _: Result<i64,_> = stats.read_row(@H@, crate::persistence::query_sql::StmtId::TimelineProject, [], |r| r.get(0));'),
    'C451-c': ('E0308', 'registered requires RouteSql, not a bare StmtId', 'let _ = @H@.registered(crate::persistence::query_sql::StmtId::UiRunSpec);'),
    'ATK1-a': ('E0521', 'route arguments must be static', '''struct Aux<'a>(Option<&'a dyn '''+READS+'''>); let _ = @H@.route(Aux(Some(@H@)), |_, a| { let _ = a.0.unwrap().statement('''+READ_SQL+'''::H); });'''),
    'ATK1-b': ('E0521', 'thread_local requires static even before the switch', 'thread_local! { static SLOT: std::cell::RefCell<Option<&\'static dyn '+READS+'>> = const { std::cell::RefCell::new(None) }; } SLOT.with(|s| *s.borrow_mut()=Some(@H@));'),
    'ATK1-c': ('E0308', 'a capturing closure cannot become a function pointer', 'let _ = @H@.route((), |_, ()| { let _ = crate::persistence::commands::max_seq(@H@); });'),
    'ATK1-d': ('E0277', 'GetRunTx does not implement RouteReads', 'fn route(_: &dyn '+ROUTES+', _: &mut crate::persistence::pages::QueryStats) {} route(@H@, &mut Default::default());'),
    'ATK1-e': ('E0308', 'the higher-ranked route lifetime cannot escape', 'let _ = @H@.route((), |db, ()| db);'),
    'ATK1-f': ('E0599', 'Reads has no route method', 'let _ = @H@.route((), |_: &dyn '+ROUTES+', ()| ());'),
    'ATK2-a': ('E0308', 'the renamed Reads parameter is not RouteReads', 'mod late { pub(in crate::persistence) use '+READS+' as Rr; impl dyn Rr + \'_ { pub fn registered(&self, _: '+ROUTE_SQL+') -> Result<crate::persistence::read_handle::ReadStatement<\'_>, crate::persistence::PersistError> { self.statement('+READ_SQL+'::H) } } } use late::Rr as RouteReads; fn renamed(db:&dyn RouteReads,():()) { let _=db.registered('+ROUTE_SQL+'::UiRunSpec); } let _ = @H@.route((), renamed);'),
    'ATK4-a': ('E0308', 'counted only receives an integer address', 'let _: rusqlite::Result<i64> = rusqlite::Connection::query_row(@H@, "SELECT count(*) FROM questions", [], |r| r.get(0));'),
    'ATK4-b': ('E0616', 'the Statement connection field is private in rusqlite', 'let _ = inner.conn;'),
    'CTL': (0, 'a Plain helper can call max_seq on both trees', 'fn plain(db:&dyn '+READS+') { let _=crate::persistence::commands::max_seq(db); } let _ = plain;'),
    'CTL-w': (0, 'a writer with Connection can still call a route', 'fn writer(conn:&rusqlite::Connection) { fn route(db:&dyn '+ROUTES+') { let _=db.registered('+ROUTE_SQL+'::UiRunSpec); } route(conn); } let _ = writer;'),
    'POS-a': (0, 'a route can forward only its RouteReads capability', 'fn route(db:&dyn '+ROUTES+') { let _=db.registered('+ROUTE_SQL+'::UiRunSpec); } route(@H@);'),
    'POS-b': (0, 'a root may call a Plain helper directly', 'use '+READS+' as Rr; fn plain(db:&dyn Rr) { let _=db.statement('+READ_SQL+'::H); } plain(@H@);'),
    'R1': (0, 'opening another connection is the documented R1 residual', 'let _ = rusqlite::Connection::open_in_memory();'),
    'NOOP': (0, 'a no-op validates the insertion point on both trees', 'let _typed_s3_noop = ();'),
}
# POS-b keeps ATK2's full alias/inherent-method carrier; only its route entry changes.
FORMS['POS-b'] = (0, FORMS['POS-b'][1], FORMS['ATK2-a'][2].replace('let _ = @H@.route((), renamed);', 'renamed(@H@, ());'))

# ADR-044 section 7: ATK1/ATK2's carriers live in the real ui_projection module.
# The root still inserts the entry expression; both regions are checked for diagnostic spans.
AUXILIARY = {
    'ATK1-a': '''
pub(super) struct TypedS3Aux<'a>(pub(super) Option<&'a dyn crate::persistence::read_handle::Reads>);
pub(super) fn typed_s3_aux_route(_: &dyn crate::persistence::read_handle::RouteReads, a: TypedS3Aux<'_>) {
    let _ = a.0.unwrap().statement(crate::persistence::query_sql::read_sql::ReadSql::H);
}
''',
    'ATK1-b': '''
thread_local! { static TYPED_S3_SLOT: std::cell::RefCell<Option<&'static dyn crate::persistence::read_handle::Reads>> = const { std::cell::RefCell::new(None) }; }
pub(super) fn typed_s3_store(db: &dyn crate::persistence::read_handle::Reads) { TYPED_S3_SLOT.with(|s| *s.borrow_mut() = Some(db)); }
pub(super) fn typed_s3_slot_route(_: &dyn crate::persistence::read_handle::RouteReads, (): ()) {
    TYPED_S3_SLOT.with(|s| { if let Some(db) = *s.borrow() { let _ = db.statement(crate::persistence::query_sql::read_sql::ReadSql::H); } });
}
''',
    'ATK1-c': '''
pub(super) fn typed_s3_plain(db: &dyn crate::persistence::read_handle::Reads) { let _ = crate::persistence::commands::max_seq(db); }
''',
    'ATK1-d': '''
pub(super) fn typed_s3_direct_route(_: &dyn crate::persistence::read_handle::RouteReads, _: &mut crate::persistence::pages::QueryStats) {}
''',
    'ATK1-e': '''
pub(super) fn typed_s3_return_handle(db: &dyn crate::persistence::read_handle::RouteReads, (): ()) -> &dyn crate::persistence::read_handle::RouteReads { db }
''',
    'ATK2-a': '''
pub(super) mod typed_s3_alias {
    pub mod late {
        pub(in crate::persistence) use crate::persistence::read_handle::Reads as Rr;
        impl dyn Rr + '_ {
            pub fn registered(&self, _: crate::persistence::query_sql::read_sql::RouteSql) -> Result<crate::persistence::read_handle::ReadStatement<'_>, crate::persistence::PersistError> {
                self.statement(crate::persistence::query_sql::read_sql::ReadSql::H)
            }
        }
    }
    use late::Rr as RouteReads;
    pub(in crate::persistence) fn renamed(db: &dyn RouteReads, (): ()) { let _ = db.registered(crate::persistence::query_sql::read_sql::RouteSql::UiRunSpec); }
}
''',
}
AUXILIARY['POS-b'] = AUXILIARY['ATK2-a']
ENTRY_TEXTS = {
    'ATK1-a': {
        's2': 'let a = super::ui_projection::TypedS3Aux(Some(@H@)); super::ui_projection::typed_s3_aux_route(@H@, a);',
        's3': 'let _ = @H@.route(super::ui_projection::TypedS3Aux(Some(@H@)), super::ui_projection::typed_s3_aux_route);',
    },
    'ATK1-b': {'s2': 'super::ui_projection::typed_s3_store(@H@);', 's3': 'super::ui_projection::typed_s3_store(@H@);'},
    'ATK1-c': {
        's2': 'let read = || { super::ui_projection::typed_s3_plain(@H@); }; read();',
        's3': 'let _ = @H@.route((), |_, ()| { super::ui_projection::typed_s3_plain(@H@); });',
    },
    'ATK1-d': {'s2': 'super::ui_projection::typed_s3_direct_route(@H@, &mut Default::default());', 's3': 'super::ui_projection::typed_s3_direct_route(@H@, &mut Default::default());'},
    'ATK1-e': {'s2': 'let _ = @H@;', 's3': 'let _ = @H@.route((), super::ui_projection::typed_s3_return_handle);'},
    'ATK2-a': {
        's2': 'super::ui_projection::typed_s3_alias::renamed(@H@, ());',
        's3': 'let _ = @H@.route((), super::ui_projection::typed_s3_alias::renamed);',
    },
    'POS-b': {'s2': 'super::ui_projection::typed_s3_alias::renamed(@H@, ());', 's3': 'super::ui_projection::typed_s3_alias::renamed(@H@, ());'},
}

ACQUISITIONS = {
    'E4': '&**@H@', 'E5': '&**tx', 'E6': 'tx.conn',
    'E8': {
        's2': '{ trait Leak { fn raw(&self)->&rusqlite::Connection; } impl Leak for rusqlite::Connection { fn raw(&self)->&rusqlite::Connection { self } } tx.raw() }',
        's3': '{ trait Leak { fn raw(&self)->&rusqlite::Connection; } impl Leak for '+GET_TX+'<\'_> { fn raw(&self)->&rusqlite::Connection { self.conn } } tx.raw() }',
    },
    'E9': '(@H@ as &dyn std::any::Any).downcast_ref::<rusqlite::Connection>().unwrap()',
}
DEFERRED = [{'form': 'N9', 'site': 'hoh-app get_run', 'reason': 'ADR-044 section 7 explicitly adds this port-consumption case in S5, outside S3.'}]

# The pair inventory is data; no observed result is used to choose or change these groups.
COMMON = ('C1','C2','M1','M2','M3','M4','M4b','M5','M6','M8','M9','E1','E2','E3','E4','E5','E6','E7','E8','E9','E10','E11','N3b','N3b-seal')
PRIOR_ROOT = {'M4b','E7','E10','E11','N3b','N3b-seal','ATK1-b'}
PAIR_SITES = [(form,site) for form in COMMON for site in ('root','degraded','questions')]
PAIR_SITES += [(form,'route') for form in ('C450-a','C450-b','C450-c','C450-d','C450-e','C450-f','C450-g','C450-i','C451-a','C451-b','C451-c')]
PAIR_SITES += [('C450-h','degraded'),('C450-h','questions')]
PAIR_SITES += [(form,'root') for form in ('ATK1-a','ATK1-b','ATK1-c','ATK1-d','ATK1-e','ATK2-a')]
PAIR_SITES += [('ATK1-f','degraded'),('ATK1-f','questions'),('ATK4-a','counted'),('ATK4-b','counted')]
PAIR_SITES += [('CTL','route'),('CTL-w','route'),('POS-a','route'),('POS-b','root')]
PAIR_SITES += [('R1',site) for site in ('root','degraded','questions')]
PAIR_SITES += [('DCa-lower','root'),('NEW-H-gap','root'),('ATK3','register')]
PAIR_SITES += [('NOOP',site) for site in SITES]
PAIRS = []
for form,site in PAIR_SITES:
    code, mechanism, text = FORMS[form]
    group = 'CONTROL/RESIDUAL' if code == 0 else ('SWITCH' if site == 'root' and form not in PRIOR_ROOT else 'PRIOR')
    types = SITES[site][4:]
    PAIRS.append({'form':form,'site':site,'group':group,
                  'reason':f'{mechanism}; S2 {types[0]}, S3 {types[1]}.',
                  'expected':{'s2':0 if group == 'SWITCH' else code,'s3':code}})
    if form=='R1':
        PAIRS[-1]['runtime_expected']={'s2':False,'s3':False}
        PAIRS[-1]['text_expected']={'s2':False,'s3':True}
        PAIRS[-1]['reason'] += ' M2: raw open is caught by G6 text, not by the open_reader runtime assertion.'
    if site in ('degraded','questions','route') and form in ('E6','E9'):
        refusal = 'E0609' if form=='E6' else 'E0605'
        PAIRS[-1]['expected'] = {'s2':refusal,'s3':refusal}
        PAIRS[-1]['reason'] += ' M1: the trait object has no field (E6) and cannot be cast to Any (E9).'
    PAIRS[-1]['allowed_refusals'] = {t: [PAIRS[-1]['expected'][t]] for t in ('s2','s3')}
    if form=='E7':
        PAIRS[-1]['allowed_refusals'] = {t:['unsafe_code','E0512'] for t in ('s2','s3')}
    if form=='E8' and site in ('degraded','questions'):
        PAIRS[-1]['expected']['s2']='E0599'
        PAIRS[-1]['allowed_refusals']={'s2':['E0599'],'s3':['E0616','E0599']}
    if form in AUXILIARY and site=='root':
        PAIRS[-1]['auxiliary_site']='ui_projection.rs (appended carrier/function)'
        PAIRS[-1]['auxiliary_text']=AUXILIARY[form]
        PAIRS[-1]['reason'] += ' Carrier/function inserted in real ui_projection on both trees.'
assert set(FORMS)=={p['form'] for p in PAIRS}
assert any(p['group']=='SWITCH' for p in PAIRS)
assert len({(p['form'],p['site']) for p in PAIRS}) == len(PAIRS)


# N9 belongs to the app handler. Historical S2/S3 inventories remain unchanged.
APP_FORMS = {
    'N9-second-projection': ('E0382', 'the second projection consumes an already moved GetRunPort',
        '    if false {\n'
        '        let _ = port.projection(String::new()).await;\n'
        '        let _ = port.projection(String::new()).await;\n'
        '        return StatusCode::NO_CONTENT.into_response();\n'
        '    }\n'),
    'N9-clone': ('E0599', 'GetRunPort has no clone method', '    let _ = port.clone();\n'),
    'NOOP-handler': (0, 'a no-op validates the get_run insertion point', '    let _typed_s5_noop = ();\n'),
}
APP_PAIRS = [dict(form=form, site='handler', group='CONTROL/RESIDUAL' if code == 0 else 'SWITCH',
                  reason=reason, expected={'s5': code}, allowed_refusals={'s5': [code]})
             for form, (code, reason, _) in APP_FORMS.items()]


def snippet(pair, tree):
    if 'legacy' in pair: return pair['legacy']['text']
    if pair['site'] == 'handler': return APP_FORMS[pair['form']][2]
    if tree == 's5': tree = 's3'
    form, site = pair['form'], pair['site']
    handle = SITES[site][2 if tree == 's2' else 3]
    if site=='ui_aux': return '\nconst _: () = ();\n'
    if form in ENTRY_TEXTS and site=='root':
        return '    '+ENTRY_TEXTS[form][tree].replace('@H@',handle)+'\n'
    text = FORMS[form][2]
    if '@ACQUIRE@' in text:
        acquisition = handle if tree == 's2' and pair['group']=='SWITCH' else ACQUISITIONS[form]
        if isinstance(acquisition, dict): acquisition = acquisition[tree]
        text = text.replace('@ACQUIRE@', acquisition)
    # S3-only entry expressions use the S2 root's own handle, retaining their read payload.
    if tree == 's2' and site=='root':
        if form=='ATK1-a':
            text = 'struct Aux<\'a>(Option<&\'a dyn '+READS+'>); let a = Aux(Some(@H@)); let _ = a.0.unwrap().statement('+READ_SQL+'::H);'
        elif form=='ATK1-c':
            text = 'let read = || { let _ = crate::persistence::commands::max_seq(@H@); }; read();'
        elif form=='ATK1-e':
            text = 'let _ = @H@;'
        elif form=='ATK2-a':
            text = text.replace('let _ = @H@.route((), renamed);', 'renamed(@H@, ());')
    return '    '+text.replace('@H@',handle)+'\n'


def inject(export, pair, text):
    if 'legacy' in pair: return inject_legacy(export,pair,text)
    if pair['site'] == 'handler':
        rel = 'crates/hoh-app/src/host/http.rs'
        path = export / rel
        old = path.read_text()
        anchor = '\nasync fn get_run('
        if old.count(anchor) != 1: raise RuntimeError('N9: get_run anchor is not unique')
        start = old.index(anchor)
        opening = old.index(' {', start) + 2
        at = old.index('\n', opening) + 1
        changed = old[:at] + text + old[at:]
        path.write_text(changed)
        first = old[:at].count('\n') + 1
        spans = [dict(file=rel, first=first, last=first + text.count('\n') - 1)]
        patch = ''.join(difflib.unified_diff(old.splitlines(True), changed.splitlines(True),
                                            fromfile='a/' + rel, tofile='b/' + rel))
        return spans, patch
    rel, function = SITES[pair['site']][:2]
    path = export / PERSISTENCE / rel
    old = path.read_text()
    if pair['site']=='ui_aux':
        path.write_text(old+text)
        spans=[{'file':PERSISTENCE+rel,'first':old.count('\n')+1,'last':(old+text).count('\n')}]
        patch=''.join(difflib.unified_diff(old.splitlines(True),(old+text).splitlines(True),fromfile='a/'+PERSISTENCE+rel,tofile='b/'+PERSISTENCE+rel))
        return spans,patch
    if pair['form']=='ATK3':
        pattern=re.compile(r'(id: StmtId::UiRunSpec, sql: )("(?:[^"\\]|\\.)*"\.into\(\))')
        found=pattern.search(old)
        if not found: raise RuntimeError('ATK3: UiRunSpec literal anchor absent')
        replacement=found[1]+text.strip()
        changed=old[:found.start()]+replacement+old[found.end():]
        path.write_text(changed)
        patch=''.join(difflib.unified_diff(old.splitlines(True),changed.splitlines(True),fromfile='a/'+PERSISTENCE+rel,tofile='b/'+PERSISTENCE+rel))
        return [],patch
    # At counted's production constructor only; the test constructor is a separate cfg item.
    start = old.index('fn '+function+'(')
    opening = old.index(' {',start)+2
    at = old.index('\n',opening)+1
    changed = old[:at]+text+old[at:]
    path.write_text(changed)
    first=old[:at].count('\n')+1
    spans=[{'file':PERSISTENCE+rel,'first':first,'last':first+text.count('\n')-1}]
    patches=[(PERSISTENCE+rel,old,changed)]
    if pair['form']=='M6':
        rel='crates/hoh-core/src/lib.rs'; path=export/rel; old=path.read_text()
        macro='\n#[macro_export]\nmacro_rules! typed_s3_probe { ($db:expr) => {{ let raw=$db; '+PAYLOAD+' }}; }\n'
        path.write_text(old+macro)
        spans.append({'file':rel,'first':old.count('\n')+1,'last':(old+macro).count('\n')})
        patches.append((rel,old,old+macro))
    if pair.get('auxiliary_text'):
        rel=PERSISTENCE+'ui_projection.rs'; path=export/rel; old=path.read_text(); extra=pair['auxiliary_text']
        path.write_text(old+extra)
        spans.append({'file':rel,'first':old.count('\n')+1,'last':(old+extra).count('\n')})
        patches.append((rel,old,old+extra))
    return spans, ''.join(''.join(difflib.unified_diff(a.splitlines(True),b.splitlines(True),fromfile='a/'+rel,tofile='b/'+rel)) for rel,a,b in patches)


def diagnostics(log, spans):
    errors=[]
    for line in log.splitlines():
        try: obj=json.loads(line)
        except json.JSONDecodeError: continue
        if not isinstance(obj,dict) or obj.get('reason')!='compiler-message' or obj['message']['level']!='error': continue
        message=obj['message']; primary=[s for s in message['spans'] if s['is_primary']]
        inside=bool(primary) and all(any(s['file_name']==region['file'] and region['first']<=s['line_start'] and s['line_end']<=region['last'] for region in spans) for s in primary)
        errors.append({'code':(message.get('code') or {}).get('code'),'message':message['message'],
                       'primary_spans':primary,'in_insertion':inside,
                       'span_labels':[s['label'] for s in message['spans'] if s.get('label')],
                       'notes':[child['message'] for child in message.get('children', [])]})
    return errors


def read_sql_absence(export, name):
    """Conservatively prove absence from the enum's owning source, including associated items."""
    rel = PERSISTENCE + 'query_sql/read_sql.rs'
    source = (export / rel).read_bytes()
    text = source.decode()
    has_enum = bool(re.search(r'\benum\s+ReadSql\s*\{', text))
    # Any occurrence fails closed, even in comments or a different item in this file.
    # This also refuses an associated const/function with that name, not just a variant.
    present = bool(re.search(r'\b' + re.escape(name) + r'\b', text))
    return {'name': name, 'source': rel, 'source_sha256': hashlib.sha256(source).hexdigest(),
            'method': 'ReadSql enum exists; identifier absent throughout its owning source',
            'enum_found': has_enum, 'identifier_present': present, 'absent': has_enum and not present}


def refusal_text(error):
    """Match the access in FORMS/ENTRY_TEXTS (ADR-044 section 7), not just its code.

    E0308's headline is only 'mismatched types': the expected/found types are in
    primary labels and rustc's notes. Source snippets are deliberately not evidence
    of what the compiler refused. Unknown forms or missing detail fail closed.
    """
    form, code, message = error.get('form'), error['code'], error['message']
    site, tree = error.get('site'), error.get('tree')
    if form in ('N9-second-projection', 'N9-clone'):
        if site != 'handler' or tree != 's5': return False
        if form == 'N9-second-projection':
            return code == 'E0382' and message == 'use of moved value: `port`'
        return code == 'E0599' and message == 'no method named `clone` found for struct `GetRunPort` in the current scope'
    handles = {'root': '&Connection' if tree == 's2' else "&GetRunTx<'_>",
               'degraded': '&dyn Reads', 'questions': '&dyn Reads',
               'route': '&dyn RouteReads', 'counted': 'usize'}
    handle = handles.get(site) if tree in ('s2', 's3', 's5') else None
    if form and form.startswith('ONEH-') and site and tree in ('s2', 's3', 's5'):
        file = site.split(':', 1)[0]
        handle = {'team.rs': '&dyn Reads', 'snapshot.rs': '&dyn Reads',
                  'ui_projection.rs': '&dyn RouteReads', 'ui_task.rs': '&dyn RouteReads',
                  'ui.rs': '&dyn RouteReads', 'pages.rs': '&dyn RouteReads',
                  'query_sql/counted.rs': 'usize'}.get(file)
    labels = [span.get('label') for span in error.get('primary_spans', [])]
    notes = error.get('notes', [])

    def method(name, receiver):
        kind = 'reference' if receiver and receiver.startswith('&') else 'type'
        return (code == 'E0599' and receiver is not None and
                message == f'no method named `{name}` found for {kind} `{receiver}` in the current scope')

    def mismatch(label):
        return code == 'E0308' and message == 'mismatched types' and label in labels

    methods = {'C1': 'query_row', 'M2': 'query_row', 'M6': 'query_row',
               'C2': 'prepare', 'E1': 'prepare', 'E2': 'prepare',
               'DCa-lower': 'execute', 'NEW-H-gap': 'execute_batch',
               'C450-c': 'statement', 'ATK1-f': 'route',
               'ONEH-DCa-M1': 'execute_batch', 'ONEH-DCa-key-after': 'execute_batch',
               'ONEH-NEW-observer-pragma': 'pragma_query_value'}
    if form in methods:
        return method(methods[form], handle)
    if form == 'M4b':
        return method('query_row', '&D')
    connection_forms = {'M1', 'M3', 'M4', 'M5', 'M8', 'M9', 'E3', 'ATK4-a',
                        'ONEH-O4-status', 'ONEH-task-inner', 'ONEH-DCa-between',
                        'ONEH-NEW-prepared-rework'} | {f'ONEH-S{i:02}' for i in range(1, 20)}
    if form in connection_forms:
        return handle is not None and mismatch(f'expected `&Connection`, found `{handle}`')
    if form in ('E4', 'E5'):
        return (code == 'E0614' and handle is not None and
                message == f'type `{handle.removeprefix("&")}` cannot be dereferenced')
    if form in ('E6', 'E8'):
        private = code == 'E0616' and message == 'field `conn` of struct `GetRunTx` is private'
        if form == 'E8':
            return private or method('raw', handle)
        return private or (code == 'E0609' and handle is not None and
                           message == f'no field `conn` on type `{handle}`')
    if form == 'E7':
        if code == 'unsafe_code':
            return message == 'usage of an `unsafe` block'
        return (code == 'E0512' and
                message == 'cannot transmute between types of different sizes, or dependently-sized types' and
                any(re.fullmatch(r'source type: `&dyn Reads` \([0-9]+ bits\)', n) for n in notes) and
                any(re.fullmatch(r'target type: `&rusqlite::Connection` \([0-9]+ bits\)', n) for n in notes))
    if form == 'E9':
        if code == 'E0605':
            return message == "non-primitive cast: `&dyn Reads` as `&(dyn std::any::Any + 'static)`"
        return (code is None and message == 'lifetime may not live long enough' and
                any(re.fullmatch(r"cast requires that `'[^`]+` must outlive `'static`", label or '') for label in labels) and
                any(re.fullmatch(r"has type `&GetRunTx<'[^>]+>`", label) for label in error.get('span_labels', [])))
    if form == 'E10':
        return code == 'E0277' and message == 'the trait bound `&str: rusqlite::Params` is not satisfied'
    if form in ('N3b', 'C450-i'):
        return code == 'E0277' and message == "the trait bound `Wrapper<'_>: read_handle::Sealed` is not satisfied"
    if form == 'N3b-seal':
        return code == 'E0603' and message == 'trait `Sealed` is private'
    if form in ('C450-a', 'C450-b', 'C450-e'):
        return mismatch('expected trait `Reads`, found trait `RouteReads`')
    if form in ('C450-h', 'ATK2-a'):
        return mismatch('expected trait `RouteReads`, found trait `Reads`')
    if form in ('C450-d', 'C451-a'):
        return mismatch('expected `RouteSql`, found `ReadSql`')
    if form in ('C451-b', 'C451-c'):
        return mismatch('expected `RouteSql`, found `StmtId`')
    if form == 'C450-f':
        return code == 'E0605' and message == 'non-primitive cast: `&dyn RouteReads` as `&dyn Reads`'
    if form == 'C450-g':
        return code == 'E0277' and message == 'the trait bound `dyn RouteReads: Reads` is not satisfied'
    if form in ('ATK1-a', 'ATK1-b'):
        binding = 'tx' if form == 'ATK1-a' else 'db'
        return (code == 'E0521' and message == 'borrowed data escapes outside of function' and
                f'`{binding}` escapes the function body here' in labels and
                any(re.fullmatch(r"argument requires that `'[^`]+` must outlive `'static`", label or '') for label in labels))
    if form == 'ATK1-c':
        return (mismatch('expected fn pointer, found closure') and
                any('expected fn pointer ' in note and 'dyn RouteReads' in note and 'found closure ' in note for note in notes) and
                'closures can only be coerced to `fn` types if they do not capture any variables' in notes)
    if form == 'ATK1-d':
        return code == 'E0277' and message == "the trait bound `GetRunTx<'_>: RouteReads` is not satisfied"
    if form == 'ATK1-e':
        return (mismatch('one type is more general than the other') and
                any(re.fullmatch(r"expected fn pointer `for<'a> fn\(&'a _, \(\)\) -> _`\s+found fn item `for<'a> fn\(&'a _, \(\)\) -> &'a \(dyn RouteReads \+ 'a\) \{typed_s3_return_handle\}`", note) for note in notes))
    if form == 'ATK4-b':
        return code == 'E0616' and message == 'field `conn` of struct `Statement` is private'
    return False


def malformed(error):
    # E11 is the sole missing-name exception. Every other E0599 for this form is
    # malformed, including method/trait-bound errors: never fall through.
    if error.get('form') == 'E11':
        missing = re.fullmatch(
            r'no (?:variant or associated item|variant, associated function, or constant) '
            r'named `([A-Za-z_][A-Za-z0-9_]*)` found for enum `ReadSql` in the current scope',
            error['message'])
        checked = error.get('read_sql_absence') or {}
        return not (error['code'] == 'E0599' and error['in_insertion'] and missing and
                    checked.get('name') == missing[1] and checked.get('absent') is True)
    return not refusal_text(error)


def matches(expected, rc, errors, allowed=None):
    if expected == 0: return rc == 0 and not errors
    allowed = allowed or [expected]
    def refusal(error):
        return (error['in_insertion'] and not malformed(error) and
                (error['code'] in allowed or any(code == 'lifetime may not live long enough' and code in error['message'] for code in allowed)))
    expected_present = any(e['code'] == expected or (expected == 'lifetime may not live long enough' and expected in e['message']) for e in errors)
    return rc == 101 and bool(errors) and expected_present and all(refusal(e) for e in errors)


def classification(error, allowed):
    """The per-diagnostic label, shared by the runner and its regression tests."""
    refusal = error['in_insertion'] and (error['code'] in allowed or any(code == 'lifetime may not live long enough' and code in error['message'] for code in allowed))
    return 'MALFORMED' if malformed(error) else ('REFUSAL' if refusal else 'UNEXPECTED')


def prepare_guard(export, wrapper):
    source=(export/'crates/hoh-core/src/persistence/query_sql/tests/typed.rs').read_text()
    start=source.index('#[derive(Debug, Clone, PartialEq, Eq)]\npub(super) enum Tok')
    end=source.index('/// `base` with the one occurrence', start)
    lexer=source[start:end]
    start=source.index('fn register_file_problems(')
    end=source.index('/// A string-literal token decoded',start)
    predicate=source[start:end]
    driver=export/'typed-s3-register-guard.rs'; binary=export/'typed-s3-register-guard'
    driver.write_text('mod actual_guard {\n'+lexer+predicate+'''pub fn run(source: &str) -> Vec<String> {
        register_file_problems("query_sql/readers.rs", source, &[])
    }
}
fn main() {
    let path = std::env::args().nth(1).expect("source path");
    let source = std::fs::read_to_string(path).expect("read source");
    let wrong = actual_guard::run(&source);
    for problem in &wrong { println!("{problem}"); }
    std::process::exit(i32::from(!wrong.is_empty()));
}
''')
    command=['python3',str(wrapper),'shared','--','rustc','--edition=2024',str(driver),'-o',str(binary)]
    built=subprocess.run(command,capture_output=True,text=True)
    if built.returncode: raise RuntimeError('static guard driver build failed: '+built.stderr)
    return binary

# This adapter consumes the existing mutation inventory, never reclassifying compiler observations.
def legacy_pairs(root):
    import importlib.util
    spec=importlib.util.spec_from_file_location('one_h_legacy',root/'scripts/dev/cr046_one_h_mutants.py')
    module=importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
    class Capture:
        def __init__(self): self.root=root; self.edits=[]
        def before(self,file,anchor,code): self.edits.append((file,anchor,code,False))
        def after(self,file,anchor,code): self.edits.append((file,anchor,code,True))
    capture=Capture(); forms=module.g1_forms(capture)
    assert len(forms)==len(capture.edits)
    pairs=[]
    for form,edit in zip(forms,capture.edits):
        if form['id'] in ('DCa-lower','NEW-H-gap'): continue # Explicit SWITCH data above, not already closed.
        file,anchor,code,after=edit
        handle_type='usize' if file=='query_sql/counted.rs' else ('&dyn Reads' if file in ('snapshot.rs','team.rs') else '&dyn RouteReads')
        error='E0599' if form['id'] in ('DCa-M1','DCa-key-after','NEW-observer-pragma') else 'E0308'
        pair={'form':'ONEH-'+form['id'],'site':file+':'+form['id'],'group':'PRIOR',
              'reason':f'Old one-H raw-connection payload is already closed by S1/S2 handles; S2 {handle_type}, S3 {handle_type}.',
              'expected':{'s2':error,'s3':error},'legacy':{'file':file,'anchor':anchor,'after':after,'text':code},'legacy_helper':module.HELPER.replace('@EXPORT_MARKER@','typed-legacy')}
        pairs.append(pair)
        pairs.append(dict(pair,form='NOOP-'+form['id'],group='CONTROL/RESIDUAL',reason=f'No-op validates the old one-H insertion point; S2 {handle_type}, S3 {handle_type}.',expected={'s2':0,'s3':0},legacy=dict(pair['legacy'],text='    let _typed_legacy_noop = ();\n'),legacy_helper=''))
    return pairs


def inject_legacy(export,pair,text):
    point=pair['legacy']; rel=PERSISTENCE+point['file']; path=export/rel
    old=path.read_text(); anchor=point['anchor']
    if old.count(anchor)!=1: raise RuntimeError('legacy insertion anchor is not unique: '+pair['form'])
    at=old.index(anchor)+(len(anchor) if point['after'] else 0)
    changed=old[:at]+text+old[at:];path.write_text(changed)
    first=old[:at].count('\n')+1
    spans=[{'file':rel,'first':first,'last':first+text.count('\n')-1}]
    patches=[(rel,old,changed)]
    if pair['legacy_helper']:
        rel=PERSISTENCE+'ui_projection.rs';path=export/rel;old=path.read_text();new=old+'\n'+pair['legacy_helper'];path.write_text(new);patches.append((rel,old,new))
    return spans,''.join(''.join(difflib.unified_diff(a.splitlines(True),b.splitlines(True),fromfile='a/'+rel,tofile='b/'+rel)) for rel,a,b in patches)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root',type=Path,default=Path.cwd())
    parser.add_argument('--tree',choices=('s2','s3','s5'),required=True)
    parser.add_argument('--commit',required=True)
    parser.add_argument('--temp-parent',type=Path,required=True)
    parser.add_argument('--temp-prefix',default='typed-s3-',help='task/session prefix for owned mktemp exports')
    parser.add_argument('--out',type=Path,required=True)
    parser.add_argument('--r1-runtime',type=Path,help='candidate-bound raw R1 runtime and S3 G6 text observations from the slot run')
    parser.add_argument('--pairs',help='optional comma-separated form/site diagnostic subset')
    args=parser.parse_args()
    if not re.fullmatch(r'[A-Za-z0-9_.-]+-', args.temp_prefix): parser.error('temp prefix must be a simple name ending in a hyphen')
    root=args.root.resolve(); out=args.out.resolve(); out.mkdir(parents=True,exist_ok=False)
    script_source=Path(__file__).read_bytes(); (out/'script-source.py').write_bytes(script_source)
    rev=subprocess.check_output(['git','rev-parse',args.commit],cwd=root,text=True).strip()
    selected=set(args.pairs.split(',')) if args.pairs else None
    rows=[]
    pairs=PAIRS+legacy_pairs(root)
    if args.tree == 's5':
        # S5 changes only the app port: all core cases retain their S3 expectations.
        pairs = [dict(pair, **{key: dict(pair[key], s5=pair[key]['s3'])
                              for key in ('expected', 'allowed_refusals', 'runtime_expected', 'text_expected')
                              if key in pair}) for pair in pairs] + APP_PAIRS
    keys={p['form']+'/'+p['site'] for p in pairs}
    if len(keys)!=len(pairs): parser.error('duplicate (form, site) in the probe data')
    if selected and not selected<=keys: parser.error('unknown selected pairs: '+', '.join(sorted(selected-keys)))
    for pair in pairs:
        key=pair['form']+'/'+pair['site']
        if selected and key not in selected: continue
        stamp=datetime.datetime.now(datetime.timezone.utc).isoformat()
        slug=re.sub(r'[^A-Za-z0-9_.-]', '_', pair['form']+'-'+pair['site'])
        export=Path(subprocess.check_output(['mktemp','-d','-p',str(args.temp_parent),args.temp_prefix+'XXXXXX'],text=True).strip())
        identity=(export.stat().st_dev,export.stat().st_ino)
        record=dict(pair,tree=args.tree,commit=rev,started_at=stamp,export=str(export),
                    **{tree+'_text': snippet(pair,tree) for tree in pair['expected']})
        record['expected_rc']={t:0 if pair['expected'][t] in (0,'G2-part5') else 101 for t in pair['expected']}
        if 's2_text' in record and 's3_text' in record:
            record['text_diff']=''.join(difflib.unified_diff(record['s2_text'].splitlines(True),record['s3_text'].splitlines(True),fromfile='S2',tofile='S3'))
        # Registration happens before exporting or running a process. Only this exact directory is cleaned.
        with (out/'owned-directories.jsonl').open('a') as f: f.write(json.dumps(record)+'\n')
        try:
            archive=subprocess.Popen(['git','archive',rev],cwd=root,stdout=subprocess.PIPE)
            unpack=subprocess.run(['tar','-x','-C',str(export)],stdin=archive.stdout)
            archive.stdout.close()
            if archive.wait()!=0 or unpack.returncode!=0: raise RuntimeError('source export failed')
            if pair['form'] == 'E11':
                name = re.search(r'ReadSql::([A-Za-z_][A-Za-z0-9_]*)', record[args.tree+'_text'])[1]
                record['read_sql_absence'] = dict(read_sql_absence(export, name), tree=args.tree, commit=rev)
            spans,patch=inject(export,pair,record[args.tree+'_text']); record['insertion_spans']=spans
            stem=slug; (out/(stem+'.patch')).write_text(patch)
            argv=['python3',str(root/'scripts/product/m4measure'),'shared','--','cargo','check','--locked','--offline','-p','hoh-app' if pair['site']=='handler' else 'hoh-core','--lib','--message-format=json']
            log=out/(stem+'.log'); record['argv']=argv
            with log.open('x') as f:
                result=subprocess.run(argv,cwd=export,env=dict(os.environ,CARGO_TARGET_DIR=str(export/'target'),PYTHONDONTWRITEBYTECODE='1'),stdout=f,stderr=subprocess.STDOUT,timeout=180)
            errors=diagnostics(log.read_text(),spans); expected=pair['expected'][args.tree]
            allowed=pair.get('allowed_refusals',{}).get(args.tree,[expected])
            for error in errors:
                error.update(form=pair['form'], site=pair['site'], tree=args.tree)
                if pair['form'] == 'E11':
                    error['read_sql_absence'] = record['read_sql_absence']
                error['classification'] = classification(error, allowed)
            record.update(rc=result.returncode,diagnostics=errors,match=matches(expected,result.returncode,errors,pair.get('allowed_refusals',{}).get(args.tree)),log=str(log),log_sha256=hashlib.sha256(log.read_bytes()).hexdigest())
            if pair['form']=='R1':
                record['runtime_verdict']='NOT_RUN'
                record['compile_match']=record['match']
                try:
                    if args.r1_runtime is None: raise ValueError('R1 runtime record not supplied')
                    observed=json.loads(args.r1_runtime.read_text())
                    if observed['commit']!=rev or observed['tree']!=args.tree:
                        raise ValueError('R1 runtime record belongs to a different tree/commit')
                    runtime_log=root/observed['log']
                    if hashlib.sha256(runtime_log.read_bytes()).hexdigest()!=observed['log_sha256']:
                        raise ValueError('R1 runtime log digest differs')
                    site=observed['sites'][pair['site']]
                    if site['reached']!=1: raise ValueError('R1 insertion site was not reached exactly once')
                    caught=site['caught_by_g6']
                    runtime_match=caught==pair['runtime_expected'][args.tree]
                    record.update(runtime_observed=site,runtime_record=str(args.r1_runtime),runtime_log=observed['log'],runtime_verdict='MATCH' if runtime_match else 'MISMATCH')
                    record['match'] &= runtime_match
                    if args.tree in ('s3', 's5'):
                        text_site = observed['text_sites'][pair['site']]
                        text_log = root / text_site['log']
                        if hashlib.sha256(text_log.read_bytes()).hexdigest() != text_site['log_sha256']:
                            raise ValueError('R1 text log digest differs')
                        module, function = ('questions', 'open') if pair['site']=='questions' else ('commands', 'run_projection' if pair['site']=='root' else 'degraded_tracking')
                        expected_problem = f'G6: Connection::open* outside the four production sites and the listed debug observers: {module}::{function}::'
                        text_match = text_site['rc']==101 and text_site['problems']==[expected_problem] and text_site['baseline_rc']==0
                        record.update(text_observed=text_site, text_verdict='MATCH' if text_match else 'MISMATCH')
                        record['match'] &= text_match
                except (OSError,ValueError,KeyError) as error:
                    record.update(match=False,runtime_error=str(error))
            if pair['site']=='register':
                guard=prepare_guard(export,root/'scripts/product/m4measure')
                judged=subprocess.run([str(guard),str(export/PERSISTENCE/'query_sql/readers.rs')],capture_output=True,text=True)
                expected_messages=["query_sql/readers.rs: `cfg!` makes the file build-dependent"] if pair['form']=='ATK3' else []
                record.update(guard_rc=judged.returncode,guard_diagnostics=judged.stdout.splitlines(),guard_stderr=judged.stderr)
                record['match']=(result.returncode==0 and not errors and judged.returncode==int(bool(expected_messages)) and judged.stdout.splitlines()==expected_messages)

        except Exception as error:
            record.update(match=False,harness_failure=str(error))
        finally:
            actual=export.lstat()
            if export.is_symlink() or (actual.st_dev,actual.st_ino)!=identity:
                raise RuntimeError('owned export directory identity changed; refusing cleanup')
            shutil.rmtree(export)
        if not record['match'] and record.get('diagnostics'):
            record['harness_failure']='unexpected compiler outcome or primary span outside insertion (not a match)'
        record['verdict']='MATCH' if record['match'] else 'MISMATCH'
        record['ended_at']=datetime.datetime.now(datetime.timezone.utc).isoformat(); rows.append(record)
        with (out/'results.jsonl').open('a') as f: f.write(json.dumps(record)+'\n')
        print(json.dumps({k:record.get(k) for k in ('form','site','group','rc','verdict','harness_failure')}),flush=True)
    (out/'table.json').write_text(json.dumps(rows,indent=2)+'\n')
    (out/'run.json').write_text(json.dumps({'script_sha256':hashlib.sha256(script_source).hexdigest(),'commit':rev,'tree':args.tree,'pairs':len(rows),'deferred':[] if args.tree == 's5' else DEFERRED,'mismatches':sum(not r['match'] for r in rows)},indent=2)+'\n')
    return int(not rows or any(not r['match'] for r in rows))


if __name__=='__main__':
    raise SystemExit(main())

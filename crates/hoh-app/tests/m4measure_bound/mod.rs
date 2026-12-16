//! The measurement's own way from a run's directory to its model (DC-T10S2B-OBS r6 A1.7), for the embedded python of
//! m4measure_driver.rs and m4measure_tui.rs.

/// The prelude of an embedded python script (argv 1: the repository): the measurement's modules, and `bound(d, exe)`: the
/// run in `d` replayed by the build `exe`, bound in an evidence directory of its own (tui_bind.bind_run) and read back
/// from there (tui_path.read_run): (the model, what the binding said). Without `exe` the measured build is a stand-in whose
/// replay writes the report that stands there (none: nothing), so that one is bound, or refused, as it stands: the binding
/// itself takes no report from before its replay (Amendment 9 C24, R-2055).
pub const BOUND: &str = r##"
import json, os, sys, tempfile
from pathlib import Path
sys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')
import collect, tui_bind, tui_path
from deadline import Deadline
from proc import sha256_file
for name in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO'):
    os.environ.pop(name, None)
def evidence(root, exe):
    ev = Path(root) / 'ev'
    collect.begin(ev)
    built = {'path': str(exe), 'sha256': sha256_file(Path(exe))}
    collect.bound_json(ev, ev / 'm4/builds.json', {'builds': {'candidate': {'binaries': {'m4_measure': built}}}})
    return ev
def bound(d, exe=None):
    with tempfile.TemporaryDirectory(prefix='m4t10s2b-ev-') as root:
        if exe is None:
            exe, there, kept = Path(root) / 'as-it-is', Path(d) / 'replay.json', Path(root) / 'kept.json'
            if there.exists():
                kept.write_bytes(there.read_bytes())
            exe.write_text(f'#!/bin/sh\n[ ! -e "{kept}" ] || cp "{kept}" "$3/replay.json"\n')
            exe.chmod(0o755)
        ev, said = evidence(root, exe), []
        tui_bind.bind_run(ev, Path(d), 'tui-service-1', Deadline.after(300), said.append)
        return tui_path.read_run(ev, 'tui-service-1'), said
"##;

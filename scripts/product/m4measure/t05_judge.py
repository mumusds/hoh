"""Record-only T05 component clauses over the S2-B replay model."""
from pathlib import Path

import tui_path


def first_screens(model, plan):
    return tui_path.input_verdict(model)


def before_copy(project: Path, records: dict):
    return {kind: project / '.hoh/exports' / (rec['sha256'] + '.txt') for kind, rec in records.items()}


def copy_and_commands(model, project, records, receipts, before, *, run_id, candidate_id, events):
    attempts = tui_path.command_facts(model)
    return dict(status='FAIL' if attempts['invalid'] or attempts['attempts'] else 'PASS',
                gate=False, mode='component', attempts=attempts)


def pages_and_debug(model, debug, owners, *, tool_artifacts):
    return dict(tui_path.cache_verdict(model), gate=False, mode='component')

-- CR-044 DRAFT: proposed 004; never applied to the source checkout.
BEGIN;
ALTER TABLE ui_index_generations ADD COLUMN access_version INTEGER NOT NULL DEFAULT 4 CHECK(access_version IN (3,4));
UPDATE ui_index_generations SET access_version=3;
-- Backfill sub-checkpoints only. A live fanout is atomic and leaves no pending cursor.
-- Ready uses the post-write watermark and must affect exactly one row (Appendix C).
ALTER TABLE ui_index_generations ADD COLUMN pending_seq INTEGER REFERENCES events(seq);
ALTER TABLE ui_index_generations ADD COLUMN pending_key TEXT CHECK(
 (pending_seq IS NULL AND pending_key IS NULL) OR
 (pending_seq IS NOT NULL AND pending_seq>indexed_through AND pending_seq<=target_watermark
  AND index_ready=0 AND active=0 AND pending_key IS NOT NULL AND json_valid(pending_key)
  AND json_type(pending_key,'$.phase') IS NOT NULL
  AND json_extract(pending_key,'$.phase') IN ('tasks','publications','winners','finish'))
);
ALTER TABLE ui_event_index RENAME TO ui_event_index_v3;
CREATE TABLE ui_event_index(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    seq INTEGER NOT NULL REFERENCES events(seq),
    run_id TEXT REFERENCES runs(run_id),
    iteration_key TEXT,
    attempt_id TEXT REFERENCES attempts(attempt_id),
    role TEXT,
    role_epoch INTEGER CHECK(role_epoch IS NULL OR role_epoch>0),
    session_id TEXT REFERENCES sessions(session_id),
    PRIMARY KEY(generation,seq),
    FOREIGN KEY(generation,iteration_key) REFERENCES ui_iteration_ranges(generation,iteration_key),
    CHECK(iteration_key IS NULL OR run_id IS NOT NULL)
);
CREATE INDEX ui4_events_run_seq ON ui_event_index(generation,run_id,seq);
CREATE INDEX ui4_events_iteration_seq ON ui_event_index(generation,iteration_key,seq);
CREATE INDEX ui4_events_attempt_seq ON ui_event_index(generation,attempt_id,seq);
CREATE INDEX ui4_events_role_seq ON ui_event_index(generation,role,seq);
CREATE INDEX ui4_events_session_seq ON ui_event_index(generation,session_id,seq);
-- DC-S5d: exact H13 member keys; no class and no inferred Attempt membership.
ALTER TABLE ui_event_index ADD COLUMN h13_session_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN h13_from_session_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN h13_to_session_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN h13_from_role_epoch INTEGER;
ALTER TABLE ui_event_index ADD COLUMN h13_to_role_epoch INTEGER;
CREATE INDEX ui4_events_epoch_seq ON ui_event_index(generation,role_epoch,seq);
CREATE INDEX ui4_events_h13_session_seq ON ui_event_index(generation,h13_session_id,seq) WHERE h13_session_id IS NOT NULL;
CREATE INDEX ui4_events_h13_from_session_seq ON ui_event_index(generation,h13_from_session_id,seq) WHERE h13_from_session_id IS NOT NULL;
CREATE INDEX ui4_events_h13_to_session_seq ON ui_event_index(generation,h13_to_session_id,seq) WHERE h13_to_session_id IS NOT NULL;
CREATE INDEX ui4_events_h13_from_epoch_seq ON ui_event_index(generation,h13_from_role_epoch,seq) WHERE h13_from_role_epoch IS NOT NULL;
CREATE INDEX ui4_events_h13_to_epoch_seq ON ui_event_index(generation,h13_to_role_epoch,seq) WHERE h13_to_role_epoch IS NOT NULL;
-- The replacement projection above is empty; add all identity columns before backfill.
ALTER TABLE ui_event_index ADD COLUMN input_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN task_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN candidate_id TEXT;
ALTER TABLE ui_event_index ADD COLUMN kind TEXT;
ALTER TABLE ui_event_index ADD COLUMN effective INTEGER NOT NULL DEFAULT 0 CHECK(effective IN (0,1));
CREATE INDEX ui_events_effective_kind_h ON ui_event_index(run_id,kind,effective,seq);
CREATE INDEX ui_events_input_kind_h ON ui_event_index(generation,input_id,kind,seq) WHERE input_id IS NOT NULL;
CREATE INDEX ui_events_task_kind_h ON ui_event_index(generation,task_id,kind,seq) WHERE task_id IS NOT NULL;
CREATE INDEX ui_events_candidate_kind_h ON ui_event_index(generation,candidate_id,kind,seq) WHERE candidate_id IS NOT NULL;
-- CR044-EVIDENCE-INDEX: the only authoritative-index exception to CR-028 section 2, line 135.
-- Its nonempty build needs a separate component measurement: the C5 fixture has no evidence.
CREATE INDEX evidence_candidate_outcome ON evidence(candidate_id,outcome);
CREATE TABLE ui_run_winner_facts(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 run_id TEXT NOT NULL REFERENCES runs(run_id),
 seq INTEGER NOT NULL REFERENCES events(seq),
 task_id TEXT REFERENCES tasks(task_id),
 PRIMARY KEY(generation,run_id,seq)
);
CREATE TABLE ui_task_heads(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 task_id TEXT NOT NULL, run_id TEXT NOT NULL, state TEXT NOT NULL,
 known INTEGER NOT NULL CHECK(known IN (0,1)),
 started_sec INTEGER NOT NULL, started_ns INTEGER NOT NULL,
 PRIMARY KEY(generation,task_id)
);
CREATE INDEX ui_task_head_rank ON ui_task_heads(generation,run_id,state,known DESC,started_sec DESC,started_ns DESC,task_id);
CREATE TABLE ui_attempt_heads(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 attempt_id TEXT NOT NULL, task_id TEXT NOT NULL, state TEXT NOT NULL,
 started_at TEXT, PRIMARY KEY(generation,attempt_id)
);
CREATE INDEX ui_attempt_head_task ON ui_attempt_heads(generation,task_id,state,attempt_id);
-- A plan.imported / decision event can affect several task identities at one event seq.
CREATE TABLE ui_task_facts(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 seq INTEGER NOT NULL REFERENCES events(seq), task_id TEXT NOT NULL,
 run_id TEXT NOT NULL, birth INTEGER NOT NULL CHECK(birth IN (0,1)),
 state TEXT NOT NULL, running_count INTEGER NOT NULL CHECK(running_count BETWEEN 0 AND 2),
 running_attempt_id TEXT, rank_known INTEGER NOT NULL CHECK(rank_known IN (0,1)),
 started_sec INTEGER NOT NULL, started_ns INTEGER NOT NULL,
 PRIMARY KEY(generation,task_id,seq)
);
CREATE INDEX ui_task_birth_h ON ui_task_facts(generation,run_id,birth,seq,task_id) WHERE birth=1;
CREATE TABLE ui_pending_runs(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 source_seq INTEGER NOT NULL REFERENCES events(seq),
 run_id TEXT NOT NULL REFERENCES runs(run_id),
 PRIMARY KEY(generation,source_seq,run_id)
);
CREATE TABLE ui_evidence_publications(
 generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
 evidence_id TEXT NOT NULL, seq INTEGER NOT NULL REFERENCES events(seq),
 PRIMARY KEY(generation,evidence_id,seq)
);

UPDATE ui_index_generations SET active=0 WHERE active=1;
INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active)
 SELECT coalesce(max(generation),0)+1,(SELECT coalesce(max(seq),0) FROM events),4,
        NOT EXISTS(SELECT 1 FROM events),NOT EXISTS(SELECT 1 FROM events) FROM ui_index_generations;
INSERT INTO schema_migrations VALUES(4,'2026-11-28T00:00:00Z');
PRAGMA user_version=4;
COMMIT;

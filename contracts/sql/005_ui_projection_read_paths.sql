-- Migration 5 (CR-046): rebuildable generation-scoped access paths for getRun.projection.ui.
-- Only empty derived structures and a metadata rebuild of ui_index_generations (small table)
-- are executed here; no authoritative event, candidate, evidence or acceptance row is scanned
-- or changed (CR-028 section 2, line 135). Backfill populates generation v5 in one event pass.
BEGIN;
CREATE TABLE ui_index_generations_new(
    generation INTEGER PRIMARY KEY CHECK(generation>0),
    indexed_through INTEGER NOT NULL DEFAULT 0 CHECK(indexed_through>=0),
    target_watermark INTEGER NOT NULL CHECK(target_watermark>=indexed_through),
    index_ready INTEGER NOT NULL DEFAULT 0 CHECK(index_ready IN (0,1)),
    active INTEGER NOT NULL DEFAULT 0 CHECK(active IN (0,1)),
    access_version INTEGER NOT NULL DEFAULT 5 CHECK(access_version IN (3,4,5)),
    pending_seq INTEGER REFERENCES events(seq),
    pending_key TEXT CHECK(
     (pending_seq IS NULL AND pending_key IS NULL) OR
     (pending_seq IS NOT NULL AND pending_seq>indexed_through AND pending_seq<=target_watermark
      AND index_ready=0 AND active=0 AND pending_key IS NOT NULL AND json_valid(pending_key)
      AND json_type(pending_key,'$.phase') IS NOT NULL
      AND json_extract(pending_key,'$.phase') IN ('tasks','publications','winners','finish'))
    ),
    CHECK(active=0 OR index_ready=1)
);
INSERT INTO ui_index_generations_new(generation,indexed_through,target_watermark,index_ready,active,access_version,pending_seq,pending_key)
 SELECT generation,indexed_through,target_watermark,index_ready,active,access_version,pending_seq,pending_key FROM ui_index_generations;
DROP TABLE ui_index_generations;
ALTER TABLE ui_index_generations_new RENAME TO ui_index_generations;
CREATE UNIQUE INDEX ui_one_active_generation ON ui_index_generations(active) WHERE active=1;

-- Writer/backfill frontier for one run's current candidate. Read routes never query this table.
-- candidate_state is the writer's apply_transition result. A non-ACCEPTED current candidate keeps
-- its id and commit with accepted_seq NULL so a later accept can replay. ACCEPTED requires accepted_seq.
CREATE TABLE ui_project_baseline_runs(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    project_id TEXT NOT NULL REFERENCES projects(project_id),
    run_id TEXT NOT NULL REFERENCES runs(run_id),
    completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1)),
    candidate_id TEXT REFERENCES candidates(candidate_id),
    git_commit TEXT CHECK(git_commit IS NULL OR length(git_commit) IN (40,64)),
    accepted_seq INTEGER REFERENCES events(seq),
    candidate_state TEXT CHECK(candidate_state IS NULL OR candidate_state IN ('FROZEN','VERIFYING','ACCEPTED','REJECTED','STALE','INVALID')),
    PRIMARY KEY(generation,run_id),
    CHECK(
        (candidate_id IS NULL AND git_commit IS NULL AND accepted_seq IS NULL AND candidate_state IS NULL)
        OR (candidate_id IS NOT NULL AND git_commit IS NOT NULL AND candidate_state IS NOT NULL
            AND candidate_state <> 'ACCEPTED' AND accepted_seq IS NULL)
        OR (candidate_id IS NOT NULL AND git_commit IS NOT NULL AND accepted_seq IS NOT NULL
            AND candidate_state = 'ACCEPTED')
    )
);
CREATE INDEX ui_project_baseline_rank
    ON ui_project_baseline_runs(generation,project_id,completed,accepted_seq DESC,run_id)
    WHERE completed=1 AND accepted_seq IS NOT NULL;

-- Immutable historical project baseline snapshots at each relevant source event seq; NULLs denote no baseline.
CREATE TABLE ui_project_baseline_facts(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    project_id TEXT NOT NULL REFERENCES projects(project_id),
    seq INTEGER NOT NULL REFERENCES events(seq),
    run_id TEXT REFERENCES runs(run_id),
    candidate_id TEXT REFERENCES candidates(candidate_id),
    git_commit TEXT CHECK(git_commit IS NULL OR length(git_commit) IN (40,64)),
    accepted_seq INTEGER REFERENCES events(seq),
    PRIMARY KEY(generation,project_id,seq),
    CHECK((run_id IS NULL AND candidate_id IS NULL AND git_commit IS NULL AND accepted_seq IS NULL)
       OR (run_id IS NOT NULL AND candidate_id IS NOT NULL AND git_commit IS NOT NULL AND accepted_seq IS NOT NULL))
);

-- Historical count of unsettled baseline test processes per run at each start/end event seq.
CREATE TABLE ui_run_baseline_process_facts(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    run_id TEXT NOT NULL REFERENCES runs(run_id),
    seq INTEGER NOT NULL REFERENCES events(seq),
    unsettled_count INTEGER NOT NULL CHECK(unsettled_count>=0),
    PRIMARY KEY(generation,run_id,seq)
);

-- Historical public.activity / public.usage index partitioned by the shared bool current predicate (0 or 1).
CREATE TABLE ui_run_last_activity_facts(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    run_id TEXT NOT NULL REFERENCES runs(run_id),
    current INTEGER NOT NULL CHECK(current IN (0,1)),
    seq INTEGER NOT NULL REFERENCES events(seq),
    PRIMARY KEY(generation,run_id,current,seq)
);

-- Upgrade an untouched v4 generation (fresh empty DB or a building v4 with no checkpoint) in place;
-- otherwise deactivate any still-active pre-v5 generation and open a building v5 generation.
UPDATE ui_index_generations
   SET access_version=5
 WHERE generation=(SELECT max(generation) FROM ui_index_generations)
   AND access_version=4
   AND indexed_through=0
   AND pending_seq IS NULL
   AND pending_key IS NULL
   AND (NOT EXISTS(SELECT 1 FROM events) OR (index_ready=0 AND active=0));
UPDATE ui_index_generations
   SET active=0
 WHERE active=1 AND access_version<5;
INSERT INTO ui_index_generations(generation,target_watermark,access_version,index_ready,active)
 SELECT (SELECT coalesce(max(generation),0)+1 FROM ui_index_generations),
        (SELECT coalesce(max(seq),0) FROM events),
        5,
        NOT EXISTS(SELECT 1 FROM events),
        NOT EXISTS(SELECT 1 FROM events)
  WHERE NOT EXISTS(SELECT 1 FROM ui_index_generations WHERE access_version=5);

INSERT INTO schema_migrations VALUES(5,'2026-11-29T00:00:00Z');
PRAGMA user_version=5;
COMMIT;

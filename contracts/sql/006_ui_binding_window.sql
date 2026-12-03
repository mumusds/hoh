-- Migration 6 (CR-052): the binding index of the activity window (getRun.projection.activity, AC-014-04).
-- Additive: one index on the rebuildable ui_event_index; no table, row or existing index changes, and no
-- authoritative table is scanned (CR-028 section 2). BINDING_WINDOW reads one binding's latest rows by it.
BEGIN;
CREATE INDEX ui_events_binding_seq ON ui_event_index(generation,run_id,role,role_epoch,seq);
INSERT INTO schema_migrations VALUES(6,'2026-12-03T00:00:00Z');
PRAGMA user_version=6;
COMMIT;

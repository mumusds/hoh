-- Migration 8 (CR-067): the kind-leading index of events (S2CP-07, AC-064-02).
-- Additive: one index; no table, row or existing index changes. Building it reads events once, here.
BEGIN;
CREATE INDEX events_kind_seq ON events(kind,seq);
INSERT INTO schema_migrations VALUES(8,'2026-12-17T00:00:00Z');
PRAGMA user_version=8;
COMMIT;

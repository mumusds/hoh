-- Migration 7 (CR-064): the binding lookup of attempts. getRun.projection.activity takes a binding's current
-- attempt from the attempts table (DC-CTXUSE F3'): attempt_bindings mirrors each attempt's (run, role, role_epoch)
-- in creation order, kept equal to attempts JOIN tasks by triggers in the same transaction as every write.
-- Maintenance (CR-066): a later migration that rebuilds tasks or attempts drops these five triggers before the
-- rebuild and creates them again after it; its migration test compares the mirror with attempts JOIN tasks.
BEGIN;
CREATE TABLE attempt_bindings(seq INTEGER PRIMARY KEY, attempt_id TEXT NOT NULL UNIQUE, run_id TEXT NOT NULL, role TEXT NOT NULL, role_epoch INTEGER NOT NULL);
CREATE INDEX attempt_bindings_binding ON attempt_bindings(run_id,role,role_epoch,seq);
INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT a.attempt_id,t.run_id,t.role,a.role_epoch FROM attempts a JOIN tasks t ON t.task_id=a.task_id ORDER BY a.rowid;
CREATE TRIGGER attempt_bindings_insert AFTER INSERT ON attempts BEGIN INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT NEW.attempt_id,t.run_id,t.role,NEW.role_epoch FROM tasks t WHERE t.task_id=NEW.task_id; END;
CREATE TRIGGER attempt_bindings_update AFTER UPDATE OF attempt_id,task_id,role_epoch ON attempts BEGIN DELETE FROM attempt_bindings WHERE attempt_id=OLD.attempt_id AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.task_id=NEW.task_id); UPDATE attempt_bindings SET attempt_id=NEW.attempt_id,run_id=(SELECT t.run_id FROM tasks t WHERE t.task_id=NEW.task_id),role=(SELECT t.role FROM tasks t WHERE t.task_id=NEW.task_id),role_epoch=NEW.role_epoch WHERE attempt_id=OLD.attempt_id; INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT NEW.attempt_id,t.run_id,t.role,NEW.role_epoch FROM tasks t WHERE t.task_id=NEW.task_id AND NOT EXISTS(SELECT 1 FROM attempt_bindings b WHERE b.attempt_id=NEW.attempt_id); END;
CREATE TRIGGER attempt_bindings_delete AFTER DELETE ON attempts BEGIN DELETE FROM attempt_bindings WHERE attempt_id=OLD.attempt_id; END;
CREATE TRIGGER attempt_bindings_task AFTER UPDATE OF run_id,role ON tasks BEGIN UPDATE attempt_bindings SET run_id=NEW.run_id,role=NEW.role WHERE attempt_id IN (SELECT a.attempt_id FROM attempts a WHERE a.task_id=NEW.task_id); END;
CREATE TRIGGER attempt_bindings_task_insert AFTER INSERT ON tasks BEGIN UPDATE attempt_bindings SET run_id=NEW.run_id,role=NEW.role WHERE attempt_id IN (SELECT a.attempt_id FROM attempts a WHERE a.task_id=NEW.task_id); INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT a.attempt_id,NEW.run_id,NEW.role,a.role_epoch FROM attempts a WHERE a.task_id=NEW.task_id AND NOT EXISTS(SELECT 1 FROM attempt_bindings b WHERE b.attempt_id=a.attempt_id) ORDER BY a.rowid; END;
INSERT INTO schema_migrations VALUES(7,'2026-12-16T00:00:00Z');
PRAGMA user_version=7;
COMMIT;

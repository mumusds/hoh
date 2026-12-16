# CR-066 · attempt_bindings 的触发器补全（迁移 7 修订）

ID：CR-066
状态：APPROVED
批准人：CTO（主会话），依 CR-003 D1 预授权，2026-12-16。处置 P2 第 3 轮审查的 CTXHIST-R-302（Claude A 半）、CTXHIST-R-350 和 CTXHIST-R-351（Pi B 半）。
日期：2026-12-16
基线：起草于 `task/M4-ctxhist` 的 revision 45（CR-064）。修改受锁文件 `contracts/sql/007_attempt_bindings.sql`，执行 `python3 tools/baseline.py relock --cr docs/cr/CR-066-attempt-bindings-triggers.md` 重锁为 revision 46。合入前若 `main` 的锁已变化，就在 `main` 之上依次重做 CR-064 和 CR-066 的 relock。不改其他受锁文件。
关联：CR-064；REQ-014 / AC-014-01、AC-014-03；DC-CTXUSE Amendment 11（`.hoh-dev/m4t11/dc-ctxuse.md`）；审查记录 `.hoh-dev/ctxuse/ctxhist-review3-A-claude-final.txt`、`ctxhist-review3-B-pi-final.txt`。

## 背景

迁移 7 还没有合入 `main`，任何已发布的库都没有执行过它。所以可以直接修改 007 的文本，不需要迁移 8。CR-064 已经提交并重锁，按 `tools/baseline.py` 的规则，后续修改要另立 CR。

P2 第 3 轮的两半审查都通过（无 critical/high），但对 CR-064 的四个触发器各找到一个缺口：

- **CTXHIST-R-302（low）。** `REPLACE INTO tasks` 改已有任务的角色，在外键生效时也能提交。这条语句只触发 tasks 的 INSERT，不触发 UPDATE，所以镜像保留旧角色，与 JOIN 不一致。CR-064 的不变式写的是“外键生效的库中，任何已提交状态下”都一致，字面上不成立。证据：`ctxhist-review3-A-claude-evidence/scripts/mirror_fuzz.py`。
- **CTXHIST-R-350（low）。** 外键关闭时，先写入、找不到任务的 Attempt 永远进不了镜像：任务之后再插入，或 task_id 改回存在的任务，都不会补收。证据：`ctxhist-review3-B-pi-evidence/probes/probe_triggers.py` 的 M1/M1b/M2/M2b。
- **CTXHIST-R-351（low）。** 以后如果有迁移像迁移 2 那样重建 tasks 或 attempts，必须先删除再重建这些触发器。否则 `legacy_alter_table=OFF` 时 RENAME 报错并回滚，`legacy_alter_table=ON` 时重建后的表上触发器静默丢失。

## 决定

1. **007 的全文改为下面这段。** 与 CR-064 相比：
   - `attempt_bindings_update` 的末尾增加一句补收：Attempt 改指向一个存在的任务、而镜像中还没有它时，插入它的行。
   - 新增触发器 `attempt_bindings_task_insert`（AFTER INSERT ON tasks）：
     - 先更新该任务已有 Attempt 的镜像行，覆盖 REPLACE；
     - 再按 `attempts.rowid` 顺序补收镜像中还没有的 Attempt。
   - 头注释写明维护约束（第 3 条）。
   - 表、索引、回填和其余三个触发器逐字不变。

   ```sql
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
   ```

2. **一致性不变式。** 不变式仍限于外键生效的库，但现在包括 `REPLACE INTO tasks` 和 `INSERT OR REPLACE INTO attempts`，`recursive_triggers` 开或关都成立：
   - 镜像的 (attempt_id, run_id, role, role_epoch) 集合等于 attempts JOIN tasks；
   - 已有行的 seq 先后不变。REPLACE 走更新分支，不删除、不重插镜像行。

   以下情况明确不在不变式内：
   - **外键关闭时删除带 Attempt 的任务。** 外键生效时这样的删除被拒绝。镜像保留该 Attempt 的行。
   - **不增加 `AFTER DELETE ON tasks` 触发器。** 原因是 `recursive_triggers=ON` 时，`REPLACE INTO tasks` 会先触发删除：镜像行会被删掉再重插，seq 随之改变，创建顺序就丢了。
   - **补收的行排在现有行之后。** 补收只发生在外键关闭的写入之后，产品连接不会出现这种情况。
3. **维护约束（R-351）。** 以后重建 tasks 或 attempts 的迁移：
   - 必须在重建前 DROP 这五个触发器，重建后按本 CR 的文本重新 CREATE；
   - 它的迁移测试复用 `assert_attempt_bindings`，把镜像与手写的 JOIN 按位置比较。

## 验证

本节是自测要求，不是验收。

- 一致性测试（`persistence/migration/tests.rs` 的 `cr064_attempt_bindings_follow_writes_and_preserve_seq_across_vacuum` 或新增的 `cr066_*`）补充以下情形：
  - `REPLACE INTO tasks` 改角色，`recursive_triggers` 开、关各一次，镜像等于 JOIN、seq 不变；
  - 外键关闭时先写 Attempt、后写任务；
  - 外键关闭时 task_id 改到不存在的任务，再改回来。

  每种情形写入后，镜像都按位置等于 JOIN。这些情形在 CR-064 的 007 上为红。
- 两个审查者的探针在新 007 上重跑，作为主会话核查。在 CR-064 的 007 上：
  - `probe_triggers.py`：失败项 8 → 4。M1、M1b、M2、M2b 转为 OK，剩下的是本 CR 第 2 条声明在外的 M3、两条重建情形和一条非不一致的期望项 C'。
  - `mirror_fuzz.py`：2×20000 步无不一致，REPLACE INTO tasks 一致。

  主会话起草时已在 `.hoh-dev/ctxuse/cr066-lead-validation/` 中实测（同一 SQL：root/contracts/sql/007 由本 CR 的代码块原样取出，日志 probe_triggers.log、mirror_fuzz.log）。实现完成后在分支头上复跑。
- 变异体：去掉 `attempt_bindings_task_insert`、去掉 update 触发器的补收句，各被一条指名测试杀死。
- `python3 tools/baseline.py verify` 在 relock 之后通过，迁移测试与计划测试不变。

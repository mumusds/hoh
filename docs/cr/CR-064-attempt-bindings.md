# CR-064 · 绑定的当前 Attempt 按索引取：attempt_bindings 派生表（迁移 7）

ID：CR-064
状态：APPROVED
批准人：CTO（主会话），依 CR-003 D1 预授权，2026-12-16。处置 CTXHIST-STOP-05（P2 fix 2）：按 DC-CTXUSE Amendment 10 F3'，从 attempts 表有界地取绑定的当前 Attempt。
日期：2026-12-16
基线：起草于 HOH-BASELINE-1.1 revision 44（`task/M4-ctxhist` 已变基到 `main`）。新增受锁文件 `contracts/sql/007_attempt_bindings.sql`，执行 `python3 tools/baseline.py relock --cr docs/cr/CR-064-attempt-bindings.md --add contracts/sql/007_attempt_bindings.sql` 重锁为 revision 45；合入前若 `main` 的锁已变化，在 `main` 之上重做 relock。不改其他受锁文件。`scripts/product/persistence-whitelist.json` 增加 007 条目（不在锁内）。`tests/check-plan.json` 不改。
关联：REQ-014 / AC-014-01、AC-014-03、AC-014-04；CTXHIST-R-200、CTXHIST-STOP-05；DC-CTXUSE Amendment 10、11（`.hoh-dev/m4t11/dc-ctxuse.md`）；CR-028 §2；CR-052；owner 指令 2026-12-15 第 2 项。

## 背景

getRun 的 `projection.activity` 要为每个角色绑定 (run, role, role_epoch) 给出当前 Attempt 的模型、上下文、费用、状态和时间。P2 第 2 轮审查的 CTXHIST-R-200（high，已用探针复现）显示：会话未命中时，fix 1 只在 256 行活动窗口内挑选当前 Attempt。新 Attempt 在窗口里还没有事实时永远当不上“当前”，旧 Attempt 的 model-a、25/100、$1.25 和时间被当作当前值显示。

DC-CTXUSE Amendment 10 F3' 规定：当前 Attempt 从 attempts 表取。会话命中时取该会话的 Attempt，否则取该 (run, role, role_epoch) 最新的 Attempt。每个绑定只用一次有界的索引查询，读取量不随历史增长。

现有结构做不到这一点（CTXHIST-STOP-05，`.hoh-dev/self-tests/m4-ctxhist/fix2-attempt1/plan.log`）：

- run 和 role 在 tasks 上，role_epoch 和创建顺序在 attempts 上，没有哪个索引同时覆盖这几列。
- `ui_events_binding_seq` 只索引事件，覆盖不到还没有事件的 Attempt。
- 内存库诊断中，其他角色的历史从 100 条增到 800 条时，三种可行写法的 VM 步数分别为 550→4050、1345→10445、1532→12032，都超过既有上限（1.5 倍加 64）。

## 决定

1. 迁移 7，`contracts/sql/007_attempt_bindings.sql`，全文：

   ```sql
   -- Migration 7 (CR-064): the binding lookup of attempts. getRun.projection.activity takes a binding's current
   -- attempt from the attempts table (DC-CTXUSE F3'): attempt_bindings mirrors each attempt's (run, role, role_epoch)
   -- in creation order, kept equal to attempts JOIN tasks by triggers in the same transaction as every write.
   BEGIN;
   CREATE TABLE attempt_bindings(seq INTEGER PRIMARY KEY, attempt_id TEXT NOT NULL UNIQUE, run_id TEXT NOT NULL, role TEXT NOT NULL, role_epoch INTEGER NOT NULL);
   CREATE INDEX attempt_bindings_binding ON attempt_bindings(run_id,role,role_epoch,seq);
   INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT a.attempt_id,t.run_id,t.role,a.role_epoch FROM attempts a JOIN tasks t ON t.task_id=a.task_id ORDER BY a.rowid;
   CREATE TRIGGER attempt_bindings_insert AFTER INSERT ON attempts BEGIN INSERT INTO attempt_bindings(attempt_id,run_id,role,role_epoch) SELECT NEW.attempt_id,t.run_id,t.role,NEW.role_epoch FROM tasks t WHERE t.task_id=NEW.task_id; END;
   CREATE TRIGGER attempt_bindings_update AFTER UPDATE OF attempt_id,task_id,role_epoch ON attempts BEGIN DELETE FROM attempt_bindings WHERE attempt_id=OLD.attempt_id AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.task_id=NEW.task_id); UPDATE attempt_bindings SET attempt_id=NEW.attempt_id,run_id=(SELECT t.run_id FROM tasks t WHERE t.task_id=NEW.task_id),role=(SELECT t.role FROM tasks t WHERE t.task_id=NEW.task_id),role_epoch=NEW.role_epoch WHERE attempt_id=OLD.attempt_id; END;
   CREATE TRIGGER attempt_bindings_delete AFTER DELETE ON attempts BEGIN DELETE FROM attempt_bindings WHERE attempt_id=OLD.attempt_id; END;
   CREATE TRIGGER attempt_bindings_task AFTER UPDATE OF run_id,role ON tasks BEGIN UPDATE attempt_bindings SET run_id=NEW.run_id,role=NEW.role WHERE attempt_id IN (SELECT a.attempt_id FROM attempts a WHERE a.task_id=NEW.task_id); END;
   INSERT INTO schema_migrations VALUES(7,'2026-12-16T00:00:00Z');
   PRAGMA user_version=7;
   COMMIT;
   ```

   - `seq` 是 INTEGER PRIMARY KEY，记录创建顺序，等于插入时 attempts 的 rowid 顺序。attempts 没有 INTEGER PRIMARY KEY，VACUUM 可能改写它的 rowid；`seq` 是该表自己的主键，VACUUM 不改它。
   - 只有删掉 seq 最大的行时，SQLite 才会复用这个值。复用后它仍大于所有现存行，所以现存行的先后关系不变。
   - 表上没有外键：它是 attempts JOIN tasks 的镜像，一致性由触发器在同一事务内保证。
   - 只有 Attempt 的任务不存在（外键关闭的测试库）时，镜像才不收录它。这样的 Attempt 不属于任何 Run。
2. **F3' 的取法。** 会话未命中时，绑定的当前 Attempt 由下面这一条查询给出，在同一读事务（H）内执行：

   ```sql
   SELECT a.<所需列> FROM attempt_bindings b JOIN attempts a ON a.attempt_id=b.attempt_id
   WHERE b.run_id=?1 AND b.role=?2 AND b.role_epoch=?3 ORDER BY b.seq DESC LIMIT 1
   ```

   期望的 `EXPLAIN QUERY PLAN` 为：
   - `SEARCH b USING INDEX attempt_bindings_binding (run_id=? AND role=? AND role_epoch=?)`（不是覆盖索引：JOIN 需要的 attempt_id 不在索引里，SQLite 按 seq（rowid 别名）读出 b 的一行；不出现 `USE TEMP B-TREE`）；
   - `SEARCH a USING INDEX sqlite_autoindex_attempts_1 (attempt_id=?)`。

   勘误（2026-12-16，CTXHIST-STOP-06）：本 CR 初稿把第一行写成了 `USING COVERING INDEX`，这是错的。两个 SQLite 版本（内置 3.54.1、系统 3.46.1）给出的都是上面的计划；本绑定的历史从 100 条增到 800 条时，查询都是 25 个 VM 步（`.hoh-dev/self-tests/m4-ctxhist/fix2-attempt2/diag-iter.log`）。迁移 SQL、读取 SQL 和增长上限都不变。

   Amendment 10 中的“`attempts.rowid DESC LIMIT 1`”据此改为“`attempt_bindings.seq DESC LIMIT 1`”（同一创建顺序）。会话命中时的规则不变。
3. 活动窗口（CR-052，256 行）只提供事实，不参与选择当前 Attempt。Amendment 10 对“当前 Attempt 在窗口内没有事实”时各项值的规定不变。

## 迁移与重开安全

- **增量。** 新建一张表、一个索引和四个触发器，不改任何既有表、行或索引。迁移事务内的回填只读 attempts JOIN tasks，按 Attempt 计 O(n)。百万事件 fixture `fx-eaa100d0` 中有 3001 个 Attempt、2101 个 Task，回填不读 events。
- **与 CR-028 §2 的关系。** CR-028 §2 的“迁移事务只建空结构、分批回填”针对的是按事件计的 UI 索引，不适用于本表：这里的行数按 Attempt 计，而且镜像必须在迁移提交时就完整，否则升级后的第一次 getRun 会退回到错误的取法。
- **事务与版本。** 迁移由 `MIGRATIONS` 的运行器在一个 IMMEDIATE 事务里执行；失败时回滚到 user_version 6，库内容不变。
  - 6 → 7 只执行一次。
  - 版本 6 的二进制打开版本 7 的库时，按既有规则拒绝（SchemaTooNew）。
  - 版本 7 的二进制打开版本 2..6 的库时，依次升级。
- **一致性不变式。** 在外键生效的库中（产品连接总是启用外键），任何已提交状态下，`attempt_bindings` 的 (attempt_id, run_id, role, role_epoch) 集合等于 `SELECT a.attempt_id, t.run_id, t.role, a.role_epoch FROM attempts a JOIN tasks t ON t.task_id=a.task_id` 的集合，且 seq 的顺序等于创建顺序。产品不更新 attempts 的 task_id/role_epoch，也不更新 tasks 的 run_id/role；只有测试会这样做，触发器覆盖这些情况。
- **计划比对。** 已登记的读取语句由 CR-044/CR-046 的计划测试逐条比对 `EXPLAIN QUERY PLAN`。新表和新触发器若改变了其中任何一条的计划，这些测试会失败。

## 验证

本节是自测要求，不是验收。结果与日志由 P2 fix 2 的报告给出（`.hoh-dev/self-tests/m4-ctxhist/fix2/`），本 CR 不宣称其已通过。

- DC-CTXUSE Amendment 10 的红测 (a)–(c)：改动前为红，改动后为绿。
- 计划测试：上面那条查询使用 `attempt_bindings_binding`。下列历史从 N 增长到 8N 时，VM 步数不增长（与 `m4t06s3_105`、`m4t06s3_200_the_binding_window_walks_only_its_binding` 同一上限）：
  - 其他角色、其他 Run、更早纪元的 Attempt；
  - 本绑定更早的 Attempt。
- 一致性测试：插入、改 role_epoch、改 task_id、改 tasks.role/run_id、删除 Attempt 之后，镜像都等于上述 JOIN。Attempt 的创建顺序与 seq 顺序一致，VACUUM 之后不变。
- 迁移测试（`persistence/migration/tests.rs`）：
  - 2..6 → 7 升级，含带有 Attempt 的库，回填结果等于 JOIN；
  - 空库、重开；
  - 007 失败时回滚到 6；
  - 版本 6 的运行器拒绝版本 7 的库。
- `bash scripts/check.sh --bundle`（`tools/baseline.py verify`）在 relock 之后通过。

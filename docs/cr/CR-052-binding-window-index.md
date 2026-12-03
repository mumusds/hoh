# CR-052 · 活动窗口按绑定取行：ui_event_index 的绑定索引（迁移 6）

ID：CR-052
状态：APPROVED
批准人：CTO（M4-T06 主会话）依 CR-003 D1 预授权，2026-12-03（M4T06S3-200 处置：窗口按 (run, role, role_epoch) 取行，配含这些列的索引）
日期：2026-12-03
基线：起草于 HOH-BASELINE-1.1 revision 39（`task/M4-T06-s3`，与 `main` 同为 revision 39）。新增受锁文件 `contracts/sql/006_ui_binding_window.sql`，以 `python3 tools/baseline.py relock --cr docs/cr/CR-052-binding-window-index.md --add contracts/sql/006_ui_binding_window.sql` 重锁为 revision 40。不改其他受锁文件。`scripts/product/persistence-whitelist.json` 增加 006 条目（不在锁内）。`tests/check-plan.json` 不改。
关联：REQ-014 / AC-014-04、M4-T06 S3、M4T06S3-105、M4T06S3-200、CR-028 §2、CR-044、CR-046、[ADR-041](../adr/ADR-041.md)。

## 背景

getRun 的 `projection.activity`（AC-014-04）对每个角色绑定读一个有界的事实窗口（`activity_projection.rs` `BINDING_WINDOW`，M4T06S3-105）。fix1 的窗口取“该角色在服务代中 seq ≤ H 的最近 256 条索引行”（索引 `ui4_events_role_seq (generation, role, seq)`），再从中挑出本 Run、本纪元的行。S3 复审第 2 轮的 M4T06S3-200（high）复现了两种错误：

- 同一项目里另一个 Run 的同名角色写出 300 条更新的事实，本 Run 的窗口为 0 行，已经提交的工具结束不参与分类，绑定仍显示 `queued`；
- 本绑定自己的 270 条 message 把结束排队的工具挤出窗口，窗口外的轮次标记仍把状态写回 `queued`。

把 run_id、role_epoch 的过滤移进 LIMIT 可以修正语义，但现有索引都不同时含 run_id、role、role_epoch（`role_epoch` 在每个 (run, role) 内从 1 开始）：按 `ui4_events_role_seq` 走，要越过其他 Run 与更早纪元的同名角色行；按 `ui4_events_run_seq` 走，要越过本 Run 其他角色的行。两者都随历史增长，违反 M4T06S3-105 的裁定（getRun 的读取不随历史增长）与 T10 的百万事件预算。

## 决定

1. 迁移 6，`contracts/sql/006_ui_binding_window.sql`，全文：

   ```sql
   BEGIN;
   CREATE INDEX ui_events_binding_seq ON ui_event_index(generation,run_id,role,role_epoch,seq);
   INSERT INTO schema_migrations VALUES(6,'2026-12-03T00:00:00Z');
   PRAGMA user_version=6;
   COMMIT;
   ```

   列序：前四列是窗口的等值条件，`seq` 是范围与倒序，`EXPLAIN QUERY PLAN` 为 `SEARCH ui_event_index USING COVERING INDEX ui_events_binding_seq (generation=? AND run_id=? AND role=? AND role_epoch=? AND seq<?)`（窗口子查询只取 seq，索引即覆盖）。
2. `BINDING_WINDOW` 在 LIMIT 之内按 generation、run_id、role、role_epoch 与 seq ≤ H 取该绑定最近 256 行，再按主键取事件。
3. 窗口取满 256 行时，它覆盖的是最旧一行之后的历史；seq 早于该行的 Run 级等待标记（`schedule.round` 的 waited、`run.waiting`）不再参与这个绑定的分类。窗口不满时覆盖该绑定的全部历史，标记照常参与。

## 迁移与重开安全

- 纯增量：只新建一个索引，不改任何表、行或已有索引，不改行为。`ui_event_index` 是可重建的派生表，不是权威表；建索引只扫描它，不扫描 events、candidates、evidence、acceptance 等权威表（CR-028 §2）。
- 迁移由 `MIGRATIONS` 的运行器在一个 IMMEDIATE 事务里执行；失败时回滚到 user_version 5，库内容不变。5 → 6 只发生一次，重开时 user_version 已是 6，不再执行。
- 版本 5 的二进制打开版本 6 的库，按既有规则拒绝（SchemaTooNew）；版本 6 的二进制打开版本 2..5 的库，依次升级。
- 新索引随 `ui_event_index` 的写入维护：在线 fanout 与 backfill 写同一张表，索引内容与重建一致。
- 其他已登记语句：凡使用 `ui_event_index` 的已登记读取，CR-044/CR-046 的计划测试逐条比对 `EXPLAIN QUERY PLAN`；新索引若改变其中任何一条的计划，这些测试会失败。

## 验证

自测，不是验收；结果与日志由 M4-T06 S3 fix2 的报告给出（`.hoh-dev/self-tests/m4t06/s3-fix2/`），本 CR 不宣称其通过。

- M4T06S3-200 的两条复现（同一 Run、跨 Run）在改动前为红、改动后为绿：`activity_projection` 的 `m4t06s3_200_*`。
- 窗口的计划使用 `ui_events_binding_seq`；其他 Run 与更早纪元的同名角色行从 N 增长到 8N 时，窗口的 VM 步数不增长（`m4t06s3_200_the_binding_window_walks_only_its_binding`）。
- 迁移测试（`persistence/migration/tests.rs`）覆盖 2..5 → 6 升级、空库、重开与 006 失败回滚。
- `bash scripts/check.sh --bundle`（`tools/baseline.py verify`）在 relock 之后通过。

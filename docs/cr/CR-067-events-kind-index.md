# CR-067 · events 的 kind 前导索引（迁移 8）

ID：CR-067
状态：APPROVED
批准人：CTO（主会话），依 CR-003 D1 预授权，2026-12-17。独立审查两轮（Pi）：第 1 轮 FAIL（CR067-R-100 high，R-101..R-104 medium），全部改入；第 2 轮 PASS，其 low 与建议（CR067-R-201..R-206）由 CTO 改入并逐条核对。审查记录 `reports/reviews/M4-T10-CR067.md`。
日期：2026-12-17
基线：起草于 `main` 1a42e3648 之上的 Slice A 分支（`task/M4-T10-s2cp07a`，HOH-BASELINE-1.1 revision 46，CR-064/CR-066 已合入）。新增受锁文件 `contracts/sql/008_events_kind_index.sql`，执行 `python3 tools/baseline.py relock --cr docs/cr/CR-067-events-kind-index.md --add contracts/sql/008_events_kind_index.sql` 重锁为 revision 47；合入前若 `main` 的锁已变化，在 `main` 之上重做 relock。不改其他受锁文件。`scripts/product/persistence-whitelist.json` 增加 008 条目（不在锁内）。`tests/check-plan.json` 不改。relock 后本文件的 sha256 进入 `contracts/baseline-lock.json`，文本不再修改。
关联：REQ-064 / AC-064-01、AC-064-02；AC-062-05；S2CPROBE-02（S2-C 探针，high）；DC-S2CP07 R1-R8（`.hoh-dev/m4t10/lead-notes.md`）；设计研究 `.hoh-dev/m4t10/s2cp07/study.md`（Pi）；B0 测量 `.hoh-dev/m4t10/s2cp07b-b0/` 与 `.hoh-dev/m4t10/s2cp07b-b0cold/`；独立复核 CR067-R-100..R-111（`.hoh-dev/m4t10/cr067-review-pi-final.txt`，证据 `.hoh-dev/m4t10/cr067-review-pi-evidence/`）；CR-028 §2、§5.1；CR-044；CR-052（仅加索引的迁移先例）；CR-064（迁移与重开安全的写法）。

## 背景

`events` 表只有三个索引：`event_id` 的唯一自动索引、`events_project_seq(project_id, seq)` 和 `events_run_kind(run_id, kind, seq)`。只按 kind 过滤的读取没有可用的索引，只能扫描整张表。S2-C 探针在百万事件的克隆上测到：

- 主机空闲时，每秒约 9.4 次整表扫描（Run 活跃时约一个核心；取消后 0.47 核心）；
- 其中一部分在唯一写者上（每个 runner tick 的就绪步骤、Task CAS）；
- 一次扫描约 98 ms，读 496 MB。

这阻碍 AC-064-02 的空闲预算测量，也让写者停顿。Slice A（无 CR）已把能用现有索引的读取改写：两个 event_id 查找、按 run 的基线读取、Task CAS 去掉重复的 `NOT EXISTS`、按 run 限定的 consult 查找。剩下的读取按 kind 增长，只能靠索引消除：`SpecReviewOpened`、`SpecIdentities`、`SpecAuthors`、`spec_review::due`、`revisions::requested` 等。

ADR-031、ADR-041 与 CR-062 对 events 索引的描述（`events_run_kind`、`events_project_seq`）反映的是迁移 7 及以前（revision ≤ 46）的状态；本 CR 之后 events 多一个索引，以本 CR 为准。

## 决定

1. **新增迁移 8。** 全文如下，形式沿用迁移 6（CR-052）：

   ```sql
   -- Migration 8 (CR-067): the kind-leading index of events (S2CP-07, AC-064-02).
   -- Additive: one index; no table, row or existing index changes. Building it reads events once, here.
   BEGIN;
   CREATE INDEX events_kind_seq ON events(kind,seq);
   INSERT INTO schema_migrations VALUES(8,'2026-12-17T00:00:00Z');
   PRAGMA user_version=8;
   COMMIT;
   ```

   `(kind, seq)` 的理由：每条待服务的语句都对 kind 有等值或 `IN` 条件；seq 放第二列，`ORDER BY seq` 和 `seq > ?` 范围无需排序。seq 是 rowid，每个条目只多存 kind 文本。不用部分索引：语句以参数绑定 kind，QPSG 下规划器无法证明 `kind = ?` 落在列表内。

2. **计划不得退化。** 新索引会改变部分语句的计划。规则如下：
   - 每个 `ReadSql::ALL` 变体、每个已登记的 `AccessPath`，以及 Slice B 新登记的内联语句，计划只能保持或变好。
   - 原来走 `sqlite_autoindex_events_1`、且在新索引下离开它的语句（共两条，见下）钉回该索引，写法统一为 `INDEXED BY sqlite_autoindex_events_1`。缺索引时 prepare 失败（fail-closed），先例是 `query_sql.rs` 的 `TimelineProject`（`INDEXED BY sqlite_autoindex_ui_event_index_1`）。代价是依赖自动索引的名字；这个名字由 `001_initial.sql` 的 `event_id TEXT NOT NULL UNIQUE` 决定，并已写在登记表的 `searches` 行里。一元 `+kind` 的计划相同，但缺索引时不报错，不采用。
   - 钉回的两条语句：
     - `InputAnswer`（CR-044 Q10）：唯一 event_id 查找；不钉时翻成 `events_kind_seq (kind=? AND seq<?)`。
     - `staffing.rs` 的 `turn_recorded`：迁移 7 上是 staffing 系列 stem 的 event_id 范围（`stem/` 到 `stem0`，有界）；不钉时翻成 kind 范围，即项目内全部 `team.binding_blocked` 事件，随项目历史增长。它在写者事务内、每次 staffing 判定 turn 事件时调用。
   - `InputAnswer` 由登记测试、`turn_recorded` 由一条指名的计划测试，各在 QPSG 开、关两种模式下断言。

3. **`SpecAuthors` 的子查询转到新索引。** 它的 `kind IN ('spec.draft_completed','spec.drafting')` 子查询，在有索引时仍走 `events_project_seq (project_id=?)`，即整个项目遍历（B0-1）。做法只有一种：`INDEXED BY events_kind_seq`。迁移 7 上它 prepare 失败（no such index），不会静默退回扫描。曾考虑的“不可走索引的 project 条件”（`+project_id`）在迁移 7 上退回 `SCAN events`，不采用。

   `SpecAuthors` 的 attempts 侧：产品的 SQLite 3.54.1 上为 `SEARCH a USING INDEX attempts_session (session_id>?)`（`MERGE (UNION)`），Python 的 SQLite 3.46.1 上显示为 `SCAN a`。只登记，不在本 CR 处理（S2CP07-B0-2，low）。

4. **热点内联语句只登记转到新索引的。** `SpecReviewDue`（`spec_review.rs` 的 `due`）与可选的 `DraftRevisionInput`（`drafting/revisions.rs`）登记为 `AccessPath`，带 `INDEXED BY events_kind_seq` 和各自的 `searches` 行；没有迁移 8 的库在 prepare 时失败，而不是退回扫描（登记表的既有风格）。`ConsultChild`、`ConsultFinished`（`consult/state.rs` 的 `is_child`、`finished`）在迁移 7、8 都走 `events_run_kind (run_id=? AND kind=?)`，不翻转、不加 `INDEXED BY`（加了会降为 `(kind=?)`）。Task CAS 的 UPDATE（`writer.rs`）不含 events，不登记。

   登记表 `query_sql.rs` 属于 ADR-044 的可信基，它的改动按 docs/19 由两名互补审查者审查。

5. **不做的事。**
   - 不改任何表、行或已有索引。不设置 `temp_store`。
   - 不增加表达式索引 `events_native_session`。只有 Slice B 之后 H4/H6 仍有测量证据时，才另立 CR。
   - 不处理 N18（`runner.rs` `waiting()` 的 supervised 语句）。B0 测得它全是索引查找（见“测量”第 4 条），不另开切片。

## 迁移与重开安全

- **成本有界，已测。** 迁移 8 是第一个在迁移事务里按事件数做工作的迁移：它读 `events` 一次，排序一次，写一个 B-tree。参考 fixture（1,000,027 个事件）上：
  - 热缓存：0.548–0.575 s（B0）；独立复跑 0.44–0.46 s（Pi）。
  - 清空客户机页缓存后：0.633–0.670 s；整条路径 2→8 为 1.635–1.774 s（B0-cold，见“测量”第 1 条）。
  - 规模：建索引是一次排序，O(N log N)。百万事件以内以实测为准，更大的库按 [I] 近似线性估计。
- **事务性。** 与 006、007 相同：迁移运行器在一个 `BEGIN IMMEDIATE` 事务里执行脚本、写 user_version、做 `PRAGMA foreign_key_check`，然后提交。任何失败都 `ROLLBACK` 到 7，库内容不变，`Store` 打开失败。SIGKILL 或断电时 WAL 中未提交的页不生效，库仍为 7；下次打开重跑迁移（约 0.6 s）。没有中间状态，不需要 reconcile 分支。
- **锁。** IMMEDIATE 事务期间迁移是唯一写者。其他连接按 busy_timeout 等待，超时后为 DB_BUSY，与 006、007 相同。迁移在 `Store` 打开、host 就绪之前完成。
- **与 CR-028 §2 的关系。** CR-028 §2 规定迁移事务“只建空结构”，回填由单 writer 分批进行。那条规则针对按事件回填的 UI 索引：回填要逐行解析并写派生表，耗时以分钟计（S2-C 探针的 index_ready 约 66 s），必须可中断、可续。本迁移不写派生行，只建一个索引，百万事件实测不到 1 s，相对首次 ready ≤ 30 s 的预算可以忽略。所以一次性建索引满足 §2 的目的（迁移不拖住首次就绪），不另设分批机制。首次就绪由 S2-C 正式轮次测量。
- **空间。** 建索引需要：
  - 索引本身：参考 fixture 上 +25,382,912 字节，即每百万事件约 25 MB（库从 785,698,816 增至 811,081,728 字节，+3.2%）；
  - WAL 中同等量级的页，提交后由检查点写回；
  - 排序器的临时文件。产品不设 `temp_store`，捆绑的 SQLite 用默认的 `SQLITE_TEMP_STORE`；临时目录依次取 `SQLITE_TMPDIR`、`TMPDIR`、`/var/tmp`、`/usr/tmp`、`/tmp`，最后是进程的工作目录。

  空间不足时 SQLite 返回 SQLITE_FULL，按上面的事务性回滚到 7，`Store` 打开失败，host 不启动（fail-closed）。回滚路径由迁移失败测试覆盖，其中一例专门注入 SQLITE_FULL（见“验证”）。
- **版本。** 版本 7 的二进制打开版本 8 的库时按既有规则拒绝（SchemaTooNew）；版本 8 的二进制打开 2..7 的库时依次升级。

## 测量（B0，仅记录）

来源：fx-184c7b7b 的 `state.db`。

- sha256 `4a82f9d9…`，与其 manifest 一致；
- 以 `mode=ro&immutable=1` 只读打开，用 SQLite backup API 复制，夹具本身未改；
- 内容：user_version 2，1,000,027 个事件（936,103 个 `adapter.item`，共 50 种 kind），100 个 Run，全部 FAILED。

代码取自 Slice A 头的 git archive。工具为 Python sqlite3 3.46.1，在共享负载下运行，结果是上界。产品使用 libsqlite3-sys 0.39.1 捆绑的 SQLite 3.54.1，计划以产品的登记测试为准。证据见 `.hoh-dev/m4t10/s2cp07b-b0/`（`b0.py`、`b0.json`、`b0.log`、`SHA256SUMS`）与 `.hoh-dev/m4t10/s2cp07b-b0cold/`。

独立复核（Pi）在产品的 SQLite 3.54.1 上用 rusqlite 探针重做了全部 321 条语句的 EXPLAIN：翻转的语句集合与 3.46.1 相同，QPSG 开、关没有差别；两个版本的计划文本有 8 处不同（如 `SCAN a` 对 `SEARCH a USING INDEX attempts_session`、3.54.1 多出的 `BLOOM FILTER`），都不改变是否走索引的判断。

1. **迁移成本。** 按产品顺序执行：外键关、`BEGIN IMMEDIATE`、脚本、user_version、`PRAGMA foreign_key_check`、`COMMIT`；连接为 WAL、`synchronous=FULL`。三份新副本的结果：

   | 项目 | 热缓存（秒） | 清空客户机页缓存后（秒） |
   |---|---|---|
   | 迁移 8（建索引约 0.34–0.46 + 外键检查约 0.15） | 0.575 / 0.552 / 0.548 | 0.670 / 0.633 / 0.653 |
   | 整条路径 2→8 | 1.32 / 1.51 / 1.38 | 1.666 / 1.635 / 1.774 |

   清空页缓存的做法：私有副本 fsync 后 `posix_fadvise(DONTNEED)`，用 mincore 读回驻留率为 0.0；不用 sudo，不动其他文件。清空后顺序读整库为 1.8–3.4 GB/s，说明 QEMU 宿主机的缓存仍在起作用，宿主机层面的冷读不受控制。

   [I] 若宿主机缓存也是冷的：按参考盘顺序读 ≥ 50 MB/s 估算，读 785 MB 约 16 s；加上 S2-C 探针的首次 ready 1.31 s（热缓存，`.hoh-dev/m4t10/s2c-probe/backfill-backfill-normal.json`）和迁移约 0.6 s，仍在 30 s 内。S2-C 正式轮次记录页缓存状态；首次 ready 超过 10 s 时升级 CTO。

2. **计划。** 对 hoh-core 中命名 events 的全部 321 条静态 SQL 字面量（24 条无法以 NULL 参数解释）做 EXPLAIN。按 scan_all 的规则，被标记的语句在迁移 7 有 51 条，迁移 8 剩 10 条：
   - 8 条是有界的 rowid 范围、游标或计数，按设计如此；
   - 1 条是测试生产者的 `LIKE`；
   - 1 条是 `SpecAuthors`，见决定第 3 条。

3. **翻转。** 46 条计划有变化，其中 5 条离开了原来使用的索引：

   | 语句 | 变化 | 处理 |
   |---|---|---|
   | `InputAnswer`（CR-044 Q10） | 唯一 event_id 查找 → `events_kind_seq (kind=? AND seq<?)` | 变差，钉回（决定第 2 条） |
   | `staffing.rs` `turn_recorded` | stem 的 event_id 范围 → kind 范围 | 变差（随历史增长），钉回（决定第 2 条） |
   | `wakes.rs`（rowid= 查找） | → 覆盖索引 kind、seq、rowid 查找 | 相当 |
   | `spec.rs`、`spec_sources.rs` | `events_project_seq` → kind | 变好 |

   研究中“[I] 不会翻转”的推断被推翻。

4. **N18。** 全部为 `events_run_kind` 查找。迁移 7、8 下均为 p50 0.16 ms、max 0.65 ms：该夹具的百万事件是 `adapter.item`，没有 WOKEN/OUTPUT。成本受每个已结束 Run 在最后一次 close 之后的 wake/output 条目约束。

5. **代价。** 库体积每百万事件 +25 MB（+3.2%）。每次插入事件多维护一个索引：[I] 未测，S2-C 正式轮次记录 10k 事件批的 ACK 时间，与迁移 7 对比。参考负载上 `adapter.item` 占 94%，但产品不按 kind 读它；被翻转语句用到的 kind 在 fixture 上各自不超过 9003 行（`attempt.moved`），这决定了“按 kind 索引读”在参考负载上的代价。

## 验证

本节是自测要求，不是验收。

- **迁移测试。** 按 `test_064_01_cr052_006_adds_the_binding_index_and_a_failed_006_restores_005` 的形式新增一个测试，断言：
  - 真实迁移恰好增加一个索引，每张表的行保持不变；
  - 迁移失败时恢复到迁移 7（user_version、内容和索引都不变）；
  - 空间不足时同样恢复到迁移 7：以 `PRAGMA max_page_count` 限制库的页数，使 008 的建索引报 SQLITE_FULL。
- **版本钉。** 只改版本字面量，不放宽断言：
  - 最终版本改为 8：`migration/tests.rs` 中 `migrate(..) == 7`、`user_version == 7` 与 `MIGRATIONS.last() == Some(7)` 的 14 处（冻结头上的第 23、58、86、117、227、886、887、1124、1131、1150、1157、1158、1180、1199 行），以及第 67、259、1136 行的 `found: 7` 和第 1154 行的 `len(), 7`；`persistence/tests.rs` 的第 117、154 行和第 160 行（`supported: 7`）；`hoh-app/tests/db_faults.rs` 第 1238 行消息中的 `(7)`。
  - “更新的二进制”替身改为 9：`persistence/tests.rs` 第 156 行（`user_version = 8`）与第 159 行（`found: 8`）、`hoh-app/tests/db_faults.rs` 第 1229 行（`PRAGMA user_version = 8`）与第 1238 行消息中的 `version 8`。不改替身的话，它们在迁移 8 之后不再表示“比当前新”，SchemaTooNew 测试会静默失效。
  - 清单见 `.hoh-dev/m4t10/cr067-review-pi-evidence/version-pins.txt` 与 `.hoh-dev/m4t10/cr067-review2-pi-evidence/version-pins-r2.txt`；实现时以 `grep` 复核整个工作区，不只改这些行。
- **计划守卫扩展到 `ReadSql::ALL`。** 每个变体在 QPSG 开、关下都有命名的计划行：
  - `SpecReviewOpened`、`SpecIdentities`、`SpecAuthors`、`BaselineUnsettled` 断言使用 `events_kind_seq`；
  - `InputAnswer` 等唯一查找断言使用 `sqlite_autoindex_events_1`；
  - 这些断言在迁移 7 上为红；`SpecAuthors` 在迁移 7 上 prepare 失败（no such index）。
- **内联语句。** `turn_recorded` 断言使用 `sqlite_autoindex_events_1`。`SpecReviewDue`（及登记时的 `DraftRevisionInput`）由既有登记守卫覆盖，缺索引时 prepare 失败。`ConsultChild`、`ConsultFinished` 由 `EXPLAIN QUERY PLAN` 测试（与 `s2cp07a_read_plans_search_events_and_never_scan_them` 同一个 `plan()` 助手，QPSG 开、关）在迁移 7、8 都断言 `events_run_kind (run_id=? AND kind=?)`。
- **N 对 16N 的 QueryStats 测试。** 扩展到 `SpecReviewOpened`、`SpecIdentities`、`SpecAuthors`、`spec_review::due`，在迁移 7 上为红。cargo 测试只断言工作量，不断言墙钟时间。
- **复跑钉住 `events_run_kind` 或 `events_project_seq` 的既有测试**，结果不变：`public/tests.rs`、`snapshot/tests.rs`、`context/tests.rs`、`activity_projection/tests.rs`、`query_sql/tests.rs`。
- **变异体。** 以下三个变异各被一条指名测试杀死：
  - 去掉迁移 8 的 `CREATE INDEX`；
  - 去掉 `InputAnswer` 的钉住；
  - 去掉 `turn_recorded` 的钉住。
- **审查。** `query_sql.rs` 的改动按 docs/19 由两名互补审查者审查（ADR-044 可信基）。
- **`python3 tools/baseline.py verify`** 在 relock 之后通过。

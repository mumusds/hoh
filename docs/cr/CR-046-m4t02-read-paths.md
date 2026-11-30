# CR-046 · M4-T02 `getRun.projection.ui` 读取访问路径

ID：CR-046  
状态：APPROVED  
批准人：CTO（主会话）依 CR-003 D1 预授权，2026-11-30，四轮设计审查后批准（见“批准”一节）  
日期：2026-11-30\
绑定基线：
- 主分支起点：起草于 `main` `3fabfeddf9b8002afd6df90884d160537210dd45`；批准时重放到 `main` `e0e4ad5e8eef5d49ede9edfe23c368e630de74f0`（基线 rev 35；`contracts/requirements.json` SHA-256 不变：`edec43ad8fca961ab97f0314b6d47b41182372b226a211931e1f1ba245c843d4`）
- 代码盘点与沙箱实证来源：`task/M4-T02-main` `1fcc1e26dc518ca52ae186026b701439d72ae839`（同 `contracts/requirements.json` SHA-256）

关联：REQ-010 / AC-010-01..04、REQ-064 / AC-064-01、M4-T02（S3/S4/S5/S6）、M4T02S3-101、M4T02S3-103、CR-028 §2/§2.2/C3/C5、CR-044 §3.1/§3.2/§5/§7（CR044-101、CR044-104、CR044-105）、ADR-031 决定 13、ADR-039 决定 8、ADR-041 §26–29。

> **状态声明**：已批准（2026-11-30）。批准提交同时落地 §5.2 的锁定编辑：新增 `contracts/sql/005_ui_projection_read_paths.sql`（§5.3 全文，与 Revision 3 原型逐字节相同）、`scripts/product/persistence-whitelist.json` 的 005 条目、`contracts/openapi.json` 两处 description，并以 `python3 tools/baseline.py relock --cr docs/cr/CR-046-m4t02-read-paths.md --add contracts/sql/005_ui_projection_read_paths.sql` 重锁到 rev 36。产品代码（迁移接线、reducer、reader、客户端渲染）由 M4-T02 在 `task/M4-T02-main` 上按 §7.1 与 §8.2 实施；在那之前 005 只是契约文件（与 CR-028 的 003 先于 M4-T09 接线同理）。

## 批准（2026-11-30）

| 轮次 | 审查者 | 结果 |
|---|---|---|
| round 1（草稿 84763edc） | Claude + Grok | FAIL：CR046-001..013、100..104 |
| round 2（修订 1 56dd52dc） | Claude + Codex | Claude PASS（200 medium）；Codex FAIL（300、301 high）→ DC-CR046a |
| round 3（修订 2 938c622b） | Claude + Pi | Claude PASS（400 medium）；Pi FAIL（500 high）→ DC-CR046b |
| round 4，上限（修订 3） | Pi + agy | Pi PASS（600、601 low）；agy PASS（700 medium、701 low） |

round 4 没有 critical/high，按审查收敛规则通过；medium 由 lead 处置，不再开轮。round 4 处置：

- **CR046-700（medium，测试 oracle）**：CR046-401 的 oracle 例外按代码实际比文字宽（`(None, Some(_)) => !completed && 权威 STALE`），会放过未完成 Run 上带事件的 `candidate.stale{spec_changed}`、漏处理的 `candidate.frozen{superseded:[c1]}`、被篡改的 STALE 候选前沿 accepted_seq。T02 实施时把例外收窄为同时满足：Run 未 COMPLETED；存在 `child_id(c,"accepted")` 事件且其 seq 等于前沿 accepted_seq；存在 `child_id(c,"stale")` 事件且 reason 为 `evidence_unrecoverable`；同 Run 在其后没有新的 `candidate.frozen`。先红后绿：上述三种场景各一个负例，在当前宽例外下必须被 `audit::verify` 放过（红），收窄后拒绝（绿）；正向夹具写入真实的 accepted 与 evidence_unrecoverable 事件。产品 reducer 与事实表不受影响。§3.2、§8.2 第 3 项按此执行。
- **CR046-701（low）**：`rev2_write_delta` 的多重集断言在 T02 中补上 §4.3-C 的四个子分支（当前候选 `candidate.stale`、非当前候选 `evidence.recorded{INVALID}`、无效 `run.baseline_process_ended` 早退、run_id 为 NULL 的 `public.activity` 及其它 kind 的零语句路径）。§8.2 第 2 项。
- **CR046-600（low，文档）**：§7.3 schema-versions 表恢复 Revision 2 的逐行处置（命中行与命中数不变）；§5.2 的 host.rs 行数改正为 26。
- **CR046-601（low）**：冻结检查计划里的 `build`（`scripts/product/build.sh`）与 `recovery`（`scripts/product/recovery.sh`）不在 CI 与 pre-pr 内。round 4 Pi 在原型上运行二者均 exit 0。T02 实施的验证集合在 pre-pr 之外再加这两个脚本（§8.2 第 0 项）；是否把它们并入 pre-pr 另作工具改进，不在本 CR。


## Revision 3（2026-11-30，round-3 设计审查）

本轮执行 lead 的 DC-CR046b 1–5。round 1–3 每轮都发现原型从未对某项既有检查运行过（100 的 access_version 位点、301 的守卫 allow list、500 的 AC-062-05 持久化扫描），所以本轮的验证集合是 CI 的全部，而不是手列的套件。做法：在 `task/M4-T02-main` `1fcc1e26` 上开 scratch worktree（`git worktree add --detach`，复制 `.hoh-dev/env.sh`、`environment.json`、`test-infra.json`），在 scratch 分支 `scratch/cr046-rev3-i8d12s` 上先原样提交 rev2 补丁，再提交 rev3 修改，然后在该 worktree 跑 `bash scripts/dev/pre-pr.sh` 到结束。§6.3 给出每一步的 exit 码与耗时。scratch 分支从未推送，运行后与 worktree、target 一并删除。所有结果为**自测，非验收**；本 CR 仍为 DRAFT，本分支只改此 CR，未改 `contracts/`，未重锁。

pre-pr 之前先在原型上单独跑了一次 `scripts/product/static.sh`，它暴露了一个**手列套件之外的既有检查失败**，不属于任何 round-3 finding：rev2 原型的真实生产者等价测试（`ui/producers.rs`）和 `crates/hoh-app/tests/workspace.rs` 的 baseline 夹具 helper 调用了只在 `debug_assertions` 下存在的 `Store::debug_rebuild_ui_index`，于是 `cargo clippy --workspace --all-targets --release` 编译失败（E0599，`rev3-static-precheck-fail1.log`，STATIC_EXIT 101）。修复：前者与同文件其它重建证明一样加 `#[cfg(debug_assertions)]`；后者的 helper 只循环 `Store::ui_backfill`（夹具 raw 事件使 active 代落后于 `max(seq)`，`ui_backfill` 经生产重建路径换代，两种 profile 都可用）。修复后 static.sh exit 0（`rev3-static-precheck-fix1.log`）。这与 500 同类，正说明 DC-CR046b item 1 的必要。

| Finding | 处置与代码证明 | 正文章节 |
|---|---|---|
| CR046-500（high） | 原型改用标准模块布局：`ui.rs` 写 `#[cfg(test)] mod cr046;`；`ui/cr046.rs` 只含 `#[cfg(test)] mod tests;`，以及把 `snapshot` 交给 `ui/producers.rs` 的再导出；`ui/cr046/tests.rs` 的 `super::` 路径整体上移一级（9 处，含 4 行导入）。`persistence-whitelist.json` 的 005 条目与 005 同批。`persistence_scan.py` 的结果：rev2 布局加上白名单仍 FAIL（1 个命中，kind `path-or-include`，`rev3-red-500-rev2-layout-with-whitelist.log`）；rev3 PASS（`rev3-persistence-scan-layout.log`）；pre-pr 的 static 步骤 exit 0（§6.3）。§7.3 新增 `rg -n '#\[path|include!\(' crates/hoh-core/src/persistence`：rev3 为 0 行（exit 1），rev2 提交为 1 行（`ui.rs:13`）。fixture-placement 清单改为带文件名。 | §5.2、§6.3、§7.1、§7.3 |
| CR046-400（medium） | 新增必需命名测试 `cr046_rev3_unrecoverable_judgment_keeps_winner_and_accepted_seq`。序列：d 在 S 接受并 COMPLETED；e 在 U>S 接受并 COMPLETED；T>U 时 `candidate.stale{cd, evidence_unrecoverable}`。断言：两行事实（字面期望）不变；d 的前沿仍是 `[1,cd,commit,S,ACCEPTED]`；getRun 的 baseline 是 `run:e/candidate:ce/seq:U`；回填代全列相等。在重打 accepted_seq 的变异 `m400-restamp` 下为红（`rev3-A-m400-restamp-cr046.log`：accepted_seq 9≠3，exit 101；同一变异下 hoh-core lib 全套只有这一项失败）。audit oracle 现在把权威 ACCEPTED 候选及其 `child_id(c,"accepted")` 事件 seq 与前沿的 candidate_id、accepted_seq 比较。真实生产者测试在 COMPLETED 之后注入两种损坏：重打 accepted_seq、换成另一候选，oracle 必须拒绝。在 rev2 oracle、去掉 seq 比较、去掉 id 比较三个变异下分别为红（`rev3-A-m400-rev2-oracle.log`、`rev3-A-m400-oracle-no-seq.log`、`rev3-A-m400-oracle-no-id.log`，各 exit 101）。 | §3.2、§6.2、§7.1、§8.2 |
| CR046-401（low） | oracle 不再对所有 Run 比较 ACCEPTED。“前沿 ACCEPTED、权威无 ACCEPTED 候选”只在一种写明的情况下放行：Run 未 COMPLETED，且前沿候选的权威状态为 STALE。这对应 recovery 的 `spec_changed` 在已有判定时无事件地改成 STALE，它只发生在未结束的 Run 上。已 COMPLETED 的 Run 没有例外。`cr046_rev2_audit_refuses_frontier_authority_mismatch` 增加了“该例外必须被接受”的断言，原有两种拒绝仍在；去掉例外的变异 `m401-no-exclusion` 下为红（`rev3-A-m401-no-exclusion.log`，exit 101）。 | §3.2、§6.2、§7.1 |
| CR046-402（low） | §3.4、§5.4 写明回填解析器的上界：被选中的非字符串标量最多 128 字节。更长的 `current`，或 `superseded` 里更长的数字元素，会使回填拒绝该事件（`effective=0`，记诊断，不写事实）；live 会写事实或忽略该元素。生产者写不出这种输入。上界与 CR-044 相同，不改。只改 CR 文本。 | §3.4、§5.4 |
| CR046-403（low，基线已有） | `indexed_through >= H` 没有测试，按处置转入 M4 low 包；本修订不改代码。 | §8.2 |
| CR046-501（low） | §6.1 点名不在写侧计数和 baseline 绕过守卫之内的既有未登记 raw SQL：`inserted`、`insert_live`、`iteration_bounds`、`index_base` 在每条 live 事件上执行的语句，以及 `diagnose` 的语句。清单由 §7.3 的 live-raw-sql 命令生成，共 19 行，其中 10 行属于上述函数。记录 T02 后续项：把它们登记为 StmtId，或把守卫扩到这些生产函数，并改正 “migration 004” 注释。只改 CR 文本。 | §6.1、§7.3、§8.2 |
| CR046-502（low） | `rev2_write_delta` 改为断言每个事件的注册语句完整多重集，即 §4.3-C 加上逐项列出的既有 CR-044 路径（§6.1 表），多一次或多出任何注册语句即红。在 `publish` 多调一次 `ProjectBaselineHeadWinner` 的常数成本变异 `m502-extra-headwinner` 下为红（`rev3-A-m502-extra-headwinner.log`：`ProjectBaselineHeadWinner` 2≠1，exit 101）。多出的是每事件常数次执行，N 与 16N 两端一样多，所以 16N/N 比值阈值本身检不出它（round 3 Pi 的观察）。 | §4.3-C、§6.1、§8.2 |
| CR046-503（question） | lead 接受：rebuilding 时 `task=null` 显示 “task unknown”，这是如实的未知状态；DC item 4 只限 baseline；M4 不渲染 `run_baseline` 与 `last_activity`。不改。 | §8.2 |

pre-pr 的逐步结果见 §6.3。Revision 2 的表格与证据保留为审查历史；它们与本轮正文冲突时以本轮为准。

## Revision 2（2026-11-30，round-2 设计审查）

本轮遵循 lead 的 DC-CR046a 1–8。先把 revision 1 补丁原样应用到 `git archive 1fcc1e26` 的独立副本，完整运行受影响 crate 的现有套件并保留全部失败，再增加红灯与修复。§6 的 revision 2 日志替代下方修订 1 表格的当前实证效力；下方修订 1 表格仅保留审查历史，涉及四字段均为 null、所有故障窗口 ≤600s 和手工 SELECT 写侧测量的旧表述以本轮正文为准。所有测试均为**自测，非验收**，本 CR 仍为 DRAFT。

| Finding | Revision 2 处置与代码证明 | 正文章节 |
|---|---|---|
| CR046-200 | 命名测试 `cr046_rev2_non_current_candidate_events_are_noops`：C1 REJECTED → C2 frozen（空 superseded）/开轮 → C1 recovery stale → C2 accepted/COMPLETED，前沿保持 C2；MA2 删除当前 id 守卫须红，再检查 live/backfill。 | §3.2、§6.2、§8.2 |
| CR046-201 | 修正旧夹具为“有 process 字段但没有启动”。`cr046_rev2_process_end_validation_live_and_backfill` 覆盖非规范 id、跨 Run（另一 Run 有独立未结束进程）、早于启动、缺字段、缺启动；MB1/MB2 分别移除规范 id/同 Run 守卫须红。 | §3.3、§6.2 |
| CR046-202 | REJECTED 前沿停在 VERIFYING 的安全理由包括 join.changed==1；说明 MA3/MD5 被后续覆盖、MA4 元组比较的防御性质，以及 recovery 无事件状态更新不影响 winner 的前提。明确这些差异不是已测试的外部行为。 | §3.2 |
| CR046-203 | `ui/producers.rs` 的真实 Store 冻结→开轮→接受→完成→Recovery INVALID 序列；`ui/audit.rs` 每次提交独立比较各 Run 的候选 ACCEPTED/completed 与权威状态。命名 oracle 破坏测试先红，恢复后 live/backfill 全列比较。 | §6.2、§7.1、§8.2 |
| CR046-204 | 按真实调用列出每事件身份查找与写入次数，日志打印逐事件 StmtId 执行数；整数 0 与浮点 0.0 都映射为 current=1，并用独立常量期望验证。 | §3.4、§4.3-C、§6.1–6.2 |
| CR046-300 | 写侧改为 writer 事务内的真实事件维护路径，统计生产注册 factory 返回语句的执行、VM/fullscan 和初次编译/reprepare；维护模块加入绕过守卫。M9 历史扫描和 M10 每调用清缓存均必须红；不再使用单独拼出的十条 SELECT 作为写侧成本。 | §4.3-C、§6.1、§7.3 |
| CR046-301 | 原样 revision 1 的全套测试保留既有 CR-044 连接调用守卫失败；allow list 精确加入 `super::ui_task::ui_task_in_counted`。版本、header、guard、register、consumer 的命中均由命令生成并逐项处置。 | §6.3、§7.1、§7.3 |
| CR046-302 | 影响清单加入真实客户端 `App::baseline`；TestBackend 两态断言在旧代码上先红，修复后 rebuilding 显示“重建中”、ready 空 commit 显示“无”。 | §3.5、§5.2、§6.2、§7.1 |
| CR046-303 | 有效 store 的可恢复回填窗口与缺失权威 close 的持续未知分开；后者无时间上界。命名测试连续三次回填、检查诊断与 rebuilding；OpenAPI 改后文本同步区分。 | §3.5、§5.2、§5.4、§6.2 |
| CR046-304 | 保留 baseline 必需对象，仅 commit/source 为 JSON null；run_baseline/last_activity/task 自身为 null。序列化断言和 TestBackend 均覆盖，OpenAPI 不改 schema 形状。 | §3.5、§5.2、§6.2 |

## 修订 1（2026-11-29，round-1 设计审查）

Lead 决定（`.hoh-dev/m4t02/cr046-lead-decisions.md`，绑定）：Q1–Q4 均为 Option A。001 与 002 是同一类，不另造“任何更晚的 freeze / 任何 stale 都清除”的规则，候选在 H 的状态由写者的 `candidates::apply_transition` / `CandidateTransition` 推出。003 在 Q4 Option A 上增加三条。005 把失效候选、generation 数量和写侧放进约束性的 N/16N 计划。C5 的阈值不改（backfill ≤600s，host ready ≤30s）；CR-046 先于 C5 进入主线，C5 测量带 005 的候选。

| Finding | 改了什么 | 章节 |
|---|---|---|
| CR046-001 | 前沿行是该 Run **最近一次** `candidate.frozen` 装上的候选。`superseded` 里等于当前 `candidate_id` 的 id 才走 `CandidateTransition::SupersededOrStale`，然后该行被新 id 从 `None` 覆盖为 `Frozen`。不按“同 Run 上任何更晚的 frozen”清掉一个已不在行上的 id。 | §3.2、§5.3 |
| CR046-002 | `candidate.stale` 读 `reason`：`evidence_unrecoverable` → `EvidenceUnrecoverable`（`ACCEPTED` 保持 `ACCEPTED`，`VERIFYING` → `STALE`）；`spec_changed` 及其余原因 → `SupersededOrStale`（`FROZEN`/`VERIFYING`/`ACCEPTED` → `STALE`，并清 `accepted_seq`）。 | §3.2 |
| CR046-003 | Q4 仍是 Option A（不回退扫描）。列出五条会失活 active generation 的路径和窗口（一次全量 backfill，C5 上界 600s）。`index_status=rebuilding` 时 `baseline` / `run_baseline` / `last_activity` / `task` 的 null 是“重建中未知”，不是就绪时的“无”。OpenAPI 只改描述，给出改前与改后原文。删掉“此后所有 v5→v5 重建都不进入 rebuilding”。 | §3.5、§5.2、§5.4 |
| CR046-004 | `UiBaseline.description` 与 `UiProjection.index_status.description` 的改前、改后原文写入 §5.2。不改 type、required、nullable 或其它 schema 关键字。 | §5.2 |
| CR046-005 | 约束性测量从五轴改为七轴：已完成 Run、未完成 Run、基线进程、`current=0` 活动、被失效的候选、generation 数量、以及每事件写侧（`HeadWinner` 与其余维护 SELECT）。N=16，16N=256。 | §6.1、§8.2 |
| CR046-006 | 不再写“与旧循环严格等价”。旧代码把任意 `child_id(process,"ended")` 且 seq≤H 算作已结束；新规则还要求 payload 的 `process`、同一 Run、先启动后结束、启动事件在 seq−1 已有效。只在生产者写不出的序列上不同（结束早于启动、畸形 payload）：旧代码减计数，新规则记 `baseline_process_end_not_effective`，计数不变，不回滚源事件。 | §3.3 |
| CR046-007 | `current` 只按 bool 判定，函数名 `activity_current`，live 与 backfill 共用。`true`→1，`false`→0，缺失、null 和非 bool（含 JSON `0.0`）→1。不声称等价于 SQLite `IS NOT 0`（`0.0` 在 SQLite 中被排除，`serde_json` 里 `0.0 != 0`）。生产者只写 bool。 | §3.4 |
| CR046-008 | `1fcc1e26` 上的名字是 `ui_projection::read_in_tx`、`ui::serving_at`、`ui::status_counted`。`read_in_tx_counted` 只存在于修订 1 原型。调用链：`commands::run_projection`（`commands.rs:1015`）以 `watermark = max_seq` 调用 `read_in_tx`。 | §4.1、D6 |
| CR046-009 | relock 写成 `python3 tools/baseline.py relock --cr docs/cr/CR-046-m4t02-read-paths.md --add contracts/sql/005_ui_projection_read_paths.sql`。`scripts/product/persistence-whitelist.json` 是 AC-062-05 的持久化扫描白名单，不在 `contracts/baseline-lock.json` 里，不称“受锁”。 | §5.2、§8.1 |
| CR046-010 | 每种相关事件的语句预算写在 §4.3-C。上一笔未结束计数复用已登记的 `UiRunBaselineUnsettledAtH`，不新增第 91 条。`candidate_state` 是既有 upsert 的一列，不是新 `StmtId`。 | §4.3 |
| CR046-011 | AC-010-01 里用 SQL 播种的既有 COMPLETED Run 必须同时写入 `candidate.accepted` 与 `run.result{state:"COMPLETED"}` 并重建索引，不能只改 `s3_projection_ui.rs`。凡 `INSERT` 了 `runs.state='COMPLETED'` 的夹具都要带上写者在同一事务提交的 `run.result` 事件。 | §7.1 |
| CR046-012 | `read_in_tx` 要求 `H ==` 该读快照的 watermark，否则 `PersistError::IntegrityViolation("getRun projection.ui requires H equal to the read snapshot watermark")`。生产唯一调用方 `run_projection` 传入的就是 `max_seq`。不改用形状不同的 `RunSpecAtH`。 | §3.5 |
| CR046-013 | 按 CR-042 / R0b 已发表计数估算 002 百万事件回填多写的行，按 kind 列出，并声明 C5 阈值不变。这是估算，不是在 005 上重跑百万库。 | §8.2 |
| CR046-100 | 箱内所有把 `access_version` 跟 4 比较或写成 4 的生产位点改为 5，并列入 §7.1：`ServingGeneration`、`GenerationAdvance`、`LiveGenerationAdvance`、`GenerationReady` 的 SQL 字面量，`GenerationCreate` 写入的版本，`ui::status()` 的 `== 5`，`ui/audit.rs` 两处快照查询。`ui_task/tests.rs` 向非 active 代 `INSERT` 的 `4` 不是比较，CHECK 仍允许 4，保持不动并记为已核对。空库经过 005 后已是 `active=1,index_ready=1,access_version=5`，`status()` 为 5 时首次 backfill 直接返回。 | §4.3、§7.1 |
| CR046-101 | `ui/stream.rs` 的 `selected()` 与 `shape()` 都带上 `outcome`、`process`、`current`；`candidate.stale` 的 `reason` 进入 `selected()`；`candidate.frozen` 的 `superseded` 以 `Shape::IdList` 留在 header（不是 fan-out）。回填 header 因此带上这些字段。每张新表有 live==backfill 等价测试，序列含 `current=false`、INVALID 证据（含 `run_id` NULL）、同 Run 内冻结、每种 stale reason、`baseline_process_ended`。 | §5.4、§6.2 |
| CR046-102 | `evidence.recorded` 在 `classify` 里保持 `deferred_rows == false` → `Publication`。`baseline::screen` 在 classify 成功之后，若 `outcome=="INVALID"` 再追加 `EvidenceInvalid`。两条 Change 都经 `apply_one`。不把 INVALID 放进那个互斥的 classify 臂。`resolve` 缺不可变身份时整组（含 Publication）失败，所以证据行必须先存在。 | §5.4 |
| CR046-103 | 与 010 同一处修正：写侧预算是 Get、HeadWinner、Immutable*，结束事件再加 `SourceEventById`、`EffectiveEventAtH`、`BackfillSourceAt` 和 `UiRunBaselineUnsettledAtH`。都是 O(1) SEARCH。 | §4.3、§5.4 |
| CR046-104 | winner 是否变化比较的元组是 `(run_id, candidate_id, git_commit, accepted_seq)`，不是单独的 `run_id`。Upsert 更新 `candidate_id`、`git_commit`、`accepted_seq`、`candidate_state`，不更新 `project_id`。事实行缺失与四列全 NULL 都是“没有 winner”；只有从前一个 Some 变成 None 时才插入显式全 NULL 事实。`git_commit` 与 `project_id` 来自 `ImmutableCandidateMeta` / `ImmutableRunProject`，不来自事件 payload，也不来自 `candidates.state` 或 `runs.state`。 | §3.2、§5.4 |

代码证明（修订 1 原型，自测，非验收）在沙箱测试 `cr046_rev1_activity_current_is_bool_only`、`cr046_rev1_empty_store_005_reaches_index_ready`、`cr046_rev1_rebuilding_skips_facts_and_lower_h_errors`、`cr046_rev1_live_equals_backfill_on_the_review_sequences`、`cr046_rev1_seven_axis_n_over_16n`，外加 CR-044 的登记/计划测试 `registered_query_plans_use_declared_identity_and_range_searches` 与完整性测试 `s5_impl5_703`。日志：`.hoh-dev/self-tests/cr046/rev1-proof.log`。补丁：`.hoh-dev/self-tests/cr046/rev1-prototype.patch`。

---

## 1. 背景与测量

M4-T02 Slice 3 独立审查（`s3-review-r1-pi-final.txt`）检出高严重度缺陷 **M4T02S3-101**：`crates/hoh-core/src/persistence/ui_projection.rs` 在组装 `getRun.projection.ui` 时对项目历史执行线性增长的读取，违反 CR-044 确立的有界访问路径不变量（每条读取语句须登记返回/扫描上界，整条读取在历史规模 N→16N 下 SQLite VM steps 增长 ≤1.5× 且零残余扫描）。此外审查同时提出 **M4T02S3-103**（关于 `UiLastPublicActivityAtH` 的 `current` 过滤语义与残余扫描）。

开发者在 `task/M4-T02-main`（`1fcc1e26`）上的首次复现（`/home/ai/dev/hoh/.hoh-dev/m4t02/s3-fix1-developer-final.txt`；原日志 `/home/ai/dev/hoh-wt/m4t02-main/.hoh-dev/self-tests/m4t02/s3fix1-101-red.log`，不是本轮运行）仅在“COMPLETED Run 数量增长”单轴上已测得 `getRun.projection.ui` 内部查询从 N=16 的 777 VM steps 增长至 16N=256 的 10,617 VM steps（**13.66×**），遂按 CR-044 止损规则停下并升级为本 CR。

改造前的五轴是在 `task/M4-T02-main` HEAD（`1fcc1e26`）的沙箱副本上，对当时的无界读取（`read_in_tx`，不是后来原型里的 `read_in_tx_counted`）做的 N=16 对 16N=256 复测（日志：`.hoh-dev/self-tests/cr046/before-measure.log`；热执行，`compiled_statements=0`）：

| 测试轴（`task/M4-T02-main` `1fcc1e26` 现状） | N=16 warm VM steps（语句数） | 16N=256 warm VM steps（语句数） | 16N / N VM 比 | 16N / N 语句比 | 增长根因 |
|---|---:|---:|---:|---:|---|
| `completed_runs`（项目有 N 个 COMPLETED Run，各含 1 个 ACCEPTED 候选） | 1,034（35） | 10,874（275） | **10.52×** | **7.86×** | `UiCompletedRuns` 无 `LIMIT` 返回全部 COMPLETED Run，并在 Rust 循环中 N+1 调用 `UiRunAcceptedCandidate` |
| `non_completed_runs`（1 个基线 COMPLETED Run 后追加 N 个未完成/FAILED/CANCELLED Run 的 ACCEPTED 候选） | 378（19） | 378（19） | 1.00× | 1.00× | 现状按 `runs.state='COMPLETED'` 过滤，未触碰未完成 Run（但作为反向对照组，暴露了仅建候选索引方案会在本轴退化为 13.17×） |
| `baseline_processes`（当前 Run 有 N 对已结束的 `run.baseline_process` / `run.baseline_process_ended`） | 678（34） | 5,478（274） | **8.08×** | **8.06×** | `UiBaselineProcessesAtH` 无 `LIMIT`，返回全部启动事件并在 Rust 循环中 N+1 调用 `UiEventPayloadAtH` 检查结束事件 |
| `stale_public_activity`（1 条 `current=true` 之后追加 N 条 `current=false` 的 `public.activity`） | 474（19） | 1,914（19） | **4.04×** | 1.00× | `UiLastPublicActivityAtH` 使用 `events_run_kind` 后在表行上逐条执行残余过滤 `json_extract(payload_json, '$.current') IS NOT 0` |
| `combined_all`（上述四轴同时 N 增长，另加 4N 条 `adapter.item` 填充事件） | 1,430（50） | 17,510（530） | **12.24×** | **10.60×** | 三个无界读取叠加；语句数本身膨胀 10.60× |

此外，现状的 `UiCompletedRuns` + `UiRunAcceptedCandidate` 除 O(N) 外还存在**两处语义缺陷**：
1. `UiCompletedRuns` 直接读取可变表 `runs.state = 'COMPLETED'`，而非水印 `H` 时刻是否已提交 `run.result{state:"COMPLETED"}`；
2. `UiRunAcceptedCandidate` 直接读取可变表 `candidates.state = 'ACCEPTED'`，而非水印 `H` 时刻候选是否仍处于 `ACCEPTED`（未在 `H` 之前被后续 `candidate.frozen` / `candidate.stale` / `evidence.recorded{outcome:"INVALID"}` 撤回）。这违反 CR-028 §2 C3 与 CR-044 §3.1 的“单一水印 H、不借用后来可变状态”规则。

---

## 2. 决定

遵循 CR-044 历次审查沉淀的规则（先盘点全部语句、先以代码实证再落稿、不改既有 001–004、只加可删除重建的 generation-scoped 结构、迁移事务只建空结构），本 CR 决定如下：

- **D1（最小可重建 Schema 迁移 `005`）**：在 `contracts/sql/005_ui_projection_read_paths.sql` 中，将 `ui_index_generations.access_version` 范围扩展至 `(3,4,5)`（重建小元表 `ui_index_generations`），并新增 **4 张可删除、可按源事件单遍重建的 generation-scoped 派生表**及 1 个工作排序局部索引：
  1. `ui_project_baseline_runs`（writer/backfill 工作前沿，含局部排序索引 `ui_project_baseline_rank`；读路由**永不读取**）；
  2. `ui_project_baseline_facts`（按 `(generation, project_id, seq)` 记录项目基线变更点历史事实，含显式全 `NULL` 撤销行）；
  3. `ui_run_baseline_process_facts`（按 `(generation, run_id, seq)` 记录 Run 在该事件后未结束的 `run.baseline_process` 计数）；
  4. `ui_run_last_activity_facts`（按 `(generation, run_id, current, seq)` 记录每条 `public.activity` / `public.usage` 及其 `current ∈ {0,1}` 分区）。
- **D2（退役 4 条无界读取，登记 3 条 O(1) 读取 + 9 条 O(1) 维护语句）**：从 `query_sql::REGISTER` 退役 `UiCompletedRuns`、`UiRunAcceptedCandidate`、`UiBaselineProcessesAtH`、`UiLastPublicActivityAtH`；新增 3 条受守卫读取语句 `UiProjectBaselineAtH`、`UiRunBaselineUnsettledAtH`、`UiRunLastActivityAtH`（均为单次主键/覆盖索引 `ORDER BY seq DESC LIMIT 1`），以及 9 条 reducer 维护语句（`ImmutableCandidateMeta`、`ImmutableEvidenceCandidate`、`ImmutableRunProject`、`ProjectBaselineRunGet`、`ProjectBaselineRunUpsert`、`ProjectBaselineHeadWinner`、`ProjectBaselineFactInsert`、`RunBaselineProcessFactInsert`、`RunLastActivityFactInsert`）。同时在 `BackfillSourceNext`/`BackfillSourceAt` 增加返回 `event_id` 列（无 payload 抽取），供 `run.baseline_process_ended` 校验规范事件 ID。登记表总数为 **90 条**（82 − 4 退役 + 3 条读取 + 9 条维护；远低于 128 条连接缓存上限）。`candidate_state` 是 `ProjectBaselineRunUpsert` 的一列，不是第 91 条语句。
- **D3（项目 baseline 严格按水印 H 从事件与不可变身份还原）**：每个 Run 在一代里只有一行前沿，装的是最近一次 `candidate.frozen` 的候选。该行的 `candidate_state` 由写者的 `candidates::apply_transition`（`CandidateTransition`）从事件推出，不读 `runs.state` 或 `candidates.state`。身份只取不可变列：`ImmutableCandidateMeta`（`candidates.run_id`、`candidates.git_commit` 与所属 `runs.project_id`）、`ImmutableEvidenceCandidate`、`ImmutableRunProject`。跨 COMPLETED Run 的 winner 是 `completed=1 AND accepted_seq IS NOT NULL` 上 `accepted_seq DESC, run_id ASC` 的第一行（ADR-031 决定 13）。winner 变化比较元组 `(run_id, candidate_id, git_commit, accepted_seq)`；从 Some 变成 None 时写入四列全 NULL 的事实行。驱动事件还包含 `verification.round_opened`（否则 `Accepted` 在 `FROZEN` 上是空操作）。状态表见 §3.2。
- **D4（基线进程计数不设静态 `LIMIT`）**：因 Pause/Restart 可在同一 Run 的 `baseline/commands` 之前多次重跑基线测试并产生任意多非幂等 nonce 进程，不在已退役的 `UiBaselineProcessesAtH` 上加截断 `LIMIT`。reducer 对有效 `run.baseline_process` 做 +1，对通过 `child_id(process,"ended")`、同 Run、先启动后结束且启动事件在 seq−1 已有效这四项校验的结束事件做 −1。校验失败记 `baseline_process_end_not_effective`，计数不变。这与旧循环在生产者写不出的序列上有意不同（§3.3）。读取仍是一次 `DESC LIMIT 1`。
- **D5（`last_activity` 消除残余 JSON 过滤并保留 `current ∈ {0,1}` 扩展能力）**：`ui_run_last_activity_facts` 将 `current ∈ {0,1}` 放入复合主键前缀 `(generation, run_id, current, seq)`，`UiRunLastActivityAtH` 按 `current = 1 AND seq <= H ORDER BY seq DESC LIMIT 1` 零残余过滤一次同时覆盖 `public.activity` 与 `public.usage`（读取语句由 2 次降为 1 次）。同时入库 `current = 0` 使后续任务（如 T06）如需查非 current 活动也无需再改 schema。
- **D6（与 CR044-104 对齐的 `rebuilding` 行为）**：`1fcc1e26` 的入口是 `ui_projection::read_in_tx`；修订 1 原型把它委托给 `read_in_tx_counted`，并用 `ui::status_counted` 判断是否有覆盖 `H` 的 active/ready v5 代（`index_ready` 还要求 `indexed_through >= H`）。没有可服务代时 `getRun` 保持 HTTP 200，保留 `spec`、`input_states`、`team_revision`，`index_status={state:"rebuilding",generation:null,indexed_through:null}`，并且 **不再查询** 四张事实表，也不调用 `ui_task`。此时 `baseline={commit:null,source:null}`、`run_baseline=null`、`last_activity=null`、`task=null` 的含义是“重建中未知”，不是就绪索引上的“无”。失活路径和窗口见 §5.4；显式 `debug_rebuild` 的 v5→v5 会保留健康前代直到原子切换，但另外四条运行期路径仍会进入 rebuilding。
- **D7（确认 M4-T02 S4–S6 不新增持久化 SQL）**：经核对 `ADR-041` 与 `inventory-2026-11-27.md`，M4-T02 S4–S6 仅消费已有 API（`getRun`、CR-044 分页端点、`/v1/events`、`/v1/artifacts/{id}` 及既有 M2/M3 `/v1/runs/{id}/tasks`、`/v1/runs/{id}/issues`），无需新增数据库读路径。

---

## 3. 语义界定

本节逐项援引已锁定规格文本，明确 4 项读取语义。Q1–Q4 已由 lead 关闭（§9），正文按 Option A 书写。

### 3.1 项目 baseline：H 时刻 COMPLETED，而非“此刻 runs.state”

- **依据**：
  - `docs/cr/CR-028-m4-detailed-spec.md:104`：“顶部 baseline 沿 ADR-031，取项目 COMPLETED Run 中最近 ACCEPTED 候选的 commit，没有则显示‘无’；M3 的 run.baseline 独立放 run_baseline 详情，不能替换顶部含义。**值来自同一 H**。”
  - `contracts/openapi.json:1386`（`UiBaseline.description`）：“ADR-031 project baseline: latest ACCEPTED candidate from a COMPLETED project Run, otherwise null. Never replaced by the current Run discovery baseline.”
  - `docs/adr/ADR-031.md:282`（决定 13）：“**项目的 baseline = 处于 COMPLETED 的 Run 中最近被接受的那个候选的 git 提交**——在项目的 COMPLETED Run 的 ACCEPTED 候选里取 `candidate.accepted` 事件（join.rs:371-377）seq 最大的一个，它的 `candidates.git_commit`……只认 COMPLETED 的 Run：未结束的 Run 的已接受候选还不是‘旧 baseline’。”
  - `docs/cr/CR-044-m4-query-access-paths.md:35,53`：所有读模型对任意水印 `H` 必须从不可变事实重建历史状态，删除 `H == current_max` 或直接读可变当前行的捷径。
- **生产者闭包核实**：
  - `RunState::Completed` 在全库中只经 `decide.rs` 状态迁移写入，且 `writer::commit`（`writer.rs:1636`）必在**同一提交事务**内追加 `run.result{state:"COMPLETED"}`。
  - 因此在任意水印 `H` 下，Run `R` 是否已 `COMPLETED` 等价于是否存在 `seq <= H` 的有效事件 `run.result{state:"COMPLETED"}`（`COMPLETED` 是终态，不可逆转）。
- **语义裁定**（Q1 已按 Option A 关闭）：项目 baseline 按事件驱动，仅在 `seq <= H` 的 `run.result{state:"COMPLETED"}` 把 `R` 的前沿标成 `completed=1`；不在读路径查询可变列 `runs.state`。较早的 `H` 看不到尚未到达的完成事件。

### 3.2 “最近 `candidate.accepted`”的跨 Run 排序与候选失效/撤回

- **依据**：
  - `docs/adr/ADR-031.md:282`：“在项目的 COMPLETED Run 的 ACCEPTED 候选里取 `candidate.accepted` 事件（join.rs:371-377）seq 最大的一个，它的 `candidates.git_commit`。”
- **生产者闭包核实**：
  1. `candidate.accepted` 仅在 `join.rs:377,387` 写入，payload 必含 `candidate_id`。
  2. 同一 Run 在任意时刻至多有 **1 个** `ACCEPTED` 候选：`candidates::freeze_in`（`candidates.rs:212-214,239`）在冻结新候选的同一事务内把该 Run 此前全部 `CURRENT`（含 `FROZEN|VERIFYING|ACCEPTED`）候选置 `STALE` 并追加 `candidate.frozen`。
  3. 候选还可能由 `recovery.rs:124` 的 `candidate.stale{candidate_id}` 置 `STALE`，或由 `evidence.rs:270` 的 `evidence.recorded{outcome:"INVALID", evidence_id}` 触发 `CandidateTransition::InvalidEvidence`（即使 Run 已 `COMPLETED`，`evidence.rs` 仍可通过 `Intent::Record` 以 `events.run_id = NULL` 补记历史证据）。
- **语义裁定**（Q1、Q2 已按 Option A 关闭）：
  - Run 在 H 算 COMPLETED，只认 `seq <= H` 的 `run.result{state:"COMPLETED"}`。`RunCompleted` 把前沿 `completed` 置 1，不改 `candidate_state`。没有 `accepted_seq` 的行不是 winner。
  - 跨 COMPLETED Run 的排序键是 **`accepted_seq DESC, run_id ASC`**。winner 只取 `completed=1 AND candidate_state=ACCEPTED`（因而 `accepted_seq` 非 NULL）。比较的是整元组 `(run_id, candidate_id, git_commit, accepted_seq)`。`git_commit` 来自 `ImmutableCandidateMeta`，`project_id` 来自 `ImmutableRunProject`。
  - 状态函数是 `candidates::apply_transition`。前沿只保留该 Run 最近一次 `candidate.frozen` 的候选：其它 id 上的事件是空操作，不把已经盖掉的 id 救回来。`candidate.frozen` 先对 `superseded` 中等于当前 `candidate_id` 的每一项施加 `SupersededOrStale`，再把新 id 当作从 `None` 出发的 `Frozen` 写上该行。映射：`candidate.frozen` → 新 id 的 `Frozen` 加上上述 superseded；`verification.round_opened` → `RoundOpened`；`candidate.accepted` → `Accepted`；`candidate.stale` 的 `reason=="evidence_unrecoverable"` → `EvidenceUnrecoverable`，其它 reason（含 `spec_changed`）→ `SupersededOrStale`；`evidence.recorded{outcome:"INVALID"}` 经 `ImmutableEvidenceCandidate` 找到候选后 → `InvalidEvidence`（`events.run_id` 是否为 NULL 不影响，身份来自证据行）。`Rejected` 不单列 Change：前沿可能保留 `VERIFYING`，但不是 winner；安全性依赖 `join.rs` 仅在写者状态迁移 `changed==1` 时才写 `candidate.accepted`，REJECTED 不会再产生接受事件。
  - `apply_transition` 在这条前沿上的结果：

    | 当前行 | 事件 | 下一状态 | 是不是 winner |
    |---|---|---|---|
    | 无行 / 全空 | `Frozen` | `FROZEN`，`accepted_seq` 空 | 否 |
    | `FROZEN` | `RoundOpened` | `VERIFYING` | 否 |
    | `VERIFYING` | `Accepted` | `ACCEPTED`，`accepted_seq`=该事件 seq | 仅当该 Run 已 `completed=1` |
    | `FROZEN` | `Accepted` | 保持 `FROZEN` | 否 |
    | `ACCEPTED` | `SupersededOrStale`（`spec_changed`，或 id 出现在后来的 `frozen.superseded`） | `STALE`，`accepted_seq` 清空 | 否 |
    | `ACCEPTED` | `EvidenceUnrecoverable` | 保持 `ACCEPTED`，`accepted_seq` 不变（不按判定事件重打；`cr046_rev3_unrecoverable_judgment_keeps_winner_and_accepted_seq`） | 保持 |
    | `VERIFYING` | `EvidenceUnrecoverable` | `STALE` | 否 |
    | `FROZEN`/`VERIFYING`/`ACCEPTED`/`STALE` | `InvalidEvidence` | `INVALID`，`accepted_seq` 清空 | 否 |
    | 任意 | `run.result` COMPLETED | `candidate_state` 不变，`completed=1` | 仅当状态已是 `ACCEPTED` |

  - 同 Run 内先接受 C1、再冻结 C2 且 `superseded=[C1]`、再对 C2 开轮、再 `run.result` COMPLETED：C1 先变 `STALE`，行被 C2 覆盖为 `FROZEN` 再 `VERIFYING`，从未 `ACCEPTED`，该 Run 不提供 baseline。`evidence_unrecoverable` 打在已 COMPLETED 的 ACCEPTED C1 上时 C1 仍是 winner。`spec_changed` 把它打成 `STALE` 并清空 `accepted_seq`。
  - 发布：每个相关事件之后用 `ProjectBaselineHeadWinner` 与 `UiProjectBaselineAtH`（seq−1；缺行或任一列为 NULL 都是 None）比较元组。不同才 `ProjectBaselineFactInsert`。两边都是 None 时不插入。第二次相同的 `run.result` COMPLETED 不插入。只有从前一个 Some 变成 None 时才写显式全 NULL 事实。source 字符串仍是 `run:{run_id}/candidate:{candidate_id}/seq:{accepted_seq}`。

**防御性与不可观察的差异（CR046-202）**：`CandidateFrozen` 对旧前沿施加的 `superseded` 迁移随后被新候选整行覆盖；删掉该步骤（MA3）或丢掉 header 的 `superseded`（MD5）不改变当前可观察结果，不能算已被行为测试检出。完整 winner 元组比较是防御性要求：单个生产事件不能把同一 Run 从 ACCEPTED(c1) 直接变成 ACCEPTED(c2)，因此 MA4（只比 run_id）也不是本测试可检出的差异。保留这些实现要求及白名单检查，但不虚报 mutation kill。写者另有 `recovery.rs` 的 `spec_changed` 在已有判定时改 STALE 而不发事件；它只作用于未结束 Run，完成门禁要求唯一在用候选，完成前的新冻结会覆盖前沿，所以不影响已完成 Run 的 winner。逐提交审计（`ui/audit.rs`）逐 Run 比较 completed；权威 ACCEPTED 候选存在时，前沿必须是同一候选、ACCEPTED，且 accepted_seq 等于该候选 `child_id(c,"accepted")` 事件的 seq（CR046-400）。前沿 ACCEPTED 而权威没有 ACCEPTED 候选时拒绝，只有一个写明的例外（CR046-401）：Run 未 COMPLETED 且前沿候选的权威状态为 STALE，即上面那条 recovery 无事件改 STALE 的路径；已 COMPLETED 的 Run 没有例外。审计不声称整个候选状态机逐状态相等（其它非 ACCEPTED 状态折叠在一起）。

### 3.3 `run_baseline` 的未结束进程判定（`UiBaselineProcessesAtH` 无上界）

- **依据**：
  - `docs/adr/ADR-039.md:63`（决定 8 / M3N-102）：“`baseline_complete` 不再把‘没有 `run.baseline_tests`’当作完整：Run 有尚无结束记录的 `run.baseline_process` 时为 false；有 `run.baseline_tests` 时按其中各命令（`incomplete`、`timed_out`）判定……没有该事件时，若基线测试问题已提出（`question.asked`）或已答复 `run`，为 false……只有从未提问（没有检测到测试命令）的 Run 保持原样（true）。”
- **生产者闭包核实**：
  - `baseline::commands` 单轮返回至多 4 条命令，但 `host/discovery.rs:125-140` 与 `baseline.rs:316` 在 Run 暂停并重启后、尚未写出 `baseline/commands` 之前，会以新的 nonce 重新启动基线测试并写入新的 `run.baseline_process` 事件；因而单 Run 内 `run.baseline_process` 数量**理论上无静态常数上界**。
  - 结束事件由 `baseline.rs:362-388` 写入，固定使用规范事件 ID `event_id = child_id(process_id, "ended")`（受 `events.event_id UNIQUE` 约束，每个进程至多结束一次），payload 含 `"process": process_id`。
- **语义裁定**：不可对已退役的 `UiBaselineProcessesAtH` 加静态 `LIMIT`。改由 reducer 在 `ui_run_baseline_process_facts` 维护 `unsettled_count`。有效 `run.baseline_process`（`EffectiveEventAtH` 意义上的有效启动）时 `unsettled_count = prev + 1`，`prev` 来自已登记的 `UiRunBaselineUnsettledAtH`（seq−1，缺行当作 0）。结束事件只有在下面四项都成立时才减 1：`event_id == child_id(process, "ended")`（`process` 来自 payload，经 `BackfillSourceAt` 取出本事件的 `event_id`）、`SourceEventById(process)` 是同一 Run 的 `run.baseline_process`、`start_seq < seq`、`EffectiveEventAtH(g, process, "run.baseline_process", seq-1)` 存在且 `prev >= 1`。否则记诊断 `baseline_process_end_not_effective`，计数不变，**不回滚**源事件（CR044-105）。读取时 `any_unsettled = (unsettled_count > 0)`，恒为 O(1)。
  - 这与 `1fcc1e26` 的旧循环**不是严格等价**。旧代码（`ui_projection.rs` 里按 `child_id(process,"ended")` 且 seq≤H 即算结束）在“结束早于启动”或 payload 没有 `process` 时仍把进程算作已结束。新规则在这些生产者写不出的序列上不减计数，并记诊断。这个差异是有意的，正常对由 `cr046_rev1_live_equals_backfill_on_the_review_sequences` 覆盖；其中无效结束实际带有 `process:"missing-process"`，缺的是启动事件，不能写成缺少 process 字段。修订 2 的 `cr046_rev2_process_end_validation_live_and_backfill` 分别覆盖缺字段、结束早于启动、非规范 event_id、以及另一个 Run 也有未结束进程时的跨 Run 结束。重建第二代会再记一条诊断（诊断 `event_id` 含 generation），比较的是事实表，不是重建期间写进前代的诊断事件。
  - 其余 3 次 `UiEventPayloadAtH`（`child_id(run,"baseline")`、`child_id(run,"baseline/commands")`、`child_id(run,"baseline_tests/question")`）均为唯一 `event_id` 主键点查，每次 `getRun` 最多执行 3 次（常数），保持不变。

### 3.4 `last_activity` 的 `current` 过滤与项目级补记事件（M4T02S3-103）

- **依据**：
  - `contracts/openapi.json:1488`（`UiProjection.last_activity`）：“Explicit committed public activity/usage with role/epoch/attempt/session and observed time. Alive alone means activity unknown; model summary is labelled analysis.”
  - `crates/hoh-core/src/persistence/public.rs:39-48`：写入 `public.activity` / `public.usage` 时根据“绑定 role_epoch 一致且 Attempt 仍为 `RUNNING`”设置 `payload.current: bool`；同时 `public.rs:307` 采用 `Intent::Record`，故 Run 停止后的迟到帧可能以 `events.run_id = NULL` 写入项目级事件。
  - `crates/hoh-core/src/persistence/ui_projection.rs:280-296` 与 `crates/hoh-app/tests/ui_queries/s3_projection_ui.rs`：现状要求 `events.run_id = ?1` 且 `json_extract(payload_json, '$.current') IS NOT 0`（即 `current` 为 `true` 或缺失/非 `false`/非 `0` 时纳入；`current == false` 或 `current == 0` 时排除）。
- **语义裁定**（Q3 已按 Option A 关闭；M4T02S3-103 仍是留给 T06 确认含义的 low）：
  - 只索引 `events.run_id IS NOT NULL` 的 `public.activity` 与 `public.usage`。`run_id` 为 NULL 的迟到帧跳过，不记诊断。
  - `current` 由 live 与 backfill 共用的 `activity_current` 决定，只认 bool：`true`→1，`false`→0；缺失、null 以及任何非 bool（含 JSON 整数 `0` 和浮点 `0.0`）→1。这**不是** SQLite `json_extract(...) IS NOT 0`：SQLite 会排除整数 `0` 和浮点 `0.0`。生产者（`public.rs`）只写 bool。两种数字都 →1，由 `cr046_rev1_activity_current_is_bool_only` 及 live/backfill 持久化测试固定。
  - `current=0` 的行照样入库（Q3-A），读取不返回它们。`UiRunLastActivityAtH` 是一条语句：`current=1 AND seq<=H ORDER BY seq DESC LIMIT 1`，再按事件主键取出 payload。它替换原先按两种 kind 各扫一次的循环。
  - **回填解析器的标量长度上界（CR046-402）**：上面的“live 与 backfill 共用”只在回填解析器的长度上界之内成立。`ui/stream.rs` 的流式解析器对被选中的非字符串标量（JSON 数字及 `true`/`false`/`null` 字面量）最多保留 **128 字节**；更长时回填以 `selected event scalar is not a supported integer/string/bool` 拒绝整个事件：`ui_event_index` 行记 `effective=0` 并记诊断，不写四张新表的事实（`ui/backfill.rs` 的 fixed 阶段）。live 读的是完整 JSON：超长数字的 `current` 由 `activity_current` 记为 1 并写一行事实，于是 live 与回填分叉。`candidate.frozen` 的 `superseded` 里超过该长度的数字元素也一样：live 只取字符串元素、忽略它，回填拒绝整个事件。生产者写不出这两种输入：`public.rs` 只写 bool 的 `current`，`superseded` 由 `candidates::freeze_in` 写字符串 id。这个上界与 CR-044 对被选中标量的上界是同一个，本 CR 不改它，也不让 live 按同一上界拒绝；将来若有生产者会写这种数字，须另立 CR。

### 3.5 `UiRunSpec` 与 `rebuilding` 状态说明

- **`UiRunSpec`（`runs JOIN specs`）**：它读的是可变列 `runs.spec_id`，只在 H 等于同一读事务的 watermark 时成立。`read_in_tx` 的生产调用方只有 `commands::run_projection`，传入的 watermark 就是 `max_seq`。修订 1 在读路径上断言二者相等，否则 `PersistError::IntegrityViolation("getRun projection.ui requires H equal to the read snapshot watermark")`。查询仍走 `runs` 主键 + `specs` 主键。不在本 CR 改用形状不同的 `RunSpecAtH`。
- **`rebuilding` 期间的 `getRun.projection.ui`**（Q4 已按 Option A 关闭，并加上 CR046-003 的三条）：无可服务的 v5 代时 `getRun` 保持 HTTP 200，零次回溯扫描，也不读事实表。`spec`、`input_states`、`team_revision` 保留。`index_status` 为 `{state:"rebuilding",generation:null,indexed_through:null}`。`baseline` 对象保留，只有其 `commit`、`source` 为 null；`run_baseline`、`last_activity`、`task` 三个字段自身为 null。客户端顶部 baseline 显示“重建中”，不得显示成就绪时的“无”。就绪且索引里确实没有基线时，`baseline.commit/source=null` 才显示“无”。OpenAPI 原文见 §5.2。哪些路径会进入这个窗口、窗口最长多久，见 §5.4。

---

## 4. 完整语句盘点与登记表

### 4.1 现状全量盘点（`task/M4-T02-main` `1fcc1e26`）

#### A. `getRun` `projection.ui` 路径传递可达的全部 `StmtId`（共 **13 条**；**4 条随历史增长**，9 条有界）

调用链（`1fcc1e26` 上的真实名字）：`commands::run_projection`（`commands.rs:1015`，`watermark = max_seq`）→ `ui_projection::read_in_tx` → `ui::serving_at`（内部用 `status_counted`）+ `ui_task::ui_task_in`。修订 1 原型把读路径改成 `read_in_tx_counted`，并用 `status_counted` 做 serving 判断；`ui_task_in_counted` 在原型里是 `pub(super)`。下面行号是 `1fcc1e26` 的盘点，不是原型行号。

| # | 位置 | `StmtId` | 身份键 | 使用索引 | 触碰行数 / 步数上界 | 是否随历史增长 | CR-046 处置 |
|---:|---|---|---|---|---|---|---|
| 1 | `ui_projection.rs:139` | `UiRunSpec` | `run_id`, `spec_id` | `sqlite_autoindex_runs_1`, `sqlite_autoindex_specs_1` | ≤1 行（2 次 PK 查找） | 否（O(1)） | 保留 |
| 2 | `ui_projection.rs:155` | `UiCompletedRuns` | `project_id`, `state='COMPLETED'` | `runs_project_state` | 项目全部 COMPLETED Run（**无 LIMIT**） | **是（O(N_completed)）** | **退役**，由 `UiProjectBaselineAtH` 替代 |
| 3 | `ui_projection.rs:169` | `UiRunAcceptedCandidate` | `run_id`, `kind='candidate.accepted'`, `seq<=H`, `c.state='ACCEPTED'` | `events_run_kind`, `sqlite_autoindex_candidates_1` | 每次调用扫该 Run 候选直到 `c.state='ACCEPTED'`，且外层循环 **N+1 调用** | **是（O(N_completed) + 残余 `c.state` 过滤）** | **退役**，由 `UiProjectBaselineAtH` 替代 |
| 4 | `ui_projection.rs:202,223,243,262` | `UiEventPayloadAtH` | `event_id`, `seq<=H` | `sqlite_autoindex_events_1` | 单次 ≤1 行；但 `:243` 在 `UiBaselineProcessesAtH` 循环中被 **N+1 调用** | 自身 O(1)；因 #5 导致总调用 **O(N_proc)** | 保留（移除 `:243` 循环后固定 ≤3 次/请求） |
| 5 | `ui_projection.rs:230` | `UiBaselineProcessesAtH` | `run_id`, `kind='run.baseline_process'`, `seq<=H` | `events_run_kind` | 该 Run 全部基线进程事件（**无 LIMIT**） | **是（O(N_proc)）** | **退役**，由 `UiRunBaselineUnsettledAtH` 替代 |
| 6 | `ui_projection.rs:284` | `UiLastPublicActivityAtH` | `run_id`, `kind`, `seq<=H` + 残余 `json_extract($.current)` | `events_run_kind` | 遍历所有尾部 `current=0` 的 `public.activity`/`public.usage` 行（2 次调用） | **是（O(N_stale_act) 残余过滤）** | **退役**，由 `UiRunLastActivityAtH` 替代 |
| 7 | `serving_at` 内 | `Watermark` | `events.rowid` | `INTEGER PRIMARY KEY` | 1 行（`DESC LIMIT 1`） | 否（O(1)） | 保留 |
| 8 | `status_counted` | `ServingGeneration` | `active=1`（partial unique） | `ui_one_active_generation` | ≤1 行 | 否（O(1)） | 保留（SQL 与 `ui::status()` 的比较都从 4 改为 5） |
| 9 | `ui_task.rs:44` | `TaskWinnerAtH` | `generation`, `run_id`, `seq<=H` | `sqlite_autoindex_ui_run_winner_facts_1` | ≤1 行（`DESC LIMIT 1`） | 否（O(1)） | 保留 |
| 10 | `ui_task.rs:58` | `TaskStateAtH` | `generation`, `task_id`, `seq<=H` | `sqlite_autoindex_ui_task_facts_1` | ≤1 行（`DESC LIMIT 1`） | 否（O(1)） | 保留 |
| 11 | `ui_task.rs:79` | `ImmutableTaskMeta` | `task_id` | `sqlite_autoindex_tasks_1` | ≤1 行 | 否（O(1)） | 保留 |
| 12 | `ui_task.rs:109` | `TaskWorkOf` | `generation`, `task_id`, `kind`, `seq<=H` | `ui_events_task_kind_h` + `events` PK | ≤1 行（`ASC LIMIT 1`） | 否（O(1)） | 保留 |
| 13 | `ui_task.rs:116` | `TaskRework` | `generation`, `task_id`, `kind`, `seq<=H` | `ui_events_task_kind_h` + `events` PK | ≤1 行（`DESC LIMIT 1`） | 否（O(1)） | 保留 |

#### B. `commands::run_projection` 外框与既有 M2/M3 非 `projection.ui` 辅助查询边界

`commands::run_projection`（`commands.rs:1015-1052`）在同一只读事务内构建 `getRun` 响应：
- 事务外框：`BEGIN` / `COMMIT`（无数据访问）、`snapshot_rows`（`runs` PK 点查，`commands.rs:916`）、`max_seq`（`SELECT COALESCE(MAX(seq), 0) FROM events`，`INTEGER PRIMARY KEY` MIN/MAX 寻道；CR-044 Q48 已注记可复用 `Watermark`）。
- 既有 M2/M3 非 `projection.ui` 字段：`team::view`、`snapshot::view_in`、`results::view`、`questions::open`、`degraded_tracking`、内联 `active_roles`、`readiness::*`、`trace::export`、`baseline::regression`。它们均属于 M2/M3 既有非 `projection.ui` 投影，不经过 `ui_projection.rs` 与 `query_sql` 守卫，不在 M4T02S3-101 与本 CR 改动范围内。

### 4.2 M4-T02 S4–S6 规划读取盘点（`ADR-041` / `inventory-2026-11-27.md`）

经核对 `docs/adr/ADR-041.md` 与 `.hoh-dev/evidence/m4-t02-prep/inventory-2026-11-27.md §10`，M4-T02 剩余三个切片均在 `hoh-app` 客户端（TUI/Web）消费既有 HTTP/SSE 端点，**新增持久化 SQL 语句数为 0**：

| 切片 | 功能 | 消费的端点 / 读路径 | 底层 SQL 来源 | 是否新增 SQL / 是否随历史增长 |
|---|---|---|---|---|
| **S4** | 主工作台、输入栏与输入框状态抽屉 | `GET /v1/runs/{id}`（含 `projection.ui`）、`GET /v1/runs/{id}/inputs`、`GET /v1/events` | CR-046（`projection.ui`）+ CR-044（`input_page`）+ 既有事件流游标 | **0 条新增 SQL**；全部有界（O(1) / O(limit)） |
| **S5** | 详情三抽屉（Tasks / Evidence / Timeline / Issues） | `GET /v1/runs/{id}`、`GET /v1/runs/{id}/evidence`、`GET /v1/runs/{id}/timeline`、`GET /v1/runs/{id}/tasks`、`GET /v1/runs/{id}/issues` | CR-044（`evidence_page`, `timeline`）+ 既有 M3-T07 `trace::tasks_page` + 既有 M2 `snapshot::issues_page` / `issues::judged` | **0 条新增 SQL**（注：既有 M3 `/tasks` 的 `ORDER BY created_seq` 存在单 Run 范围 TEMP B-TREE，既有 M2 `/issues` 加载该 Run 的 issue 行；二者属 M2/M3 既有端点，不在 CR-046 范围，若未来纳入全站性能门槛另案处理） |
| **S6** | 团队视图、时间线交叉引用与产物查看 | `getRun.projection.team`、`GET /v1/timeline`、`GET /v1/runs/{id}/timeline`、`GET /v1/artifacts/{id}` | CR-044（`timeline`）+ 既有 `artifact_lookup::by_id`（`artifacts` PK 点查） | **0 条新增 SQL**；全部有界 |

### 4.3 CR-046 目标语句登记表（Reader + Maintenance）

改造后，`getRun.projection.ui` 路径共 **12 条 `StmtId`**（退役 4 条、新增 3 条），**0 条随历史增长**；整库 `query_sql::REGISTER` 共 **90 条 `StmtId`**（原有 82 条 - 4 条 + 3 条 reader + 9 条 maintenance = 90 条），全部登记项由完整性与 EXPLAIN 测试核对；修订 2 另将新的 baseline 维护模块整体纳入连接 SQL 绕过守卫。

下表列出全部新增及修改的 `StmtId`（完整 SQL、使用索引、身份键、上界及沙箱实测 `EXPLAIN QUERY PLAN`；所有语句在 `SQLITE_DBCONFIG_ENABLE_QPSG = false` 与 `true` 下计划完全一致）：

#### A. Reader 语句（`query_sql/readers.rs` 与 `identities.rs` 中变更项）

| `StmtId` | SQL | 索引 | 身份键 | 上界 | 实测 `EXPLAIN QUERY PLAN`（QPSG false / true 同） |
|---|---|---|---|---|---|
| `UiProjectBaselineAtH`（新增） | `SELECT run_id, candidate_id, git_commit, accepted_seq FROM ui_project_baseline_facts WHERE generation = ?1 AND project_id = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT 1` | `sqlite_autoindex_ui_project_baseline_facts_1` | `generation`, `project_id`, `seq<=H` | ≤1 行（含显式全 NULL 撤销行）；O(1) | `SEARCH ui_project_baseline_facts USING INDEX sqlite_autoindex_ui_project_baseline_facts_1 (generation=? AND project_id=? AND seq<?)` |
| `UiRunBaselineUnsettledAtH`（新增） | `SELECT unsettled_count FROM ui_run_baseline_process_facts WHERE generation = ?1 AND run_id = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT 1` | `sqlite_autoindex_ui_run_baseline_process_facts_1` | `generation`, `run_id`, `seq<=H` | ≤1 行；O(1) | `SEARCH ui_run_baseline_process_facts USING INDEX sqlite_autoindex_ui_run_baseline_process_facts_1 (generation=? AND run_id=? AND seq<?)` |
| `UiRunLastActivityAtH`（新增） | `SELECT f.seq, e.kind, e.payload_json, e.created_at FROM ui_run_last_activity_facts f JOIN events e ON e.seq = f.seq WHERE f.generation = ?1 AND f.run_id = ?2 AND f.current = 1 AND f.seq <= ?3 ORDER BY f.seq DESC LIMIT 1` | `sqlite_autoindex_ui_run_last_activity_facts_1`, `INTEGER PRIMARY KEY` | `generation`, `run_id`, `current=1`, `seq<=H`, `rowid` | ≤1 行，零残余过滤；O(1) | `SEARCH f USING COVERING INDEX sqlite_autoindex_ui_run_last_activity_facts_1 (generation=? AND run_id=? AND current=? AND seq<?)` / `SEARCH e USING INTEGER PRIMARY KEY (rowid=?)` |
| `ServingGeneration`（更新） | `SELECT generation,indexed_through,target_watermark,index_ready FROM ui_index_generations INDEXED BY ui_one_active_generation WHERE active=1 AND index_ready=1 AND access_version=5` | `ui_one_active_generation` | `active=1` | ≤1 行；O(1) | `SEARCH ui_index_generations USING INDEX ui_one_active_generation (active=?)` |
| `UiRunSpec`（保留） | `SELECT s.spec_id, s.revision, s.sha256 FROM runs r JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1` | `sqlite_autoindex_runs_1`, `sqlite_autoindex_specs_1` | `run_id`, `spec_id` | ≤1 行；O(1) | `SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)` / `SEARCH s USING INDEX sqlite_autoindex_specs_1 (spec_id=?)` |
| `UiEventPayloadAtH`（保留） | `SELECT payload_json FROM events WHERE event_id = ?1 AND seq <= ?2` | `sqlite_autoindex_events_1` | `event_id`, `seq<=H` | ≤1 行（每次 getRun ≤3 次）；O(1) | `SEARCH events USING INDEX sqlite_autoindex_events_1 (event_id=?)` |

> 其余 6 条保留传递语句（`Watermark`、`TaskWinnerAtH`、`TaskStateAtH`、`ImmutableTaskMeta`、`TaskWorkOf`、`TaskRework`）SQL 与索引与 CR-044 完全一致，均为 O(1)。

#### B. Maintenance / Backfill 语句（`query_sql/identities.rs` 新增及变更项）

| `StmtId` | SQL | 索引 | 身份键 / 上界 | 实测 `EXPLAIN QUERY PLAN`（QPSG false / true 同） |
|---|---|---|---|---|
| `ImmutableCandidateMeta`（新增） | `SELECT c.run_id,c.git_commit,r.project_id FROM candidates c JOIN runs r ON r.run_id=c.run_id WHERE c.candidate_id=?1` | `sqlite_autoindex_candidates_1`, `sqlite_autoindex_runs_1` | `candidate_id` → `run_id`；≤1 行（仅不可变列） | `SEARCH c USING INDEX sqlite_autoindex_candidates_1 (candidate_id=?)` / `SEARCH r USING INDEX sqlite_autoindex_runs_1 (run_id=?)` |
| `ImmutableEvidenceCandidate`（新增） | `SELECT e.candidate_id,c.run_id,r.project_id FROM evidence e JOIN candidates c ON c.candidate_id=e.candidate_id JOIN runs r ON r.run_id=c.run_id WHERE e.evidence_id=?1` | `sqlite_autoindex_evidence_1`, `sqlite_autoindex_candidates_1`, `sqlite_autoindex_runs_1` | `evidence_id` → `candidate_id` → `run_id`；≤1 行（仅不可变列） | `SEARCH e USING INDEX sqlite_autoindex_evidence_1 (evidence_id=?)` / `SEARCH c ...` / `SEARCH r ...` |
| `ImmutableRunProject`（新增） | `SELECT project_id FROM runs WHERE run_id=?1` | `sqlite_autoindex_runs_1` | `run_id`；≤1 行（仅不可变 `project_id`） | `SEARCH runs USING INDEX sqlite_autoindex_runs_1 (run_id=?)` |
| `ProjectBaselineRunGet`（新增） | `SELECT completed,candidate_id,git_commit,accepted_seq,candidate_state FROM ui_project_baseline_runs WHERE generation=?1 AND run_id=?2` | `sqlite_autoindex_ui_project_baseline_runs_1` | `generation`, `run_id`；≤1 行（仅 writer/backfill） | `SEARCH ui_project_baseline_runs USING INDEX sqlite_autoindex_ui_project_baseline_runs_1 (generation=? AND run_id=?)` |
| `ProjectBaselineRunUpsert`（新增） | `INSERT INTO ui_project_baseline_runs(generation,project_id,run_id,completed,candidate_id,git_commit,accepted_seq,candidate_state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(generation,run_id) DO UPDATE SET completed=excluded.completed,candidate_id=excluded.candidate_id,git_commit=excluded.git_commit,accepted_seq=excluded.accepted_seq,candidate_state=excluded.candidate_state`（不更新 `project_id`） | PK upsert | 1 行写（仅 writer/backfill） | N/A（写语句） |
| `ProjectBaselineHeadWinner`（新增） | `SELECT run_id,candidate_id,git_commit,accepted_seq FROM ui_project_baseline_runs INDEXED BY ui_project_baseline_rank WHERE generation=?1 AND project_id=?2 AND completed=1 AND accepted_seq IS NOT NULL ORDER BY accepted_seq DESC,run_id ASC LIMIT 1` | `ui_project_baseline_rank` | `generation`, `project_id`, `completed=1`, `accepted_seq>?`；≤1 行（仅 writer/backfill） | `SEARCH ui_project_baseline_runs USING INDEX ui_project_baseline_rank (generation=? AND project_id=? AND completed=? AND accepted_seq>?)` |
| `ProjectBaselineFactInsert`（新增） | `INSERT INTO ui_project_baseline_facts(generation,project_id,seq,run_id,candidate_id,git_commit,accepted_seq) VALUES(?1,?2,?3,?4,?5,?6,?7);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `RunBaselineProcessFactInsert`（新增） | `INSERT INTO ui_run_baseline_process_facts(generation,run_id,seq,unsettled_count) VALUES(?1,?2,?3,?4);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `RunLastActivityFactInsert`（新增） | `INSERT INTO ui_run_last_activity_facts(generation,run_id,current,seq) VALUES(?1,?2,?3,?4);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `BackfillSourceNext`（更新） | `SELECT seq,run_id,kind,event_id FROM events WHERE seq>?1 AND seq<=?2 ORDER BY seq LIMIT 1` | `INTEGER PRIMARY KEY` | `through < seq <= max`；≤1 行（不读 payload） | `SEARCH events USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)` |
| `BackfillSourceAt`（更新） | `SELECT seq,run_id,kind,event_id FROM events WHERE seq=?1` | `INTEGER PRIMARY KEY` | 1 行（不读 payload） | `SEARCH events USING INTEGER PRIMARY KEY (rowid=?)` |

> `GenerationCreate`（`VALUES` 里的版本字面量）、`GenerationAdvance`、`LiveGenerationAdvance`、`GenerationReady` 四条控制语句的 `access_version` 从 `4` 升为 `5`，索引与执行计划不变。`ServingGeneration` 的 SQL 与 bound 文本同样改为 `access_version=5`。`ui::status()` 把 BuildStatus 的 `access_version` 列与 `5` 比较，和这四条常量写在同一句影响清单里（§7.1）。计划测试不比较 `ServingGeneration` 的 bound 散文，只比较 EXPLAIN。

#### C. 每条相关事件的维护语句预算（生产调用次数）

本表计 CR-046 基线维护的完整 `screen → resolve → apply_change`，包含身份校验及写入；既有 CR-044 任务/尝试、publication、generation 推进另计。§6 的写侧测量直接包住同一 writer 连接上的实际事件维护调用，记录所有注册语句（包括写入）的执行/编译次数，并不按本表手工重放 SELECT。`UiRunBaselineUnsettledAtH` 和 `UiProjectBaselineAtH` 复用既有登记，不增加第 91 条。

| 事件 | 实际读取次数（身份存在且有效的路径） | 写入次数 |
|---|---|---|
| `candidate.frozen`，superseded 长度 s | 新 id 的 `ImmutableCandidateMeta` **2** 次（resolve/apply 各 1），每个 superseded id 再 **1** 次；Get **1**、HeadWinner **1**、上一 winner 事实 **1**。共 **5+s** 次；s 是本事件显式 id 列表大小，不是历史行数 | frontier upsert **1**；元组变化时 fact insert **1**，否则 **0** |
| `verification.round_opened` / `candidate.accepted` / `candidate.stale` | `ImmutableCandidateMeta` **2**、Get **1**；当前 id 匹配时 HeadWinner **1**、上一事实 **1**，共 **5**；非当前 id 共 **3** | 当前 id 时 upsert **1**、fact **0..1**；非当前 id **0** |
| `evidence.recorded` outcome INVALID | `ImmutableEvidenceCandidate` **2**、Get **1**；当前 id 匹配才 HeadWinner **1**、上一事实 **1**，共 **5**；非当前 id 共 **3** | 当前 id 时 upsert **1**、fact **0..1**；非当前 id **0**。另有既有 `PublicationInsert` **1**（deferred_rows=false），不可被 INVALID 分支吞掉 |
| `run.result` COMPLETED | `ImmutableRunProject` **2**、Get **1**、HeadWinner **1**、上一事实 **1**，共 **5** | upsert **1**；fact **0..1**。重复相同 COMPLETED 不再插事实 |
| `run.baseline_process` | `ImmutableRunProject` **1**（resolve）、上一计数 **1**（apply），共 **2** | process fact **1**，prev+1 |
| 有效 `run.baseline_process_ended` | `BackfillSourceAt` **1**、`SourceEventById` **1**、`EffectiveEventAtH` **1**、上一计数 **2**（screen/apply 各 1）、`ImmutableRunProject` **1**（resolve），共 **6** | process fact **1**，prev−1；无效结束在校验处早退，不减计数，保留源事件并诊断 |
| `public.activity` / `public.usage`，run_id 非 NULL | `ImmutableRunProject` **1**（resolve）；apply 不重读身份 | activity fact **1** |
| 其它 kind；NULL run 的 activity/usage | **0** | **0** |

每次点查/单行写的返回上界在 §4.3 A/B；frozen 的 s 次校验随该事件载荷长度增长，不能把总预算误称固定常数。Revision 3 的写侧测试逐事件断言本表加上既有 CR-044 路径的**完整**注册语句多重集，而不只是身份查找数（§6.1，CR046-502）。`round_opened` 的既有两条 task Change 仍要求 `tasks.qa`、`tasks.reviewer` 的不可变身份存在，否则整组 Change 失败。本 CR 不放宽这一点。

---

## 5. 方案对比与拟议锁定编辑

### 5.1 备选方案评估（含实测否决依据）

| 方案 | 是否需锁定编辑 | 覆盖问题 | 实测结果与判定 |
|---|---|---|---|
| **Option 0a（仅改 SQL 形态，利用现有 001..004 索引）** | 否 | 尝试用 `runs_project_state` / `events_run_kind` / `ui_event_index` 改写 | **否决**：(1) 现有 001..004 无任何按 `(project_id, seq)` 索引的 `candidate.accepted` 访问路径，无法避免遍历项目 Run 或全项目事件；(2) `UiLastPublicActivityAtH` 无 `current` 索引列，在 `stale_public_activity` 上仍为 **4.04×**（474→1,914 VM steps）；(3) 无法还原 `H` 时刻的 `COMPLETED`/`ACCEPTED` 历史状态。 |
| **Option 0b（无锁定编辑：用 `events_run_kind` 覆盖索引 `COUNT(*) start - COUNT(*) end` 替代 `UiBaselineProcessesAtH` 循环）** | 否 | 仅尝试解决 `baseline_processes` | **否决**：在 `before-measure.log` 实测 `REJECTED_OPT0B`：虽然走了覆盖索引（`fullscan=0`），SQLite `COUNT(*)` 仍须顺序计遍全部索引项，N=16 `vm_steps=139` → 16N=256 `vm_steps=1,579`（**11.36×**），且无从校验孤立/重复 `ended` 事件的有效性。 |
| **Option 0c（无锁定编辑：给 `UiBaselineProcessesAtH` 加静态 `LIMIT`）** | 否 | 仅尝试截断 `baseline_processes` | **否决**：语义错误。Pause/Restart 可产生超过任意静态上限的基线进程，截断会漏掉未结束进程或错判 `baseline_complete`。 |
| **Option 1a（仅加局部索引 `ui_event_index(generation, kind, seq) WHERE kind='candidate.accepted'` + 连接 `runs`/`candidates` 过滤 `state`）** | 是（005 建索引） | 仅尝试解决 `completed_runs` | **否决**：(1) 在 `before-measure.log` 实测 `REJECTED_OPT1A`：在 `non_completed_runs` 轴上 N=16 `vm_steps=217` → 16N=256 `vm_steps=2,857`（**13.17×**），因为必须跨过全部未完成/失败/取消 Run 的 `candidate.accepted`；(2) 仍读取可变列 `runs.state` 与 `candidates.state`，破坏单一水印 H 语义；(3) 在已有数据的 `ui_event_index` 上建索引会在迁移事务内扫描大表，违反 CR-028 §2:135“迁移事务只建空结构”。 |
| **Option 1b（在 `ui_event_index` 上加列 + 局部索引）** | 是（005 改表+建索引） | 尝试复用 `ui_event_index` | **否决**：在已有 `ui_event_index`（百万级事件）上 `CREATE INDEX` 会在迁移事务内扫描既有行，违反 CR-028 §2:135“迁移事务只建空结构”（百万库迁移超 30s 门槛风险）。 |
| **Option 2（选定方案：`005_ui_projection_read_paths.sql` 仅建空派生表 + `ui_index_generations` 升 `access_version=5` + 复用现有 backfill）** | 是（最小可重建 005） | 根治三个增长轴 + 历史 H 语义 + `current` 残余过滤，并加上失效候选、generation 与写侧 | **选定**：(1) 迁移事务只建 4 张空表 + 重建仅数行的 `ui_index_generations`，不扫描 `events`/`ui_event_index` 的行内容；(2) 有界性以 Revision 2 的七轴日志与维护绕过守卫为准（§6.1），不沿用已删除草稿原型的 306；(3) 复用 CR-044 的 `backfill` 分批、子批预算、CAS 激活，以及 live/backfill 共用的 reducer。 |

### 5.2 拟议锁定编辑清单（批准后落地；本 DRAFT 分支未编辑）

| 文件 | 变更类型 | 变更前 | 变更后 |
|---|---|---|---|
| `contracts/sql/005_ui_projection_read_paths.sql` | 新增（批准后进入 baseline） | 不存在 | 见 §5.3 完整 DDL；`PRAGMA user_version = 5`、`schema_migrations` 版本 5 |
| `scripts/product/persistence-whitelist.json` | 增项（AC-062-05 持久化扫描白名单；**不在** `baseline-lock.json`） | 含 `001`..`004` | 新增 `"contracts/sql/005_ui_projection_read_paths.sql": "CR-046: rebuildable generation-scoped access paths for getRun.projection.ui; embedded only by Persistence MIGRATIONS."` |
| `contracts/baseline-lock.json` | 重锁（批准时执行） | 锁定 001..004 | `python3 tools/baseline.py relock --cr docs/cr/CR-046-m4t02-read-paths.md --add contracts/sql/005_ui_projection_read_paths.sql`。OpenAPI 描述同批重锁 |
| `contracts/openapi.json` | **必须**只改两处 description（不改 schema 形状） | 见下方改前原文 | 见下方改后原文 |

> 既有 `contracts/sql/001..004`、`contracts/requirements.json`、`contracts/release-policy.json`、`tests/check-plan.json` 均不做任何修改。OpenAPI 不改 type、required、nullable、additionalProperties 或字段名。两处 description 的原文如下。

> **白名单与 005 同批（CR046-500）**：005 含 SQL 写语句，`scripts/product/persistence_scan.py` 的 check 6 会把未列入白名单的 005 记为命中（round 3 Pi 在 rev2 原型上得到 2 个命中：005 未列入，以及 `ui.rs` 的 `path-or-include`）。因此白名单条目与 005、与 §7.1 的标准模块布局在同一提交落地。Revision 3 原型带上了这一条目，`persistence_scan.py` PASS，pre-pr 的 static 步骤 exit 0（§6.3）。原型**不含**两处 OpenAPI description 编辑：`contracts/openapi.json` 受锁，重锁前编辑会让 pre-pr bundle 步骤里的 `tools/baseline.py verify` 失败。`rg -n -i openapi crates` 在原型上 67 行命中（`rev3-openapi-refs.log`），除 `crates/hoh-app/tests/host.rs` 的 26 行外都是注释；`host.rs` 读取 `openapi.json` 并用 `hoh_core::schema` 校验响应，而 `schema.rs` 把 `description` 列为不参与校验的注解（`ANNOTATIONS`），所以这两段描述不改变原型的 CI 结果；它们按 §8.1 在批准时与重锁一起落地。

`UiBaseline.description` 改前（`contracts/openapi.json`）：

> ADR-031 project baseline: latest ACCEPTED candidate from a COMPLETED project Run, otherwise null. Never replaced by the current Run discovery baseline.

`UiBaseline.description` 改后：

> ADR-031 project baseline: latest ACCEPTED candidate from a COMPLETED project Run. When index_status.state is ready, null commit and null source mean there is no such candidate. The baseline object is always retained. When index_status.state is rebuilding, null commit and null source mean unknown; the client shows rebuilding and must not show the ready-state absence. On a valid store this lasts for the recoverable backfill phase; the C5 time bound applies only to its valid reference fixture. Missing authoritative facts can prevent recovery indefinitely: the integrity refusal and its diagnostic persist, the value stays unknown, and no time bound is promised. Never replaced by the current Run discovery baseline.

`UiProjection.index_status.description` 改前：

> CR-044: serviceability of the UI identities at the same getRun H. Rebuilding keeps getRun 200 and task null; paged references return DB_BUSY/index_rebuilding.

`UiProjection.index_status.description` 改后：

> CR-044/CR-046: serviceability of the UI identities at the same getRun H. While state is rebuilding, the baseline object remains present with commit and source set to JSON null; run_baseline, last_activity and task are themselves JSON null. These values mean unknown, not the absence they mean when state is ready; the client shows rebuilding and must not show that absence. On a valid store, this window is bounded by the recoverable backfill phase; the C5 time bound applies only to its valid reference fixture. If authoritative facts are missing, the integrity refusal and its diagnostic can persist indefinitely with rebuilding and unknown values; no time bound is promised for that case. getRun stays HTTP 200. Paged references return DB_BUSY/index_rebuilding.

`run_baseline`、`last_activity`、`task` 在 schema 里已经可为 null，本 CR 不改它们的关键字。T02 实现必须有测试：rebuilding 时 `baseline={commit:null,source:null}` 与另外三个 null 字段及 `index_status.state=rebuilding` 一起出现；客户端 `App::baseline` 的 TestBackend 渲染断言必须分别验证 rebuilding→“重建中”、ready 且空基线→“无”。

### 5.3 `contracts/sql/005_ui_projection_read_paths.sql` 精确 SQL

```sql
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
```

### 5.4 维护路径、事务归属、回填/重建规则与开销

1. **写入者与事务归属（单 writer 不变量）**：
   - **Live 路径**：`writer::insert_event`（`writer.rs:2021`）在写事件的同一 `BEGIN IMMEDIATE` 事务里调用 `ui::inserted(conn, seq, run, kind, payload)`。这个签名**不加** `event_id`；结束事件在 `valid_process_end` 里用已登记的 `BackfillSourceAt(seq)` 读出 `event_id`。调用点保持 `writer.rs`、`ui_task/tests.rs`、`evidence_page/tests.rs` 的原参数。仅当 `status()` 看到 `active=1 AND index_ready=1 AND access_version=5` 时，`classification`（`classify` 成功后再 `baseline::screen`，然后 `resolve`）经 `apply_one` 写入四张表，再 `LiveGenerationAdvance`。没有 ready v5 代时只留权威事件，等 backfill。
   - **两份白名单**：`stream::selected()` 与 `stream::shape()` 都要放行 `evidence.recorded` 的 `outcome`、`candidate.stale` 的 `reason`、`run.baseline_process_ended` 的 `process`、`public.activity`/`public.usage` 的 `current`。`candidate.frozen` 的 `superseded` 用 `Shape::IdList` 把字符串 id 留在 header 上，不 fan-out（非 fan-out 的数组在 `end_value` 里会丢掉元素）。只改 `selected()` 时，`feed` 会清掉 Skip 键，header 里没有这些字段，live（直接吃完整 JSON）和 backfill 会分叉。被选中的非字符串标量（数字及 `true`/`false`/`null` 字面量）在回填里最多 128 字节；更长的 `current` 或 `superseded` 数字元素使回填拒绝该事件，而 live 会写事实或忽略该元素（§3.4，CR046-402）。生产者写不出这种输入，上界不改。
   - **叠臂**：`classify` 对 `evidence.recorded` 且 `deferred_rows==false` 的臂仍只产生 `Publication`。`baseline::screen` 在这之后若 `outcome=="INVALID"` 再 push `EvidenceInvalid`。一次事件可以两者都有。INVALID 不放进那个互斥臂。`screen` 只读；写入只在 `apply_change`。
   - **Backfill**：`fixed` 阶段用同一套 `classification` → `apply_one`。`screen` 在 validating 与 fixed 各跑一次，两次都不得写。等价测试比较事实表、前沿和 `ui_evidence_publications`，不比较重建时多出来的诊断事件。
2. **会失活 active generation 的路径**（`1fcc1e26` 的 `ui.rs`，修订 1 不改这些控制流，只把版本比较改成 5）：
   - `recover_live_failure`：active 代 `index_ready` 时 `GenerationInvalidate`，必要时 `begin_new_generation`。
   - `backfill` 发现空洞、没跟上或边界缺失，且当前代 `index_ready`：立刻 `active=0,index_ready=0` 并 `begin_new_generation`。显式 `debug_rebuild` **不**走这条，它只 `begin_new_generation`，健康前代继续服务到原子切换。
   - `complete_boundaries`：缺 iteration close 时把该代 `active=0,index_ready=0`。
   - live 索引里 iteration 边界对不上：`active=0,index_ready=0`（`active=1 AND index_ready=1`）。
   - 迁移 005：`access_version<5` 的 active 代被置 `active=0`；若不存在 v5 行，再插入 building v5（有事件时 `index_ready=0,active=0`）。空库或未动过的 v4（`indexed_through=0`、无 pending、且无事件或尚未激活）原地改成 v5，空库因此直接 `index_ready=1,active=1`。
   - **可恢复窗口**：权威事实完整的有效 store 需要新一代的一次全量 backfill；C5 的 backfill ≤600s、host ready ≤30s 只适用于其有效测试夹具。**持续未知**：若权威身份、iteration close 等事实缺失，完整性拒绝及其诊断可以持续存在，索引保持 rebuilding、值保持未知；这里不承诺自动完成或任何时间上界。两类都保留 `baseline` 对象且 `commit/source=null`，另外三个字段为 null。
3. **写路径**：语句预算见 §4.3-C。winner 变化指元组 `(run_id, candidate_id, git_commit, accepted_seq)` 变化，不是只看 `run_id`。`adapter.item` 与其它未列入的 kind 不进入这九条语句。005 的 DDL 不扫描 `events` 或 `ui_event_index` 的行内容。草稿沙箱记过 DDL 53.7–69.1 ms（`after-proof.log` / `after-proof-green.log`）；修订 1 没有重测这段耗时。

---

## 6. Revision 3 代码实证与 N vs 16N 测量（自测，非验收）

**原型与基线**：`git -C /home/ai/dev/hoh worktree add --detach /home/ai/dev/cr046-rev3-scratch-i8d12s 1fcc1e26`（`task/M4-T02-main` `1fcc1e26dc518ca52ae186026b701439d72ae839`），复制 `.hoh-dev/env.sh`、`environment.json`、`test-infra.json`，切出 scratch 分支 `scratch/cr046-rev3-i8d12s`，依次提交三次：`3069d197` 是原样应用的 rev2 补丁（SHA-256 `a278c62b17d48591aca3c1c25c57aae0c0b3b2d84354aa52c6ef97cc4860344f`，`git apply --index` exit 0，`rev3-apply-rev2.log`）；`99a752ec` 是 rev3 的修改（模块布局、白名单、400 测试、oracle、502 多重集）；`c93f87c9` 是 release profile 修复（Revision 3 开头一节）。这些哈希只存在于已删除的 scratch 分支，不在任何推送的历史里。最终原型保存为 `.hoh-dev/self-tests/cr046/rev3-prototype.patch`，是 `git diff --binary 1fcc1e26 c93f87c9`（30 个文件），SHA-256 `f638361455cd4bdf5d758baefe36dddfcc6cac6891cbcce69ab6db1f5b30293b`；对 `git archive 1fcc1e26` 的 `git apply --check` exit 0（`rev3-prototype-apply-check.log`）。相对 rev2 的增量是 `rev3-delta-over-rev2.patch`（7 个文件）。

**运行方式**：构建在 slot 之外，经 `scripts/product/m4measure shared`（`cargo test --workspace --locked --no-run`，`rev3-build-workspace-norun.log`）；变异体由 `rev3-mutants.py` 逐个注入、构建 `hoh-core` lib 测试二进制、复制到登记的临时目录后恢复源码，每次恢复都检查 `git diff --exit-code`。证明与变异在一次 slot 会话里运行（`flock /home/ai/dev/.hoh-test-slot.lock` 加 `m4measure shared`，`rev3-session-a.sh`/`rev3-session-a.log`：14:35:26Z 排队，15:42:13Z 获得，15:48:41Z 结束，FLOCK_EXIT 0）。这些二进制构建自 `99a752ec`；它与最终 `c93f87c9` 的差别只有两处：dev profile 下不起作用的 `cfg(debug_assertions)` 属性，以及 hoh-app `workspace.rs` 的 helper。完整 CI 由 `bash scripts/dev/pre-pr.sh` 在 `c93f87c9` 上运行（§6.3），其 workspace 步骤又在最终提交上跑了全部测试。**product 路径的本地自测，非 live 外部验收；不冻结候选、不自签验收。** §1 的历史改造前测量保留来源，以下数值替代 revision 2 的当前证明效力。

### 6.1 七轴：真实读取和 writer 事务内的真实维护调用

每轴使用独立内存库，N=16、16N=256。前六轴通过真实 `read_in_tx_counted` 热执行；没有 task winner 时 `ui_task` 提前返回，因此为 11 次语句执行。generation 轴增加非服务代，保留同一个 active 代。写侧先增加 N 个已完成 Run，再在同一产品配置连接/语句缓存上，分别以不同不可变身份执行 warm 与 measured 两个事件批次：冻结、开轮、接受、进程启动/结束、活动、再次冻结/开轮、非当前候选 stale、接受、真实 writer 完成提交所发 `run.result`，以及提交后的 INVALID 证据。通过 `writer::begin` / `insert_event` / `write` / `commit` 调用真实维护；不在测量函数里另拼十条 SELECT。

`query_sql::stmt` 在生产路径返回 `CountedStatement`。测试观察器绑定这条连接并要求已在 writer 事务内，逐语句读取执行次数、VM/fullscan、首次编译和 reprepare；SQL-free 的观察器也受守卫检查。统计覆盖新 baseline 模块全部 SQL 与该调用链实际执行的注册语句（包含写入及传递 helper），**不把 source INSERT、既有未注册 writer 外框或 BEGIN/COMMIT 的成本声称为本轴总量**。新 baseline 模块整体进入 SQL 绕过守卫，不允许用未注册 SQL 绕开计数。缓存容量 128、QPSG 配置与产品一致。断言为 16N/N ≤1.5×、fullscan=0、warm compiled=0；同两批次的各 StmtId 执行数必须一致。

Revision 3 的证明集 `rev3-A-green-proofs.log`（`cr046_` 全部测试加 `registered_query_plans_use_declared_identity_and_range_searches`、`s5_impl5_703`、`cr044_all_four_reader_routes_and_transitive_helpers_are_registered`，`--nocapture --test-threads=1`；17 passed、0 failed、exit 0，slot 会话 2026-11-30T15:42:13Z 起）给出（与 revision 2 数值相同，rev3 没有改生产代码）：

| 轴 | N=16 VM steps（执行语句数） | 16N=256 VM steps（执行语句数） | 16N/N | fullscan（两端） | compiled（两端） |
|---|---:|---:|---:|---:|---:|
| `completed_runs` | 203（11） | 203（11） | 1.0000 | 0 | 0 |
| `non_completed_runs` | 203（11） | 203（11） | 1.0000 | 0 | 0 |
| `baseline_processes` | 206（11） | 206（11） | 1.0000 | 0 | 0 |
| `current0_activity` | 203（11） | 203（11） | 1.0000 | 0 | 0 |
| `invalidated_candidates` | 203（11） | 203（11） | 1.0000 | 0 | 0 |
| `generations` | 203（11） | 203（11） | 1.0000 | 0 | 0 |
| `write_side` | **7,262（170）** | **7,262（170）** | 1.0000 | 0 | 0 |

写侧 `CR046_WRITE_EVENT` 逐事件输出执行数、VM、编译数与 StmtId（52 行：两端各 warm、measured 两批，每批 13 个事件）。批次总数 `CR046_WRITE actual_registered_maintenance` 为 170 次，其中 `ImmutableCandidateMeta=15`、`ImmutableRunProject=6`、`ProjectBaselineRunGet=9`、`ProjectBaselineRunUpsert=8`、`ProjectBaselineHeadWinner=8`、`UiProjectBaselineAtH=8`、`ProjectBaselineFactInsert=2`。读路径登记与 EXPLAIN：`CR044_REGISTER registered=90 plan_tested=90`；引用完整性：`S5D_REGISTER registered=90 production_referenced=90`；日志逐条保留 QPSG=false/true 下全部 90 个 `CR046_PLAN`。

**写侧逐事件完整多重集（CR046-502）**：`rev2_write_delta` 不再只断言身份查找次数，而是断言一个事件执行的全部注册语句及次数**恰好**等于 `rev3_event_multiset` 给出的多重集。多一次任一注册语句，或出现未列出的注册语句，都会失败。多重集分两部分：CR-046 列就是 §4.3-C；“既有”列是每个已索引 live 事件本来就走的 CR-044 路径，CR-046 不改它。公共部分是 `BuildStatus`、`ServingGeneration`、`PendingRunPage`、`ProjectionInsert`、`LiveGenerationAdvance` 各 1。下表按批次顺序列出，每批 170 次执行，warm 与 measured 两批、N 与 16N 两端都相同：

| 事件（批次顺序） | CR-046（§4.3-C） | 既有 CR-044 |
|---|---|---|
| `candidate.frozen` c1，s=0 | `ImmutableCandidateMeta` 2、`ProjectBaselineRunGet` 1、`ProjectBaselineHeadWinner` 1、`UiProjectBaselineAtH` 1、`ProjectBaselineRunUpsert` 1 | 公共 |
| `verification.round_opened` c1 | 同上一行（`ImmutableCandidateMeta` 2） | 公共，`PendingRunPage` 为 2；另加该轮 qa/reviewer 两个 Task：`ImmutableTaskMeta` 4、`PendingRunDelete` 1、`PendingRunInsert` 2、`RunningAttemptSummary` 2、`TaskFactUpsert` 2、`TaskHeadGet` 2、`TaskHeadUpsert` 2、`TaskHeadWinner` 1、`WinnerInsert` 1 |
| `candidate.accepted` c1 | 同 frozen 行 | 公共 |
| `run.baseline_process` | `ImmutableRunProject` 1、`UiRunBaselineUnsettledAtH` 1、`RunBaselineProcessFactInsert` 1 | 公共 |
| 有效 `run.baseline_process_ended` | `BackfillSourceAt` 1、`SourceEventById` 1、`EffectiveEventAtH` 1、`UiRunBaselineUnsettledAtH` 2、`ImmutableRunProject` 1、`RunBaselineProcessFactInsert` 1 | 公共 |
| `public.activity` / `public.usage` | `ImmutableRunProject` 1、`RunLastActivityFactInsert` 1 | 公共 |
| `candidate.frozen` c2，superseded=[c1]，s=1 | `ImmutableCandidateMeta` 3，其余同 frozen 行 | 公共 |
| `verification.round_opened` c2 | 同 round 行 | 同 round 行 |
| 非当前 `candidate.stale` c1 | `ImmutableCandidateMeta` 2、`ProjectBaselineRunGet` 1 | 公共 |
| `candidate.accepted` c2 | 同 frozen 行 | 公共 |
| `run.result` COMPLETED（真实 writer commit） | `ImmutableRunProject` 2、Get/HeadWinner/AtH/Upsert 各 1、`ProjectBaselineFactInsert` 1 | 公共 |
| 提交后的 `evidence.recorded` INVALID | `ImmutableEvidenceCandidate` 2、Get/HeadWinner/AtH/Upsert 各 1、`ProjectBaselineFactInsert` 1 | 公共，另加 `PublicationInsert` 1 |

Revision 2 打印的值（round 3 Pi 核对过：5+s/5/5/5/2/6/1/5+Publication）与此表逐项相同。表里的读取都是 O(1) 点查或 `LIMIT 1`，上界见 §4.3 A/B。

**写侧计数的边界（CR046-501）**：上表与七轴写侧数字只计经 `query_sql::stmt` 返回的注册语句。`ui.rs` 在每条 live 事件上还执行一些既有的未登记 raw SQL（`1fcc1e26` 已有，补丁未改）。它们不在上表，不在写侧数字里，也不在 baseline 维护绕过守卫之内（该守卫只读 `ui/baseline.rs`）。具体是：`insert_live` 的 `sqlite_master` EXISTS 探测（注释仍写 “Production opens migration 004”），以及 iteration 边界不符时的 `UPDATE ui_index_generations`；`iteration_bounds` 对 `ui_iteration_ranges` 的 MAX；`index_base` 的 `INSERT OR IGNORE INTO ui_iteration_ranges`、`iteration.completed` 的 `UPDATE ui_iteration_ranges`，以及 `attempts JOIN tasks` 与 `sessions` 的点查；`inserted` 的失败捕获查询与 `diagnose` 的查询只在失败或诊断路径上执行。完整清单由 §7.3 的 live-raw-sql 命令生成：19 行，其中 8 行属于 `inserted`/`insert_live`/`iteration_bounds`/`index_base`，2 行属于 `diagnose`。Round 3 Pi 的 G2 实验表明，数值计数对 raw SQL 是盲的。T02 后续项（§8.2）有两种做法：把这些语句登记为 `StmtId`，使它们进入 EXPLAIN 计划测试与上表；或者把 SQL 绕过守卫扩到这些生产函数体。两种做法都要改正该注释。

在 `publish` 多调一次 `ProjectBaselineHeadWinner` 的常数成本变异 `m502-extra-headwinner`：它是每事件常数成本，比值阈值检不出；多重集断言在 warm 批次第一个 `candidate.frozen` 上失败（`ProjectBaselineHeadWinner` 2≠1，`rev3-A-m502-extra-headwinner.log`，exit 101）。revision 2 的 M9（raw 扫描被维护绕过守卫拒绝）与 M10（每调用清缓存使 warm compiled=108）证据见 revision 2 的 `red-M9-actual-write-scan-final.log`、`red-M10-actual-cache-flush-final.log`；Revision 3 没有改这两处守卫与计数代码，未重跑这两个变异，其守卫与七轴证明在本轮证明集与 pre-pr workspace 中为绿。

### 6.2 必需命名测试、红灯与等价证明

Revision 3 的 hoh-core 绿灯都在 `rev3-A-green-proofs.log`（17 passed，0 failed），并随 `rev3-A-green-core-lib-full.log`（hoh-core lib 全套 1310 passed、0 failed、9 ignored，exit 0）与 pre-pr workspace 步骤（§6.3）再次执行；客户端测试未改，随 pre-pr workspace 执行（revision 2 的单项绿灯见 `green-final-client-render-final.log`）。变异体在同一 slot 会话中运行，每个都从已提交的 rev3 原型注入一处改动并在构建后恢复（`rev3-mutants.py`、`rev3-mutants.json`、`rev3-mutant-build-*.log`）。手工历史事件用于隔离 reducer 边界；真实生产者序列和独立权威 oracle 另列，不把两者混称。 跨代快照按 generation 分别读取、比较除 generation 标识外的全部事实/前沿列；generation 1 与 2 本身不要求相等，重建新增诊断也不纳入事实快照。

| 命名测试 | 已执行的边界与结果 | 红灯/变异证据 |
|---|---|---|
| `cr046_rev3_unrecoverable_judgment_keeps_winner_and_accepted_seq`（**必需**，CR046-400） | d 在 S=3 接受、COMPLETED；e 在 U=7 接受、COMPLETED；T=9 `candidate.stale{cd, evidence_unrecoverable}`。事实行仍是两行字面期望 `(d,cd,commit31,3)`、`(e,ce,commit32,7)`；d 的前沿 `[1,cd,commit31,3,ACCEPTED]`；getRun baseline=`{commit32, run:e/candidate:ce/seq:7}`；回填代全列相等。 | `rev3-A-m400-restamp-cr046.log`：在任何进入 ACCEPTED 的迁移上都重写 accepted_seq（`m400-restamp`）时前沿 accepted_seq 为 9≠3，1 failed、exit 101。同一变异下 hoh-core lib 全套只有这一项失败（1309 passed、1 failed，`rev3-A-m400-restamp-core-lib-full.log`），与 round 3 “既有测试全部通过”的观察一致。 |
| `cr046_rev2_non_current_candidate_events_are_noops` | C1 REJECTED；C2 frozen 且 superseded=[]、开轮；C1 recovery stale 不改 C2 前沿；C2 accepted/COMPLETED 后 winner=c2。live/backfill 全列相等。 | `red-MA2-non-current-fix1.log`：移除当前 id 守卫导致 C2 VERIFYING→STALE，1 failed，exit 101。 |
| `cr046_rev2_process_end_validation_live_and_backfill` | 非规范 id、跨 Run（另一 Run 独立开着进程）、早结束、缺 process 字段、有字段但缺启动。五种结束均 effective=0（不生效）；除缺启动外 a=1，另一 Run b 始终=1；五次 live/backfill 相等。 | `red-MB1-canonical-end.log` / `red-MB2-cross-run-end.log`：分别删除规范 id/同 Run 守卫，各 1 failed、exit 101；错误计数 0 对预期 1。 |
| `cr046_rev2_activity_numbers_and_bools_live_and_backfill` | bool true/false、整数 0、浮点 0.0、null、缺失，以独立常量期望验证；整数与浮点 0 都存 1。live/backfill 11 行相等。 | 不用同一个 `activity_current` 函数生成期望。 |
| `cr046_rev2_backfill_header_keeps_baseline_fields` | outcome/reason/process/current/superseded 的 selected+shape/header 往返；checkpoint 两态均保留。 | 结构断言；不把 superseded 被新行覆盖前的中间状态宣称为已检出的外部差异。 |
| `cr046_rev2_real_producer_baseline_accept_complete_invalid_equivalence` | `ui/producers.rs` 经真实 Store freeze→round→accept→decide COMPLETED→Recovery INVALID；每次提交 oracle 逐 Run 比较 completed，以及权威 ACCEPTED 候选与前沿的 candidate_id、accepted_seq（`child_id(c,"accepted")` 事件 seq）。COMPLETED 之后在回滚事务里注入两种损坏，oracle 都必须拒绝：前沿 accepted_seq 重打为当前最大 seq；前沿换成另一（STALE）候选。最终 live/backfill 5 行相等。带 `#[cfg(debug_assertions)]`（调用 `debug_rebuild_ui_index`）。 | 逐提交 `CR046_EQUIVALENCE H=... accepted_completed=equal candidate_and_accepted_seq=equal`（证明集中 37 行）。`rev3-A-m400-rev2-oracle.log`：rev2 oracle 下 `audit must reject re-stamped accepted_seq: Ok(())`；`rev3-A-m400-oracle-no-seq.log`：同一失败；`rev3-A-m400-oracle-no-id.log`：seq 损坏仍被拒，`audit must reject other candidate: Ok(())`；各 exit 101。 |
| `cr046_rev2_audit_refuses_frontier_authority_mismatch` | 独立损坏 ACCEPTED 与 completed 前沿，oracle 必须拒绝（两种）；另加 CR046-401 的写明例外：Run 未 COMPLETED、前沿 ACCEPTED、其候选权威状态为 STALE 时 oracle 必须接受。 | revision 2 的 `red-audit-oracle-fix1.log`（扩展 oracle 前 `audit must reject accepted: Ok(())`）。Revision 3：`rev3-A-m401-no-exclusion.log`（去掉例外）与 `rev3-A-m400-rev2-oracle.log`（rev2 oracle）都在 `audit must accept event-less STALE … : Err(IntegrityViolation(…))` 失败，exit 101。 |
| `cr046_rev2_missing_close_remains_unknown_after_full_backfill` | 缺权威 iteration close，连续三次回填仍 ready=false，诊断存在；保留 baseline 对象且 commit/source=null，另三项 null。 | 日志 `CR046_UNKNOWN pass=1..3`、完整 JSON。该故障不承诺时间上界。 |
| `cr046_rev2_baseline_rebuilding_and_ready_render_distinctly` | `hoh-client` 的 TestBackend 验证 rebuilding→“重建中”、ready 空 commit→“无”。 | `red-client-render.log`（及 `-fix1`）：旧 App::baseline 画出“无”，1 failed、exit 101；修复后 1 passed、exit 0。 |
| `cr046_rev1_live_equals_backfill_on_the_review_sequences` | 保留修订 1 的乱序完成、INVALID/Publication、冻结/stale、进程与活动等序列；快照扩展为前沿/事实全列。live_gen=1、backfill_gen=2、19 行相等。 | 作为回归，未声称 MA3/MA4/MD5 已被 kill（见 §3.2）。 |
| `cr046_rev1_empty_store_005_reaches_index_ready` / `cr046_rev1_rebuilding_skips_facts_and_lower_h_errors` / `cr046_rev1_activity_current_is_bool_only` | 空库 v5 ready；不等于快照水印的 H 拒绝；rebuilding 保留 spec 与 baseline 对象、其值未知；旧 bool 测试保留。 | 全套回归均执行；rebuilding 序列化按 CR046-304 修正。 |

本次 AC→测试映射限于本 CR 的读取路径变更：AC-010-01 的项目 baseline/同 H/显示由两项 `s3_get_run_*`、workspace 顶栏与 TestBackend 覆盖；AC-010-03 的 rebuilding 未知状态由 missing-close 与 rebuilding 测试覆盖；AC-010-04 的这组派生事实重放由上述 live/backfill 全列比较覆盖；AC-064-01 的新增访问路径与小库迁移由七轴、90 条计划及 `persistence::migration::tests` 覆盖。AC-010-02 及 M4-T02 其余交互的既有测试随完整 app/client 套件回归，本次不修改其语义。以上不是完整 AC 验收，AC-064-01 的百万库/C5 仍须在批准后的候选执行。

### 6.3 Revision 3：原型上的完整 CI（pre-pr）

DC-CR046b item 1 要求原型通过 CI 的全部检查。命令是在 scratch worktree 根目录运行 `bash scripts/dev/pre-pr.sh`（不带 `--no-deployment`；`CARGO_TARGET_DIR` 未设，用该 worktree 自己的 `target/`）。运行从 2026-11-30T14:42:58Z 开始，HEAD 为 `c93f87c9`，进程以 `setsid` 分离运行，pid 与启动时间记在 `rev3-pre-pr.pid`。完整输出在 `rev3-pre-pr.log`，`rev3-prepr-table.py` 把它按步骤切成 `rev3-pre-pr-step-*.log` 并写出 `rev3-pre-pr-steps.json`。pre-pr 自己管理 slot：只有 workspace、两步故障矩阵和 deployment 在 slot 内运行，表中秒数不含排队时间。

| 步骤 | 命令 | exit | 秒 | 日志 |
|---|---|---:|---:|---|
| shellcheck | `shellcheck -S warning scripts/*.sh scripts/product/*.sh scripts/dev/*.sh` | 0 | 0 | `rev3-pre-pr-step-shellcheck.log` |
| bootstrap-dry-run | `bash scripts/bootstrap.sh --yolo --dry-run` | 0 | 1 | `rev3-pre-pr-step-bootstrap-dry-run.log` |
| bundle | `env CI=1 bash scripts/check.sh --bundle`（CI 的 bundle job） | 0 | 256 | `rev3-pre-pr-step-bundle.log` |
| static | `bash scripts/product/static.sh`：fmt、dev/release clippy、tui-acceptance 的 dev/release clippy、clippy canary、`cargo deny check licenses bans sources`、`persistence_scan.py`、`machine_path_scan.py`、`spawn_scan.py` | 0 | 135 | `rev3-pre-pr-step-static.log` |
| build | `cargo test --workspace --locked --no-run` | 0 | 31 | `rev3-pre-pr-step-build.log` |
| workspace | `cargo test --workspace --locked`（slot 内） | 0 | 1260 | `rev3-pre-pr-step-workspace.log` |
| fault-matrix-db | `cargo test -p hoh-app --locked --test db_faults -- --ignored`（slot 内，`sudo -n`） | 0 | 38 | `rev3-pre-pr-step-fault-matrix-db.log` |
| fault-matrix-selftest | `cargo test -p hoh-core --locked --lib -- --ignored --exact persistence::selftest::tests::a_file_system_that_fills_before_the_probes_commit_is_db_full`（slot 内） | 0 | 8 | `rev3-pre-pr-step-fault-matrix-selftest.log` |
| deny | `cargo deny --locked check` | 0 | 2 | `rev3-pre-pr-step-deny.log` |
| deployment | `bash scripts/product/deployment.sh`（slot 内） | 0 | 107 | `rev3-pre-pr-step-deployment.log` |

结论行：`== pre-pr: all ok`，`PREPR_EXIT 0 elapsed 7867 s 2026-11-30T16:54:05Z`。所有步骤都已运行，没有 NOT_RUN。故障矩阵两步实际执行了测试：`db_faults` 5 passed（22 个非 ignored 被过滤），selftest 1 passed。static 中 `persistence_scan.py` 为 `"status": "PASS"`。bundle 为 748 tests、OK（skipped=3）。deployment 为 14 tests passed。

workspace 步骤的 74 段 `test result` 合计 3299 passed、0 failed、84 ignored。ignored 是仓库里本来就显式标记的忽略项，不计作通过。fault-matrix-db 以 `sudo -n` 在真实 tmpfs 和只读挂载上运行 `db_faults --ignored`。

第一次 pre-pr（14:36:28Z 起，HEAD `99a752ec`）在 bundle 步骤时被我按确切 pid/会话终止，日志是 `rev3-pre-pr-attempt1-stopped.log`。原因是同时进行的 static 预检（`rev3-static-precheck-fail1.log`）已显示 release clippy 失败，那次运行到 static 步骤必然失败。修复见 Revision 3 开头一节，修复后的 static 预检 exit 0（`rev3-static-precheck-fix1.log`），随后才开始上表这次运行。persistence scan 的红绿另有单独记录：rev2 布局加白名单是 FAIL（`rev3-red-500-rev2-layout-with-whitelist.log`，exit 1），rev3 布局是 PASS（`rev3-persistence-scan-layout.log`，exit 0）。

### 6.4 历史：原样 revision 1 与 revision 2 的无过滤完整套件（revision 2 记录，保留不改）

实际 argv（各自 cwd 是上述独立 export；最外层 flock 覆盖整个执行批次；`m4measure shared` 保留共享测量环境约束）：

```text
python3 scripts/product/m4measure shared -- cargo test -p hoh-core --locked --no-fail-fast
python3 scripts/product/m4measure shared -- cargo test -p hoh-app --locked --no-fail-fast
python3 scripts/product/m4measure shared -- cargo test -p hoh-client --locked --no-fail-fast
```

不是仅跑 app 的筛选子集：app 全部测试 target 都执行，包括 ui_queries、ui_index_worker 与既有 guard。`--no-fail-fast` 确保记录同 crate 后续 target 的失败。下表按 cargo 的每个 test-result 汇总；ignored 是仓库既有显式 ignored，未启用 live/百万库专用检查，不能写成已通过。

| 原型 | crate | passed | failed | ignored | exit | 日志 |
|---|---|---:|---:|---:|---:|---|
| 原样 revision 1 | `hoh-core` | 1386 | 5 | 13 | 101 | `before-core.log` |
| 原样 revision 1 | `hoh-app` | 1247 | 6 | 54 | 101 | `before-app.log` |
| 原样 revision 1 | `hoh-client` | 206 | 0 | 1 | 0 | `before-client.log` |
| revision 2 最终 | `hoh-core` | 1399 | 0 | 13 | 0 | `after-core-fix2.log` |
| revision 2 最终 | `hoh-app` | 1253 | 0 | 54 | 0 | `after-app-fix2.log` |
| revision 2 最终 | `hoh-client` | 207 | 0 | 1 | 0 | `after-client-fix2.log` |

原样补丁全部 11 个失败及处置（完整 panic/输出保留在 before 日志）：

| crate / 失败测试 | 原因与修复 |
|---|---|
| core `test_031_04_every_attempt_creating_path_goes_through_the_admission` | 原型测试放在 `ui/cr046.rs`，夹具 INSERT attempts 被既有源码范围识别成生产代码。移入标准 `ui/cr046/tests.rs`，保留原守卫与模块身份。 |
| core `every_events_insert_is_the_insert_function` | 同上，夹具 INSERT events；移动测试文件，不增加守卫豁免。 |
| core `kind_registry_source_guard_rejects_bypasses` | 同上，测试里的事件 kind/SQL；移动测试文件后原守卫通过。 |
| core `the_recovery_facts_are_named_only_by_their_module` | 新 baseline/stream 的恢复事实字面量破坏既有所有权守卫。recovery 仅暴露对已取 kind 的纯判别，保留查询/写入/命名所有权及原断言。 |
| core `cr044_all_four_reader_routes_and_transitive_helpers_are_registered`（CR046-301） | `ui_task_in_counted` 不在连接 allow list。新增精确 `super::ui_task::ui_task_in_counted` 项，未放宽为任意 callee。 |
| app `migration_a_database_of_a_newer_binary_is_refused_with_78_naming_both_versions_and_left_as_it_was` | 诊断当前支持版本仍期望 4。只改为 5；库版本 7、exit 78、逻辑 dump 不变断言保留。 |
| app `timeline_routes_filter_classify_f13_h13_and_enforce_errors` | 历史 frozen 事件缺不可变候选行，多出完整性诊断。补齐候选身份，既有事件列表/数量与错误断言保持。 |
| app `timeline_routes_generation_410_and_index_rebuilding_503` | 同类缺候选身份导致诊断改变水印。补齐身份，原 410/503、水印断言保持。 |
| app `s3_get_run_assembles_projection_ui_at_one_watermark` | 历史 COMPLETED/ACCEPTED 夹具未提供 frozen/round/result 事实，baseline 为 null。补齐事实及回填，原单 H 投影断言保持。 |
| app `s3_get_run_one_h_barrier_holds_same_watermark_across_concurrent_accept` | 同上；并保留原 CAS revision 与并发接受屏障。历史状态完成后经 writer Touch 提交规范 result，不绕过单 H 断言。 |
| app `the_status_bar_counts_the_attached_runs_events_and_the_top_bar_shows_the_baseline` | 工作台历史 baseline 夹具缺事实，追加 raw 事件后未回填。补齐并在最终事件后重建，原顶部 baseline 与 attached event count 断言保持。 |

首轮最终 app 全套还暴露三个 `m3t10_fixes::budget_sites::test_023_01_dc*` 失败（`after-app-fix1.log`）：新 wrapper 的字段级 `#[cfg(test)]` 使既有源码审计器报 `unbalanced test item`，负向 canary 因此未到达预期断言。只把 wrapper 的 release/test 数据与构造改为顶层 cfg 类型/impl，保持生产构建无观察器、原审计与 canary 不变；随后重新执行全部三组套件及证明集。

修复过程失败没有删除：`green-app-regression.log` 是 S3 revision 重置导致重复 result；`-fix1` 是历史并发夹具触发不相关的 StartRun 完成门禁；`-fix2` 是工作台最终 raw 事件后索引仍 rebuilding。三者是不同 fingerprint，分别修复后 `green-app-regression-fix3.log` 为 8 passed、exit 0。首轮 `clippy-touched-crates.log` 报既有原型 `expect()` 与两处 tuple type_complexity；改为显式错误和命名 row 类型，`clippy-touched-crates-fix2.log` strict all-targets 为 exit 0，未改 lint 门槛。

格式与静态命令的完整展开文件清单在 `rev2-commands.jsonl`：`rustfmt --edition 2024 --config skip_children=true <changed .rs>`、同参数 `rustfmt --check`，以及 `cargo clippy --locked -p hoh-core -p hoh-app -p hoh-client --all-targets -- -D warnings`，分别见 `format-changed-fix2.log`、`format-check-changed-fix2.log`、`clippy-touched-crates-fix2.log`（均 exit 0）。C5 百万库和外部 live 验收本轮 NOT_RUN，仍按 §8.2 在批准后的候选上执行。DRAFT 分支 bundle 结果另记 `rev2-bundle-final.log`，它不替代原型测试或独立验收。

---

## 7. 影响与不变内容

### 7.1 批准后受影响的分支、文件与测试

- **落地分支**：本 CR 批准并按 §8 在主线/目标分支完成锁定编辑与重锁后，M4-T02 实施在 `task/M4-T02-main` 跟进（关闭 `M4T02S3-101` 与 `M4T02S3-103`）。
- **核心库受影响文件（`crates/hoh-core/src/persistence/`，含实现与诊断测试）**：
  - `mod.rs`（`MIGRATIONS` 加入 `(5, include_str!(...005_ui_projection_read_paths.sql))`）
  - `query_sql.rs`、`query_sql/readers.rs`、`query_sql/identities.rs`、`query_sql/tests.rs`（SCAN 拒绝名单加上四张新表；allow list 精确加入 `super::ui_task::ui_task_in_counted`；`ui/baseline.rs` 整体纳入 SQL 绕过守卫）。`query_sql/counted.rs` 和 `pages.rs` 让测试观察生产 factory 实际返回语句的执行/编译计数，不另外发出测量 SQL
  - `ui.rs`（`status()` 的 `access_version == 5`；`classification` 增加 `seq` 并在 classify 成功后调用 `baseline::screen`）
  - `ui/baseline.rs`（新模块：`activity_current`、`screen`、`apply_change`）
  - `ui/stream.rs`（`selected` 与 `shape` 两份白名单，`Shape::IdList`）
  - `ui/backfill.rs`（两处 `classification` 传入 `seq`）
  - `ui/reducer.rs`（九个 Change；`resolve` 的身份检查；`apply_one` 委托。`classify` 的 Publication 臂不改）
  - `ui/audit.rs`（原两处快照 SQL `access_version=5`；测试 oracle 启用时在每次真实提交上逐 Run 比较：completed；权威 ACCEPTED 候选（至多一个）必须是前沿候选、前沿为 ACCEPTED 且 accepted_seq 等于该候选 `child_id(c,"accepted")` 事件的 seq（CR046-400）；前沿 ACCEPTED 而权威无 ACCEPTED 候选时拒绝，唯一例外是 Run 未 COMPLETED 且前沿候选的权威状态为 STALE（CR046-401，§3.2））、`ui/producers.rs`（真实 Store 序列、oracle 故障 canary 与例外断言；真实生产者等价测试调用 `debug_rebuild_ui_index`，与同文件其它重建证明一样带 `#[cfg(debug_assertions)]`）
  - `ui_projection.rs`（有界读取；H 必须等于 watermark；rebuilding 时不查事实）
  - `ui_task.rs`（`ui_task_in_counted` 改为 `pub(super)`，供读路径在 rebuilding 时跳过）
  - `recovery.rs`（新增对已取源事件的纯 `is_judgment_event` 判别，恢复事实名称与权威查询/写入仍归 recovery 所有）；baseline/stream 调用它，不修改既有恢复事实源码守卫
  - 测试模块用标准布局，不用 `#[path]` 或 `include!`（AC-062-05 的 `persistence_scan.py` check 3 拒绝二者，CR046-500）：`ui.rs` 写 `#[cfg(test)] mod cr046;`；`ui/cr046.rs` 只含 `#[cfg(test)] mod tests;` 与把 `tests::snapshot` 交给 `ui/producers.rs` 的再导出（`#[cfg(all(test, debug_assertions))]`，因为它唯一的模块外使用者是上面那个 debug-only 测试）；证明测试在 `ui/cr046/tests.rs`，模块是 `ui::cr046::tests`，原 `super::` 导入整体上移一级。既有源码守卫按文件名把 `tests.rs` 当作测试代码，`ui/cr046.rs` 不含 SQL 或字面量；attempt/event 写入守卫的断言与源码范围规则不改
  - `writer.rs` **不改** `inserted` 的参数
- **持久化扫描白名单**：`scripts/product/persistence-whitelist.json` 的 005 条目（§5.2）与 005 同一提交落地；缺它时 `persistence_scan.py` check 6 把 005 记为命中。
- **`crates/hoh-app/tests/workspace.rs`**：baseline 夹具的重建 helper 只循环 `Store::ui_backfill`，不调用 debug-only 的 `debug_rebuild_ui_index`。夹具的 raw 事件绕过写者，active 代停在 `max(seq)` 之前，`ui_backfill` 因此经生产重建路径换代；这样 dev 与 release 两种 profile 都能编译（`static.sh` 的 release clippy）。
- **客户端消费者**：`crates/hoh-client/src/tui/app.rs` 的 `App::baseline` 及顶部调用；先判断 `projection.ui.index_status.state`，rebuilding 显示“重建中”，ready 空 commit 显示“无”。`tui/tests.rs` 增加两态 TestBackend 断言；`tui.rs` 的输入历史消费者已有 rebuilding 跳过逻辑，保持。完整命令及逐命中处置见 §7.3。
- **`access_version` 与 4 比较或写成 4 的位点**（全箱核对后全部改为 5，除最后一条）：
  - `query_sql/identities.rs`：`ServingGeneration`、`GenerationAdvance`、`LiveGenerationAdvance`、`GenerationReady` 的 SQL；`GenerationCreate` 的 `VALUES(...,5,...)`；`ServingGeneration` 的 bound 文本。
  - `ui.rs` `status()`：`index_ready` 列并且 `access_version == 5`。
  - `ui/audit.rs` 原两处任务/尝试快照和新增 Run 权威 oracle 均以 `active=1 AND index_ready=1 AND access_version=5` 选择服务代。
  - 迁移 005 的 CHECK `(3,4,5)`、原地 `UPDATE` 和新建行的字面量 5。
  - **不改**：`ui_task/tests.rs` 里给非 active 代插入的 `access_version=4`。那是写入，不是比较；CHECK 仍接受 4。
- **受影响的既有测试（须同步更新）**：
  - `persistence/tests.rs`：打开库的版本是 5；重开时把 user_version 设成 6 应得到 SchemaTooNew（found 6，supported 5）。
  - `persistence/migration/tests.rs`：`004→005`；空库 `(1,5,0,0,1,1)`；失败的 005 回滚到 user_version 4（注入的坏语句放在 005 末尾，真实 runner 整段回滚）。
  - `crates/hoh-core/tests/delivery_public/mod.rs`：两处 `PRAGMA user_version` 从 4 改为 5（集成测试，不在 `--lib` 里）。
  - `crates/hoh-app/tests/db_faults.rs`：较新库仍是 7、仍须 exit 78 且库内容不变；诊断中的当前支持版本从 `(4)` 改为 `(5)`。
  - `crates/hoh-app/tests/ui_queries.rs`：两个 timeline 历史夹具补齐 frozen 事件引用的不可变候选身份，原过滤、数量、水印、410/503 断言保持。
  - `crates/hoh-app/tests/ui_queries/s3_projection_ui.rs` 与 `tests/workspace.rs`：baseline 历史夹具带上 frozen/round/result 源事实，既有 UI、同一 H、list_runs 和事件数断言保持。
  - AC-010-01 与任何 `INSERT` 了 `runs.state='COMPLETED'` 的夹具：必须同时插入写者会一起提交的 `run.result{state:"COMPLETED"}`，并且若该 Run 要成为 baseline，还要有 `candidate.accepted` 与一轮能把候选从 `FROZEN` 迁到 `VERIFYING` 的 `verification.round_opened`，然后重建索引。不能只改 `s3_projection_ui.rs`。

### 7.2 CR-003 D1 预授权核对与不变内容

- 不删除任何 REQ/AC 范围，不降低任何验收或性能门槛（AC-010-01..04、AC-064-01、C5、CR-044 1.5× 门槛均保持或更严）。
- 不修改 `contracts/sql/001..004`、`contracts/requirements.json`、`contracts/release-policy.json`、`tests/check-plan.json`，不修改任何权威表结构或权威真值定义。
- 符合 CR-003 D1 细化 CR 预授权范围（独立审查通过后由 CTO 批准并执行 relock）。

### 7.3 命令生成的位点清单（Revision 3）

工作目录是 scratch worktree 上最终的 rev3 原型（scratch 分支 HEAD `c93f87c9`，即 `rev3-prototype.patch` 应用到 `1fcc1e26` 后的树）；生成脚本 `rev3-inventory.py`，完整匹配文本在 `inventory-rev3-*.log`，汇总在 `inventory-rev3.json`。命中按 `rg` 的输出行数计，下面逐行给出处置；行号属于原型。Revision 3 相对 revision 2 的变化：新增 **path-include**（DC-CR046b item 2，CR046-500）与 **live-raw-sql**（CR046-501）两条命令；**fixture-placement** 改为带文件名搜 `ui.rs` 与 `ui/cr046.rs`（revision 2 的单文件 `rg` 不打印文件名，表里误把命中记成 `query_sql/tests.rs:13/14`）。其余 12 条命令与 revision 2 相同，命中数也相同（30/45/36/12/15/3/0/9/7/79/21/12），因为 rev3 没有改到这些文件的匹配行；行号以本表为准。源码分支本身只修订此 CR。

**versions**：`rg -n 'access_version|r.get::<_, i64>\(4\)\? == [345]' crates/hoh-core crates/hoh-app crates/hoh-client contracts/sql` — **30 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `contracts/sql/005_ui_projection_read_paths.sql:12` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:23` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:24` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:89` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:91` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:98` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:99` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/005_ui_projection_read_paths.sql:105` | 只在原型/§5.3 拟议 DDL：生成 v5，保留旧代复制、v4 转换条件与失活条件；批准后才落地。 |
| `contracts/sql/004_ui_query_identities.sql:3` | 历史受锁迁移保留 3/4；不编辑 001..004。 |
| `contracts/sql/004_ui_query_identities.sql:4` | 历史受锁迁移保留 3/4；不编辑 001..004。 |
| `contracts/sql/004_ui_query_identities.sql:104` | 历史受锁迁移保留 3/4；不编辑 001..004。 |
| `crates/hoh-core/src/persistence/ui.rs:371` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:45` | v5 空库/旧版本拒绝断言或非服务 v5 代夹具；错误消息中的 4 是待检出的旧值。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:66` | v5 空库/旧版本拒绝断言或非服务 v5 代夹具；错误消息中的 4 是待检出的旧值。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:67` | v5 空库/旧版本拒绝断言或非服务 v5 代夹具；错误消息中的 4 是待检出的旧值。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:70` | v5 空库/旧版本拒绝断言或非服务 v5 代夹具；错误消息中的 4 是待检出的旧值。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:1066` | v5 空库/旧版本拒绝断言或非服务 v5 代夹具；错误消息中的 4 是待检出的旧值。 |
| `crates/hoh-core/src/persistence/ui/audit.rs:47` | v5 oracle 查询：原两处任务/尝试快照，以及 Run 权威比较（completed、ACCEPTED、候选 id、accepted_seq）。 |
| `crates/hoh-core/src/persistence/ui/audit.rs:51` | v5 oracle 查询：原两处任务/尝试快照，以及 Run 权威比较（completed、ACCEPTED、候选 id、accepted_seq）。 |
| `crates/hoh-core/src/persistence/ui/audit.rs:101` | v5 oracle 查询：原两处任务/尝试快照，以及 Run 权威比较（completed、ACCEPTED、候选 id、accepted_seq）。 |
| `crates/hoh-core/src/persistence/ui_task/tests.rs:47` | 保留非 active 旧代夹具的版本 4；CHECK(3,4,5) 接受它，不用于 serving。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:50` | 迁移/空库回归期望 v5；保留升级前旧代核验。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:57` | 迁移/空库回归期望 v5；保留升级前旧代核验。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:87` | 迁移/空库回归期望 v5；保留升级前旧代核验。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:28` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:29` | 保留选择版本列；由 ui::status() 的显式 ==5 判断可服务性。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:37` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:38` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:39` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:42` | 生产 serving/建代/推进/ready 常量或列位置比较统一为 5；语句边界不放宽。 |

**shape-header**：`rg -n 'fn selected|fn shape|Shape::IdList|"(outcome|process|current|reason|superseded)"|header' crates/hoh-core/src/persistence/ui/stream.rs crates/hoh-core/src/persistence/ui/backfill.rs` — **45 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/ui/backfill.rs:32` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:199` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:225` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:226` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:236` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:351` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:434` | 保留 header 存储/恢复/传递链；validating 与 fixed 都把同一 header 交给 classification（含 seq）。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:13` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:59` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:88` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:111` | 其它生产者已有 reason 等选择规则，保持原义。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:119` | 其它生产者已有 reason 等选择规则，保持原义。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:120` | 其它生产者已有 reason 等选择规则，保持原义。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:123` | 其它生产者已有 reason 等选择规则，保持原义。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:125` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:126` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:127` | selected 保留 reason，shape 的标量白名单也保留 reason。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:128` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:129` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:134` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:147` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:148` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:151` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:190` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:196` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:223` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:226` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:706` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:711` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:712` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:720` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:730` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:731` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:755` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:803` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:810` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:816` | 保留 superseded 的 IdList/header 路径；直接 header 断言核对结构，不把被整行覆盖的状态步骤声称为可观察行为。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:820` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:824` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:826` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:827` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:828` | selected 与 shape 同时放行新标量；新增 header 往返及 live/backfill 回归。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:831` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:832` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:835` | 保留 parser 的白名单/标量/header 通路或原回归；新 header 测试也核对 checkpoint 两态。 |

**guard**：`rg -n 'fn connection_escapes|ui_task_in|ui_projection|ui_task.rs|allowed|allow|baseline.rs|cr046_maintenance' crates/hoh-core/src/persistence/query_sql/tests.rs` — **36 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/query_sql/tests.rs:249` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:256` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:265` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:266` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:268` | 新增 baseline 维护模块完整 SQL 绕过守卫；M9 的 raw prepare 被拒绝。守卫只覆盖 baseline.rs，`insert_live`/`index_base` 的既有 raw SQL 见 live-raw-sql 与 §6.1（CR046-501）。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:319` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:329` | 保留原 callee allow-list 项；新 counted 名字单独登记。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:330` | 新增精确 callee allow-list 项，修复 CR046-301；不放宽为任意函数。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:333` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:353` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:489` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:490` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:730` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:731` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:734` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:749` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:758` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:773` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:781` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:799` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:818` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:819` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:821` | 新增 baseline 维护模块完整 SQL 绕过守卫；M9 的 raw prepare 被拒绝。守卫只覆盖 baseline.rs，`insert_live`/`index_base` 的既有 raw SQL 见 live-raw-sql 与 §6.1（CR046-501）。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:832` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:834` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:837` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:847` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:887` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:888` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:895` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:896` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:899` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:901` | 保留既有连接追踪、callee 限制、传递模块/事务守卫或负向 canary；全套守卫回归。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:926` | 新增 baseline 维护模块完整 SQL 绕过守卫；M9 的 raw prepare 被拒绝。守卫只覆盖 baseline.rs，`insert_live`/`index_base` 的既有 raw SQL 见 live-raw-sql 与 §6.1（CR046-501）。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:928` | 新增 baseline 维护模块完整 SQL 绕过守卫；M9 的 raw prepare 被拒绝。守卫只覆盖 baseline.rs，`insert_live`/`index_base` 的既有 raw SQL 见 live-raw-sql 与 §6.1（CR046-501）。 |
| `crates/hoh-core/src/persistence/query_sql/tests.rs:947` | 新增 baseline 维护模块完整 SQL 绕过守卫；M9 的 raw prepare 被拒绝。守卫只覆盖 baseline.rs，`insert_live`/`index_base` 的既有 raw SQL 见 live-raw-sql 与 §6.1（CR046-501）。 |

**register**：`rg -n 'id: StmtId::(UiProjectBaselineAtH|UiRunBaselineUnsettledAtH|UiRunLastActivityAtH|ProjectBaselineRunGet|ProjectBaselineRunUpsert|ProjectBaselineHeadWinner|ProjectBaselineFactInsert|RunBaselineProcessFactInsert|RunLastActivityFactInsert|ImmutableRunProject|ImmutableCandidateMeta|ImmutableEvidenceCandidate)' crates/hoh-core/src/persistence/query_sql` — **12 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/query_sql/readers.rs:20` | `UiProjectBaselineAtH`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/readers.rs:21` | `UiRunBaselineUnsettledAtH`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/readers.rs:22` | `UiRunLastActivityAtH`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:45` | `ImmutableRunProject`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:46` | `ImmutableCandidateMeta`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:47` | `ImmutableEvidenceCandidate`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:48` | `ProjectBaselineRunGet`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:49` | `ProjectBaselineRunUpsert`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:50` | `ProjectBaselineHeadWinner`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:51` | `ProjectBaselineFactInsert`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:52` | `RunBaselineProcessFactInsert`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |
| `crates/hoh-core/src/persistence/query_sql/identities.rs:53` | `RunLastActivityFactInsert`：登记 SQL/身份键/返回上界见 §4.3 A/B；纳入完整 90 条 EXPLAIN 与引用完整性断言。 |

**consumer**：`rg -n 'baseline|index_status' crates/hoh-client/src/tui.rs crates/hoh-client/src/tui/app.rs` — **15 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-client/src/tui/app.rs:3` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1345` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1346` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1347` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1348` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1350` | 新增 rebuilding 优先判断，返回“重建中”；TestBackend 禁止出现 baseline 无。 |
| `crates/hoh-client/src/tui/app.rs:1354` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1357` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:1359` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:3360` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui/app.rs:3363` | 顶部 baseline 的同一函数/调用/说明；ready 空 commit 保持“无”，重建态由新增判断先返回。 |
| `crates/hoh-client/src/tui.rs:400` | 既有附着/list_runs 读取或 rebuilding 时跳过输入历史的消费规则，保持；顶部 baseline 的选择在 App::baseline。 |
| `crates/hoh-client/src/tui.rs:816` | 既有附着/list_runs 读取或 rebuilding 时跳过输入历史的消费规则，保持；顶部 baseline 的选择在 App::baseline。 |
| `crates/hoh-client/src/tui.rs:848` | 既有附着/list_runs 读取或 rebuilding 时跳过输入历史的消费规则，保持；顶部 baseline 的选择在 App::baseline。 |
| `crates/hoh-client/src/tui.rs:852` | 既有附着/list_runs 读取或 rebuilding 时跳过输入历史的消费规则，保持；顶部 baseline 的选择在 App::baseline。 |

**consumer-files**：`rg -l 'baseline|index_status' crates/hoh-client/src` — **3 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-client/src/tui.rs` | 生产消费者，已展开到 consumer 清单逐行核对。 |
| `crates/hoh-client/src/tui/app.rs` | 生产消费者，已展开到 consumer 清单逐行核对。 |
| `crates/hoh-client/src/tui/tests.rs` | 测试夹具与新增双态 TestBackend 断言；不属于生产消费者。 |

**retired**：`rg -n 'UiCompletedRuns|UiRunAcceptedCandidate|UiBaselineProcessesAtH|UiLastPublicActivityAtH' crates/hoh-core/src` — **0 行**，exit **1**。

无命中：四个退役 StmtId 已从生产源码移除，exit 1 是 `rg` 的无匹配语义。

**recovery-owner**：`rg -n 'candidate\.stale|is_judgment_event|CandidateStale' crates/hoh-core/src/persistence/recovery.rs crates/hoh-core/src/persistence/ui/baseline.rs crates/hoh-core/src/persistence/ui/stream.rs` — **9 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/ui/stream.rs:127` | 投影调用 recovery::is_judgment_event 或内部 Change；不另建恢复事实名称、查询或生产者。 |
| `crates/hoh-core/src/persistence/ui/stream.rs:819` | 既有或新增 parser 测试的输入字符串；位于 cfg(test) 内。 |
| `crates/hoh-core/src/persistence/ui/baseline.rs:91` | 投影调用 recovery::is_judgment_event 或内部 Change；不另建恢复事实名称、查询或生产者。 |
| `crates/hoh-core/src/persistence/ui/baseline.rs:95` | 投影调用 recovery::is_judgment_event 或内部 Change；不另建恢复事实名称、查询或生产者。 |
| `crates/hoh-core/src/persistence/ui/baseline.rs:183` | 投影调用 recovery::is_judgment_event 或内部 Change；不另建恢复事实名称、查询或生产者。 |
| `crates/hoh-core/src/persistence/ui/baseline.rs:251` | 投影调用 recovery::is_judgment_event 或内部 Change；不另建恢复事实名称、查询或生产者。 |
| `crates/hoh-core/src/persistence/recovery.rs:27` | 恢复事实的 wire kind 与判别仍由 recovery 模块持有；只暴露对已取源事件的纯判别，不提供查询/写入接口。 |
| `crates/hoh-core/src/persistence/recovery.rs:32` | 恢复事实的 wire kind 与判别仍由 recovery 模块持有；只暴露对已取源事件的纯判别，不提供查询/写入接口。 |
| `crates/hoh-core/src/persistence/recovery.rs:33` | 恢复事实的 wire kind 与判别仍由 recovery 模块持有；只暴露对已取源事件的纯判别，不提供查询/写入接口。 |

**fixture-placement**：`rg -n --with-filename 'mod cr046|mod tests|use tests::|#\[path' crates/hoh-core/src/persistence/ui.rs crates/hoh-core/src/persistence/ui/cr046.rs` — **4 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/ui/cr046.rs:4` | `ui/cr046.rs` 只含 `#[cfg(test)] mod tests;`（解析到既有 `ui/cr046/tests.rs`，其 `super::` 导入整体上移一级）与下一行的再导出，不含 SQL 或字面量。 |
| `crates/hoh-core/src/persistence/ui/cr046.rs:7` | 把 `ui::cr046::tests::snapshot` 以原路径 `ui::cr046::snapshot` 交给 `ui/producers.rs`，后者不改调用。 |
| `crates/hoh-core/src/persistence/ui.rs:13` | 标准声明（CR046-500）：`#[cfg(test)] mod cr046;` 解析到 `ui/cr046.rs`，不用 `#[path]`。 |
| `crates/hoh-core/src/persistence/ui.rs:340` | `ui.rs` 既有的内联/标准测试模块声明，未改。 |

**path-include**：`rg -n '#\[path|include!\(' crates/hoh-core/src/persistence` — **0 行**，exit **1**。

无命中（CR046-500）：rev3 原型的持久化模块不再有 `#[path]` 或 `include!`，exit 1 是 `rg` 的无匹配语义。同一模式在未改的 rev2 原型提交上（`git grep -n -E '#\[path|include!\(' 3069d197 -- crates/hoh-core/src/persistence`）命中 **1** 行：`crates/hoh-core/src/persistence/ui.rs:13:#[path = "ui/cr046/tests.rs"]`，处置为改成标准模块布局（见 fixture-placement）；`persistence_scan.py` 由 FAIL（`path-or-include`）变为 PASS（§6.3）。`include_str!` 不在本模式内，由 persistence_scan 的 check 4 与 check 6 另行约束。

**unchanged-source-guards**：`rg -n 'fn product_sources|name != "tests.rs"|n != "tests.rs"|the_recovery_facts_are_named_only|every_events_insert_is|kind_registry_source_guard_rejects|every_attempt_creating_path_goes' crates/hoh-core/src/persistence/admission/tests.rs crates/hoh-core/src/persistence/hold/tests.rs` — **7 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/hold/tests.rs:522` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/hold/tests.rs:537` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/hold/tests.rs:1086` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/hold/tests.rs:1355` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/hold/tests.rs:2748` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/admission/tests.rs:37` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |
| `crates/hoh-core/src/persistence/admission/tests.rs:101` | 既有生产源码范围/attempt/event/recovery 守卫保持原断言；pre-pr 的 workspace 步骤执行。 |

**schema-versions**：`rg -n 'user_version|SchemaTooNew|supports \([0-9]+\)|supported: [0-9]+|found: [0-9]+' crates/hoh-core crates/hoh-app crates/hoh-client` — **79 行**，exit **0**。

> 处置（CR046-600）：下表各行的处置恢复为 Revision 2 的逐组处置；命中行与命中数与 Revision 2 相同（round 4 Pi 重跑 15 条命令均一致）。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/tests/delivery_public/mod.rs:42` | 原型升级后公开集成测试的当前版本期望为 5。 |
| `crates/hoh-core/tests/delivery_public/mod.rs:583` | 原型升级后公开集成测试的当前版本期望为 5。 |
| `crates/hoh-app/tests/recovery/drafting.rs:442` | 刻意保留失败/旧版本夹具的版本 2；不是当前产品 schema 版本。 |
| `crates/hoh-app/tests/recovery/drafting.rs:458` | 刻意保留失败/旧版本夹具的版本 2；不是当前产品 schema 版本。 |
| `crates/hoh-app/tests/recovery/drafting.rs:473` | 刻意保留失败/旧版本夹具的版本 2；不是当前产品 schema 版本。 |
| `crates/hoh-app/tests/recovery/drafting.rs:476` | 刻意保留失败/旧版本夹具的版本 2；不是当前产品 schema 版本。 |
| `crates/hoh-core/src/clippy_canary.rs:30` | 刻意触发 lint 的 pragma canary，保留；不表示产品当前 schema。 |
| `crates/hoh-core/src/clippy_canary.rs:31` | 刻意触发 lint 的 pragma canary，保留；不表示产品当前 schema。 |
| `crates/hoh-core/src/clippy_canary.rs:32` | 刻意触发 lint 的 pragma canary，保留；不表示产品当前 schema。 |
| `crates/hoh-core/src/clippy_canary.rs:33` | 刻意触发 lint 的 pragma canary，保留；不表示产品当前 schema。 |
| `crates/hoh-core/src/clippy_canary.rs:34` | 刻意触发 lint 的 pragma canary，保留；不表示产品当前 schema。 |
| `crates/hoh-app/tests/service.rs:1002` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/src/host/mod.rs:339` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/install.rs:1621` | 模式误命中注释中的 found: 69；与 schema 版本无关，保留。 |
| `crates/hoh-app/tests/common/quiescent.rs:45` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/common/quiescent.rs:249` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/db_faults.rs:152` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/db_faults.rs:156` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/db_faults.rs:1213` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-app/tests/db_faults.rs:1222` | 更新错误消息的当前支持版本 4→5；较新库 7、退出码 78、库内容不变断言全部保留。 |
| `crates/hoh-core/src/persistence/tests.rs:109` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/tests.rs:156` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/tests.rs:158` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/tests.rs:159` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/tests.rs:160` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/tests.rs:176` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:183` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:194` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:200` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:223` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:260` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:276` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:280` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:285` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:289` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:293` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:308` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:332` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:341` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:350` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:2104` | 历史迁移、语法边界、回滚或旧版本升级场景；1/2/3/4/5 是该测试显式迁移链的版本，按原断言保留。 |
| `crates/hoh-core/src/persistence/tests.rs:2235` | 当前 schema 5；较新 schema 拒绝场景为 found 6 / supported 5。 |
| `crates/hoh-core/src/persistence/mod.rs:9` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:321` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:322` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:529` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:837` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:907` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:909` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:945` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:961` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:963` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:1006` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/mod.rs:1007` | 版本读取/错误传播/显式旧库或较新库夹具，保留既有语义；本轮全套实际执行并检查。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:66` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:67` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:68` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:114` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:162` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:272` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:273` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:274` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:283` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:292` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:305` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:306` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:319` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:464` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:485` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:486` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:487` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:501` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:540` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:585` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:587` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:621` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:622` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:623` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |
| `crates/hoh-core/src/persistence/migration/tests.rs:668` | 迁移 runner、错误类型或历史迁移夹具；当前目标 5，历史中间版本/失败回滚值按场景保留。 |

**counted-path**：`rg -n 'CountedStatement|Capture::start|counted::active|fn stmt|fn prepare|fn read_in_tx|fn ui_task_in_counted|classification\(' crates/hoh-core/src/persistence/query_sql.rs crates/hoh-core/src/persistence/query_sql/counted.rs crates/hoh-core/src/persistence/pages.rs crates/hoh-core/src/persistence/ui.rs crates/hoh-core/src/persistence/ui/backfill.rs crates/hoh-core/src/persistence/ui_projection.rs crates/hoh-core/src/persistence/ui_task.rs crates/hoh-core/src/persistence/ui/cr046/tests.rs` — **21 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:788` | 夹具 helper 或同 writer 事务内 warm/measured Capture 调用；不是另拼的维护 SELECT。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:831` | 夹具 helper 或同 writer 事务内 warm/measured Capture 调用；不是另拼的维护 SELECT。 |
| `crates/hoh-core/src/persistence/ui/cr046/tests.rs:1161` | 夹具 helper 或同 writer 事务内 warm/measured Capture 调用；不是另拼的维护 SELECT。 |
| `crates/hoh-core/src/persistence/ui_task.rs:84` | 读路径保留调用者事务与同一 H；counted helper 使投影和 task 共享实际 QueryStats，精确 callee 已登记。 |
| `crates/hoh-core/src/persistence/ui_projection.rs:58` | 读路径保留调用者事务与同一 H；counted helper 使投影和 task 共享实际 QueryStats，精确 callee 已登记。 |
| `crates/hoh-core/src/persistence/ui_projection.rs:77` | 读路径保留调用者事务与同一 H；counted helper 使投影和 task 共享实际 QueryStats，精确 callee 已登记。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:231` | classification 传递 seq，live 与 validating/fixed 共用 screen/resolve/apply；未改 inserted 参数。 |
| `crates/hoh-core/src/persistence/ui/backfill.rs:346` | classification 传递 seq，live 与 validating/fixed 共用 screen/resolve/apply；未改 inserted 参数。 |
| `crates/hoh-core/src/persistence/pages.rs:34` | 观察器活跃时不抢先 reset VM/fullscan/reprepare 计数；平常 QueryStats 的 reset 语义保持。 |
| `crates/hoh-core/src/persistence/ui.rs:666` | classification 传递 seq，live 与 validating/fixed 共用 screen/resolve/apply；未改 inserted 参数。 |
| `crates/hoh-core/src/persistence/ui.rs:701` | classification 传递 seq，live 与 validating/fixed 共用 screen/resolve/apply；未改 inserted 参数。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:10` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:14` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:19` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:25` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:33` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:39` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql/counted.rs:45` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql.rs:140` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql.rs:143` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |
| `crates/hoh-core/src/persistence/query_sql.rs:160` | 同一生产 query_sql::stmt factory 返回计数 wrapper；测试观察器绑定实际连接，执行/编译状态从该实际语句读取，不另发测量 SQL。 |

**budget-source-guards**：`rg -n 'fn sources|fn product|cfg\(test\)|test_023_01_dc_budget|test_023_01_dc4_consult|test_023_01_dc4_injected' crates/hoh-app/tests/m3t10_fixes/budget_sites.rs` — **12 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:3` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:115` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:136` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:304` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:314` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:346` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:347` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:349` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:353` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:357` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:426` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs:430` | 既有 M3 全源码审计与负向 canary 原样保留。计数 wrapper 是顶层 cfg(test) 类型/impl，避免审计器不支持的字段级条件项；不放宽解析或写者检查。 |

**live-raw-sql**：`rg -n '"(SELECT|INSERT|UPDATE|DELETE)' crates/hoh-core/src/persistence/ui.rs` — **19 行**，exit **0**。

| 命中 | 处置 |
|---|---|
| `crates/hoh-core/src/persistence/ui.rs:84` | `inserted` 的失败捕获路径：只在 `insert_live` 返回错误后执行，不在正常写侧路径；同样未登记，随 CR046-501 的 T02 后续项处理。 |
| `crates/hoh-core/src/persistence/ui.rs:110` | `insert_live`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:136` | `insert_live`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:180` | `iteration_bounds`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:195` | `index_base`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:202` | `index_base`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:214` | `index_base`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:234` | `index_base`：每条 live 事件的既有未登记 raw SQL（`1fcc1e26` 已有，补丁未改），**不在**写侧计数与 baseline 绕过守卫内（CR046-501）；T02 登记为 StmtId 或把守卫扩到这些函数。 |
| `crates/hoh-core/src/persistence/ui.rs:332` | `at`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:447` | `backfill`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:449` | `backfill`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:460` | `backfill`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:472` | `backfill`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:544` | `debug_rebuild`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:569` | `missing_boundary`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:578` | `complete_boundaries`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:588` | `complete_boundaries`：backfill/重建/边界控制路径，不在每事件 live 维护内；既有 SQL，CR-046 不改。 |
| `crates/hoh-core/src/persistence/ui.rs:722` | `diagnose`：只在诊断事件路径执行，不在写侧批次；既有未登记 raw SQL，随 CR046-501 的 T02 后续项处理。 |
| `crates/hoh-core/src/persistence/ui.rs:729` | `diagnose`：只在诊断事件路径执行，不在写侧批次；既有未登记 raw SQL，随 CR046-501 的 T02 后续项处理。 |

---

## 8. 批准后机械步骤与实施验证

### 8.1 批准与重锁步骤（仅批准后执行）

1. 将本文状态由 `DRAFT` 更新为 `APPROVED`，记录批准人与审查轮次。
2. 写入 `contracts/sql/005_ui_projection_read_paths.sql`（§5.3 精确全文），更新 `scripts/product/persistence-whitelist.json`，并按 §5.2 的改后原文修改 `contracts/openapi.json` 的两处 description。
3. 执行基线重锁与完整性校验：
   - `python3 tools/baseline.py relock --cr docs/cr/CR-046-m4t02-read-paths.md --add contracts/sql/005_ui_projection_read_paths.sql`
   - `bash scripts/check.sh --bundle`（须退出码 0）

### 8.2 M4-T02 实施与验收前验证清单

0. **验证集合是 CI 的全部（DC-CR046b item 1），再加冻结检查计划里 pre-pr 不跑的 `scripts/product/build.sh` 与 `scripts/product/recovery.sh`（CR046-601）**：实施候选在推 PR 之前于自己的 worktree 跑 `bash scripts/dev/pre-pr.sh` 到结束：shellcheck、bootstrap dry run、bundle（`CI=1`）、static（fmt、dev/release 与 tui-acceptance 的 clippy、clippy canary、cargo deny 的 licenses/bans/sources、`persistence_scan.py`、`machine_path_scan.py`、`spawn_scan.py`）、workspace 构建与全部测试、特权故障矩阵两步、deny、deployment。每一步记录 exit 码；任何 NOT_RUN 步骤写明原因，未全部运行时不算完成。§6.3 是 Revision 3 原型上的这张表。手列套件不能替代它：round 1–3 的 100、301、500 与 Revision 3 自己发现的 release clippy 失败都出在手列集合之外的既有检查上。
1. **红→绿 TDD**：先在同基线 export 原样应用上一版补丁，完整跑 core（含 integration）、app UI/index/getRun 与 guard、client 套件，保存所有失败；不得用名字过滤代替完整套件。再以 MA2、M9、M10 和 TestBackend 的实际红灯固定本轮回归。实施七轴 N/16N（16 对 256：已完成 Run、未完成 Run、基线进程、`current=0` 活动、失效候选、generation 数量、同 writer 事务内的真实事件维护调用）以及 §6.2 的等价、空库和 rebuilding 测试，在 `1fcc1e26` 上确认读路径按 §1 的比例变红（已完成 Run 10.52×、基线进程 8.08×、`current=0` 活动 4.04×；失效候选与 generation、写侧是本 CR 新增的轴，改造前没有对应索引），再合入 `005` 与 reducer/reader。阈值是 ratio ≤ 1.5 且 fullscan 为 0。不以草稿的 306 为期望值。
2. **CR-044 守卫**：完整调用链/连接 allow list、`cr046_rev2_maintenance_sql_bypass_guard`、`registered_query_plans_use_declared_identity_and_range_searches` 与 `s5_impl5_703`；M9 的新维护模块绕过必须被拒，M10 的每调用清缓存必须使热执行编译数非零。每条新增读取登记返回上界，七轴的 16N/N ≤1.5×，fullscan=0、warm compiled=0。写侧 `rev2_write_delta` 断言每个事件注册语句执行的**完整多重集**（§4.3-C 的 CR-046 预算加 §6.1 列出的既有 CR-044 路径），多一次常数成本语句也必须红（`m502-extra-headwinner`，CR046-502）。`inserted`/`insert_live`/`iteration_bounds`/`index_base` 的既有未登记 raw SQL 不在写侧计数与 baseline 绕过守卫内；T02 须把它们登记为 `StmtId` 或把绕过守卫扩到这些生产函数，并改正 `insert_live` 中“Production opens migration 004”的注释（CR046-501，§6.1）。位点清单必须从 §7.3 的命令重建，含 `rg -n '#\[path|include!\(' crates/hoh-core/src/persistence`（须 0 命中）。
3. **等价与迁移**：`persistence::ui`（含 producers）、`ui_task`、`evidence_page`、`input_page`、`timeline`、`persistence::tests`、`crates/hoh-app/tests/ui_queries`（含 `s3_projection_ui` 与 HTTP 200 rebuilding）。必需命名测试含 `cr046_rev2_non_current_candidate_events_are_noops`（C1 REJECTED、C2 frozen superseded=[]、C2 开轮、C1 recovery stale、C2 accepted、Run COMPLETED，MA2 必红）、规范 id/跨 Run/早结束/缺字段/缺启动的进程测试、数字与 bool current 持久化。必需命名测试 `cr046_rev3_unrecoverable_judgment_keeps_winner_and_accepted_seq`（CR046-400）：d 在 S 接受并 COMPLETED，e 在 U>S 接受并 COMPLETED，再 `candidate.stale{cd, evidence_unrecoverable}`；断言事实行不变、d 的 accepted_seq 仍等于 S、getRun 的 baseline 是 e、回填全列相等；重打 accepted_seq 的变异下必须红。`cr046_rev2_real_producer_baseline_accept_complete_invalid_equivalence` 必须走真实 Store 的冻结→开轮→接受→完成→INVALID；audit 在每次提交逐 Run 比较 completed，以及权威 ACCEPTED 候选与前沿的候选 id、accepted_seq（`child_id(c,"accepted")` 事件 seq），不能仅比同 reducer 的 live/backfill；“前沿 ACCEPTED、权威非 ACCEPTED”只在 Run 未 COMPLETED 且候选权威状态为 STALE 时放行（CR046-401），已 COMPLETED 的 Run 没有例外。rebuilding 必须序列化为保留的 `baseline={commit:null,source:null}` 与另外三个 null 字段；TestBackend 同测 ready/rebuilding，后者不得显示“无”。
4. **转入 M4 low 包与已接受的问题**：`index_ready &= indexed_through >= H` 没有测试（CR046-403，`1fcc1e26` 已有，不在本修订 diff 内）转 M4 low 包，由 T02 加一个 active ready 但 `indexed_through < H` 的读测试。rebuilding 时 TUI 对 `task=null` 显示 “task unknown”（CR046-503）由 lead 接受：这是如实的未知状态；DC item 4 只限 baseline；M4 不渲染 `run_baseline` 与 `last_activity`。
5. **C5 行数估算（不是 005 上的实测）与不变的阈值**。来源：`/home/ai/dev/hoh/.hoh-dev/evidence/m4t03-r0b/r0b-spike-summary.json` 的 `full`（100 Run、10 iteration、1_000_000 事件）和 `m4t03-r0` 工作树里 `r0b-study/structure40.json`（40 Run、`fixture_events=0`、watermark 25584，即每 Run 639.6 条结构事件）。C5 全量约 63,960 条结构事件，其余约 936,040 条是 `adapter.item`（`m4_fixture.rs` 的 `FILLER_KIND`）。`adapter.item` 不进入 `screen`，四张新表 0 行。

   夹具控制流（`m4_fixture.rs` 的 `build` / `start_run`）对结构事件的含义：

   | kind | 夹具怎么产生 | 100 Run 的行数上界 |
   |---|---|---|
   | `adapter.item` | 每个 attempt 结束时的填充，直到 watermark 到 1_000_000 | 四张新表 **0** 行 |
   | `candidate.frozen` | 每个 writer 迭代 `develop` 返回 `Verifying`，10 次/Run | 前沿 upsert ≤ 1,000 次；表基数 ≤ 100 行（每 Run 一行） |
   | `verification.round_opened` | writer 一轮 + qa + reviewer，约 30 次/Run（runs40 的 `schedule_round` 为 1201） | upsert ≤ 3,003 次；不新增前沿行 |
   | `candidate.accepted` | `reconcile_verification` 期望 `repair`，正常路径不接受 | 事实行 **0** |
   | `candidate.stale` | 下一轮冻结的 `superseded` 打在当前 id 上，每 Run ≤ 9 次 | 不新增行；当前行离开 ACCEPTED |
   | `evidence.recorded` INVALID | 夹具不把检查记成 INVALID | **0** |
   | `run.result` COMPLETED | 每 Run 的 `end` 一次 | upsert 100 次；无 ACCEPTED 时 winner 元组不变，事实行 **0** |
   | `run.baseline` | `record_baseline({})` 每 Run 一次 | **0**（`screen` 不处理这个 kind） |
   | `run.baseline_process` / `_ended` | 夹具不调用 `baseline_process_started` / `baseline_process_ended` | **0** |
   | `public.activity` / `public.usage` | 夹具不调用 public 记录器，也不设置 `public_end_gap` | **0**（若产品命令额外发出，每条一行，仍是 O(1) PK 插入） |

   因此 005 在这条 002 夹具上多出来的**存放行**是约 100 行前沿，加上既有的 `ui_event_index` 每事件一行（那是 CR-044 已有的，不是这四张表）。写放大估算是大约四千次前沿 upsert；这个次数估算不证明其延迟可忽略。C5 阈值不改：`fixture_build` ≤ 600s，`backfill` ≤ 600s，host ready ≤ 30s。C5 仍要在带 005 的候选上实跑；本表只是批准前的上界，避免把未测的行数写成预算。

---

## 9. 已关闭的问题

Q1–Q4 已由 lead 在 2026-11-29 选 Option A（`.hoh-dev/m4t02/cr046-lead-decisions.md`）。正文按该决定书写，这里不再把它们列成开放问题。

- **Q1 Option A**：H 上的 COMPLETED 只认 `run.result{state:"COMPLETED"}` 且 seq≤H。播种 `runs.state='COMPLETED'` 的夹具必须带上同一事件。
- **Q2 Option A**：排序 `accepted_seq DESC, run_id ASC`。命中当前候选的 frozen / stale / INVALID 按 `apply_transition` 回落；没有下一名 winner 时写显式全 NULL 事实。
- **Q3 Option A**：`last_activity` 只读 `current=1`。`current=0` 入库。M4T02S3-103 仍留给 T06。
- **Q4 Option A**：rebuilding 时不回退扫描。null 表示未知。OpenAPI 只改 §5.2 的两段描述。另外三条（CR046-003）：失活路径清单、有效 store 的可恢复窗口受一次全量 backfill/C5 约束；缺权威事实的完整性拒绝可持续未知，没有时间上界；客户端不得把 rebuilding 的 null 显示成“无”，且 baseline 对象仍保留（修订 2 的 CR046-303/304 细化）。

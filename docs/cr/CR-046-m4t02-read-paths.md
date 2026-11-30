# CR-046 · M4-T02 `getRun.projection.ui` 读取访问路径

ID：CR-046  
状态：DRAFT  
批准人：待定（CTO 依 CR-003 D1 预授权；本稿未批准、未重锁，分支不含 `contracts/` 锁定编辑）  
日期：2026-11-29  
绑定基线：
- 主分支起点：`main` `3fabfeddf9b8002afd6df90884d160537210dd45`（`contracts/requirements.json` SHA-256：`edec43ad8fca961ab97f0314b6d47b41182372b226a211931e1f1ba245c843d4`）
- 代码盘点与沙箱实证来源：`task/M4-T02-main` `1fcc1e26dc518ca52ae186026b701439d72ae839`（同 `contracts/requirements.json` SHA-256）

关联：REQ-010 / AC-010-01..04、REQ-064 / AC-064-01、M4-T02（S3/S4/S5/S6）、M4T02S3-101、M4T02S3-103、CR-028 §2/§2.2/C3/C5、CR-044 §3.1/§3.2/§5/§7（CR044-101、CR044-104、CR044-105）、ADR-031 决定 13、ADR-039 决定 8、ADR-041 §26–29。

> **状态声明**：本稿中所有测量、执行计划与语义验证均在独立沙箱副本上以 **自测（非验收）** 完成；沙箱副本已于实证后按登记路径删除。本 DRAFT 分支未修改 `contracts/`、未新增迁移文件、未运行 `tools/baseline.py relock`。

---

## 1. 背景与测量

M4-T02 Slice 3 独立审查（`s3-review-r1-pi-final.txt`）检出高严重度缺陷 **M4T02S3-101**：`crates/hoh-core/src/persistence/ui_projection.rs` 在组装 `getRun.projection.ui` 时对项目历史执行线性增长的读取，违反 CR-044 确立的有界访问路径不变量（每条读取语句须登记返回/扫描上界，整条读取在历史规模 N→16N 下 SQLite VM steps 增长 ≤1.5× 且零残余扫描）。此外审查同时提出 **M4T02S3-103**（关于 `UiLastPublicActivityAtH` 的 `current` 过滤语义与残余扫描）。

开发者在 `task/M4-T02-main`（`1fcc1e26`）上的首次复现（`s3-fix1-developer-final.txt` / `s3fix1-101-red.log`）仅在“COMPLETED Run 数量增长”单轴上已测得 `getRun.projection.ui` 内部查询从 N=16 的 777 VM steps 增长至 16N=256 的 10,617 VM steps（**13.66×**），遂按 CR-044 止损规则停下并升级为本 CR。

我们在 `task/M4-T02-main` HEAD（`1fcc1e26`）的独立沙箱副本上，对完整 `ui_projection::read_in_tx_counted`（含 `serving_at_counted` 与 `ui_task_in_counted`）进行了 **五轴** N=16 对 16N=256 的基线复测（日志：`.hoh-dev/self-tests/cr046/before-measure.log`；热执行，连接语句缓存已预热，`compiled_statements=0`）：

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
- **D2（退役 4 条无界读取，登记 3 条 O(1) 读取 + 9 条 O(1) 维护语句）**：从 `query_sql::REGISTER` 退役 `UiCompletedRuns`、`UiRunAcceptedCandidate`、`UiBaselineProcessesAtH`、`UiLastPublicActivityAtH`；新增 3 条受守卫读取语句 `UiProjectBaselineAtH`、`UiRunBaselineUnsettledAtH`、`UiRunLastActivityAtH`（均为单次主键/覆盖索引 `ORDER BY seq DESC LIMIT 1`），以及 9 条 reducer 维护语句（`ImmutableCandidateMeta`、`ImmutableEvidenceCandidate`、`ImmutableRunProject`、`ProjectBaselineRunGet`、`ProjectBaselineRunUpsert`、`ProjectBaselineHeadWinner`、`ProjectBaselineFactInsert`、`BaselineProcessFactInsert`、`LastActivityFactInsert`）。同时在 `BackfillSourceNext`/`BackfillSourceAt` 增加返回 `event_id` 列（无 payload 抽取），供 `run.baseline_process_ended` 校验规范事件 ID。登记表总数为 **90 条**（远低于 128 条连接缓存上限）。
- **D3（项目 baseline 严格按水印 H 从事件与不可变身份还原）**：`ui_project_baseline_runs` 与 `ui_project_baseline_facts` 仅由 `candidate.accepted`、`candidate.frozen`、`candidate.stale`、`evidence.recorded{outcome:"INVALID"}` 与 `run.result{state:"COMPLETED"}` 驱动，只连接不可变主键列（`candidates.run_id`、`candidates.git_commit`、`evidence.candidate_id`、`runs.project_id`），绝不读取可变的 `runs.state` 或 `candidates.state`。跨 COMPLETED Run 按 `accepted_seq DESC, run_id ASC` 取优（ADR-031 决定 13）；事后 `INVALID` 证据撤回该 Run 的候选时，自动回落至其余 COMPLETED Run 中 `accepted_seq` 次高者，若无则写入显式 `NULL` 事实行。
- **D4（基线进程计数不设静态 `LIMIT`）**：因 Pause/Restart 可在同一 Run 的 `baseline/commands` 之前多次重跑基线测试并产生任意多非幂等 nonce 进程，不在 `UiBaselineProcessesAtH` 上加截断 `LIMIT`，而是由 reducer 按有效 `run.baseline_process`（+1）与规范 `run.baseline_process_ended`（校验 `event_id == child_id(process, "ended")` 且对应启动事件在 `seq-1` 之前已有效索引，-1）维护单调/精确历史计数 `unsettled_count`，读取仅 1 次 `DESC LIMIT 1`。
- **D5（`last_activity` 消除残余 JSON 过滤并保留 `current ∈ {0,1}` 扩展能力）**：`ui_run_last_activity_facts` 将 `current ∈ {0,1}` 放入复合主键前缀 `(generation, run_id, current, seq)`，`UiRunLastActivityAtH` 按 `current = 1 AND seq <= H ORDER BY seq DESC LIMIT 1` 零残余过滤一次同时覆盖 `public.activity` 与 `public.usage`（读取语句由 2 次降为 1 次）。同时入库 `current = 0` 使后续任务（如 T06）如需查非 current 活动也无需再改 schema。
- **D6（与 CR044-104 对齐的 `rebuilding` 行为）**：`ui_projection::read_in_tx_counted` 先调用 `ui::serving_at_counted(conn, watermark, stats)` 检查是否存在覆盖 `H` 的 active/ready v5 代。若正在 `rebuilding`（例如首次 `002→005` 回填或一次性 `004→005` 升级回填；此后 v5→v5 重建期间仍保留健康 active v5 代继续服务），`getRun` 保持 HTTP 200，保留 `spec`、`input_states`（同 `H` 的 `InputStatePageRef`）、`team_revision` 与 `index_status={state:"rebuilding",generation:null,indexed_through:null}`，并将依赖 v5 索引的 `baseline`（`{commit:null,source:null}`）、`run_baseline`（`null`）、`last_activity`（`null`）、`task`（`null`）显式置空，绝不回退全历史扫描或读取可变表。
- **D7（确认 M4-T02 S4–S6 不新增持久化 SQL）**：经核对 `ADR-041` 与 `inventory-2026-11-27.md`，M4-T02 S4–S6 仅消费已有 API（`getRun`、CR-044 分页端点、`/v1/events`、`/v1/artifacts/{id}` 及既有 M2/M3 `/v1/runs/{id}/tasks`、`/v1/runs/{id}/issues`），无需新增数据库读路径。

---

## 3. 语义界定

本节逐项援引已锁定规格文本，明确 4 项读取语义；凡已锁定文本未唯一决断之处，均显式列为 §9 待确认问题，不静默猜测。

### 3.1 项目 baseline：H 时刻 COMPLETED，而非“此刻 runs.state”

- **依据**：
  - `docs/cr/CR-028-m4-detailed-spec.md:104`：“顶部 baseline 沿 ADR-031，取项目 COMPLETED Run 中最近 ACCEPTED 候选的 commit，没有则显示‘无’；M3 的 run.baseline 独立放 run_baseline 详情，不能替换顶部含义。**值来自同一 H**。”
  - `contracts/openapi.json:1386`（`UiBaseline.description`）：“ADR-031 project baseline: latest ACCEPTED candidate from a COMPLETED project Run, otherwise null. Never replaced by the current Run discovery baseline.”
  - `docs/adr/ADR-031.md:282`（决定 13）：“**项目的 baseline = 处于 COMPLETED 的 Run 中最近被接受的那个候选的 git 提交**——在项目的 COMPLETED Run 的 ACCEPTED 候选里取 `candidate.accepted` 事件（join.rs:371-377）seq 最大的一个，它的 `candidates.git_commit`……只认 COMPLETED 的 Run：未结束的 Run 的已接受候选还不是‘旧 baseline’。”
  - `docs/cr/CR-044-m4-query-access-paths.md:35,53`：所有读模型对任意水印 `H` 必须从不可变事实重建历史状态，删除 `H == current_max` 或直接读可变当前行的捷径。
- **生产者闭包核实**：
  - `RunState::Completed` 在全库中只经 `decide.rs` 状态迁移写入，且 `writer::commit`（`writer.rs:1636`）必在**同一提交事务**内追加 `run.result{state:"COMPLETED"}`。
  - 因此在任意水印 `H` 下，Run `R` 是否已 `COMPLETED` 等价于是否存在 `seq <= H` 的有效事件 `run.result{state:"COMPLETED"}`（`COMPLETED` 是终态，不可逆转）。
- **语义裁定**：项目 baseline 按事件驱动，仅在 `run.result{state:"COMPLETED"}` 到达时将 `R` 纳入候选竞争集合；不在读路径查询可变列 `runs.state`。若调用方在较早的 `H` 读取，即使 `R` 此刻已 `COMPLETED`，只要 `run.result{state:"COMPLETED"}` 的 `seq > H`，在 `H` 时刻仍不计入（待确认项见 §9 Q1）。

### 3.2 “最近 `candidate.accepted`”的跨 Run 排序与候选失效/撤回

- **依据**：
  - `docs/adr/ADR-031.md:282`：“在项目的 COMPLETED Run 的 ACCEPTED 候选里取 `candidate.accepted` 事件（join.rs:371-377）seq 最大的一个，它的 `candidates.git_commit`。”
- **生产者闭包核实**：
  1. `candidate.accepted` 仅在 `join.rs:377,387` 写入，payload 必含 `candidate_id`。
  2. 同一 Run 在任意时刻至多有 **1 个** `ACCEPTED` 候选：`candidates::freeze_in`（`candidates.rs:212-214,239`）在冻结新候选的同一事务内把该 Run 此前全部 `CURRENT`（含 `FROZEN|VERIFYING|ACCEPTED`）候选置 `STALE` 并追加 `candidate.frozen`。
  3. 候选还可能由 `recovery.rs:124` 的 `candidate.stale{candidate_id}` 置 `STALE`，或由 `evidence.rs:270` 的 `evidence.recorded{outcome:"INVALID", evidence_id}` 触发 `CandidateTransition::InvalidEvidence`（即使 Run 已 `COMPLETED`，`evidence.rs` 仍可通过 `Intent::Record` 以 `events.run_id = NULL` 补记历史证据）。
- **语义裁定**：
  - 跨 COMPLETED Run 排序键严格按 **`accepted_seq DESC, run_id ASC`**（同 `seq` 不可能跨两事件出现，`run_id ASC` 为确定性决胜键），即 ADR-031 原文的“取 `candidate.accepted` 事件 `seq` 最大的一个”（不以 `run.result` 的 `seq` 覆盖 `accepted_seq`）。
  - 同一 Run 上后来的 `candidate.frozen`、`candidate.stale` 或 `evidence.recorded{outcome:"INVALID"}` 若命中该 Run 当前的 `accepted candidate_id`，则清除该 Run 的候选并立即重算项目 winner：若存在其它 COMPLETED Run 的仍有效 `ACCEPTED` 候选，则回落至其中 `accepted_seq` 最大者；若全部失效，则写入一行四列全 `NULL` 的 `ui_project_baseline_facts` 事实行，保证 `H` 之后查询返回 `{commit:null, source:null}` 而历史 `H` 仍看到失效前的基线（待确认项见 §9 Q2）。

### 3.3 `run_baseline` 的未结束进程判定（`UiBaselineProcessesAtH` 无上界）

- **依据**：
  - `docs/adr/ADR-039.md:63`（决定 8 / M3N-102）：“`baseline_complete` 不再把‘没有 `run.baseline_tests`’当作完整：Run 有尚无结束记录的 `run.baseline_process` 时为 false；有 `run.baseline_tests` 时按其中各命令（`incomplete`、`timed_out`）判定……没有该事件时，若基线测试问题已提出（`question.asked`）或已答复 `run`，为 false……只有从未提问（没有检测到测试命令）的 Run 保持原样（true）。”
- **生产者闭包核实**：
  - `baseline::commands` 单轮返回至多 4 条命令，但 `host/discovery.rs:125-140` 与 `baseline.rs:316` 在 Run 暂停并重启后、尚未写出 `baseline/commands` 之前，会以新的 nonce 重新启动基线测试并写入新的 `run.baseline_process` 事件；因而单 Run 内 `run.baseline_process` 数量**理论上无静态常数上界**。
  - 结束事件由 `baseline.rs:362-388` 写入，固定使用规范事件 ID `event_id = child_id(process_id, "ended")`（受 `events.event_id UNIQUE` 约束，每个进程至多结束一次），payload 含 `"process": process_id`。
- **语义裁定**：不可对 `UiBaselineProcessesAtH` 加静态 `LIMIT`（截断后可能漏检靠前的未结束进程或已结束进程）。改由 reducer 在 `ui_run_baseline_process_facts` 维护精确历史计数 `unsettled_count`：有效 `run.baseline_process` 时 `unsettled_count = prev + 1`；`run.baseline_process_ended` 时先校验 `event_id == child_id(process, "ended")`、`SourceEventById(process)` 属于同 Run 且 `start_seq < seq`、`EffectiveEventAtH(g, process, "run.baseline_process", seq - 1)` 存在且 `prev >= 1`（否则按 CR044-105 记诊断、不变更计数），再写入 `unsettled_count = prev - 1`。读取时 `any_unsettled = (unsettled_count > 0)`，与原循环逐个查 `ended` 语义严格等价且恒为 O(1)。
  - 其余 3 次 `UiEventPayloadAtH`（`child_id(run,"baseline")`、`child_id(run,"baseline/commands")`、`child_id(run,"baseline_tests/question")`）均为唯一 `event_id` 主键点查，每次 `getRun` 最多执行 3 次（常数），保持不变。

### 3.4 `last_activity` 的 `current` 过滤与项目级补记事件（M4T02S3-103）

- **依据**：
  - `contracts/openapi.json:1488`（`UiProjection.last_activity`）：“Explicit committed public activity/usage with role/epoch/attempt/session and observed time. Alive alone means activity unknown; model summary is labelled analysis.”
  - `crates/hoh-core/src/persistence/public.rs:39-48`：写入 `public.activity` / `public.usage` 时根据“绑定 role_epoch 一致且 Attempt 仍为 `RUNNING`”设置 `payload.current: bool`；同时 `public.rs:307` 采用 `Intent::Record`，故 Run 停止后的迟到帧可能以 `events.run_id = NULL` 写入项目级事件。
  - `crates/hoh-core/src/persistence/ui_projection.rs:280-296` 与 `crates/hoh-app/tests/ui_queries/s3_projection_ui.rs`：现状要求 `events.run_id = ?1` 且 `json_extract(payload_json, '$.current') IS NOT 0`（即 `current` 为 `true` 或缺失/非 `false`/非 `0` 时纳入；`current == false` 或 `current == 0` 时排除）。
- **语义裁定**：
  - `ui_run_last_activity_facts(generation, run_id, current, seq)` 仅索引 `events.run_id IS NOT NULL` 的 `public.activity` 与 `public.usage`（`events.run_id IS NULL` 的迟到项目级帧静默跳过、不触发诊断），并按 `current = 0`（当 `payload.current === false` 或 `payload.current === 0`）或 `current = 1`（其余情形，完全等价于 SQLite `IS NOT 0`）写入主键前缀。
  - `UiRunLastActivityAtH` 默认查 `f.current = 1 AND f.seq <= ?3 ORDER BY f.seq DESC LIMIT 1`，既完全保持现有测试契约与 CR-028 §2.2 过滤旧 epoch 噪声的语义，又彻底消除了表行残余 `json_extract` 扫描（4.04× → 1.00×）。是否将 `last_activity` 改为也包含 `current = 0` 列为 §9 Q3。

### 3.5 `UiRunSpec` 与 `rebuilding` 状态说明

- **`UiRunSpec`（`runs JOIN specs`）**：`getRun` 在 `commands::run_projection` 内部开启单个读事务并取 `H = max_seq(tx)`，在该读快照中 `runs.spec_id` 即 `H` 时刻绑定的规格（快照隔离保证事务内不受并发写者影响，已有 `DebugUiProjectionReadBarrierGuard` 证明），且查询走 `runs` 主键 + `specs` 主键，恒为 O(1)。若未来对外暴露历史 `H < max_seq` 的 `getRun`，可无缝复用 CR-044 已登记的 `RunSpecAtH`（Q27）/ `RunSpecAfterH`（Q28）。
- **`rebuilding` 期间的 `getRun.projection.ui`**：CR-044 `CR044-104`（`docs/cr/CR-044-m4-query-access-paths.md:47`）规定在无可服务 generation 时 `getRun` 保持 HTTP 200，不回退全历史扫描。在 `005` 下，`baseline`、`run_baseline`、`last_activity` 与 `task` 均读取 v5 generation 事实表，故当 `serving.index_ready == false`（首次 `002→005` 回填或一次性 `004→005` 升级回填；此后 v5→v5 重建不失活旧 v5，故不触发 `rebuilding`）时，四项均显式返回空值（`baseline={commit:null,source:null}`、`run_baseline=null`、`last_activity=null`、`task=null`），`index_status` 返回 `{state:"rebuilding",generation:null,indexed_through:null}`（详见 §9 Q4）。

---

## 4. 完整语句盘点与登记表

### 4.1 现状全量盘点（`task/M4-T02-main` `1fcc1e26`）

#### A. `getRun` `projection.ui` 路径传递可达的全部 `StmtId`（共 **13 条**；**4 条随历史增长**，9 条有界）

调用链：`commands::run_projection`（`commands.rs:1015`）→ `ui_projection::read_in_tx_counted`（`ui_projection.rs:75`）→ `ui::serving_at_counted`（`ui.rs:401`）+ `ui_task::ui_task_in_counted`（`ui_task.rs:34`）+ `ui_task::task_phase`（`ui_task.rs:106`）。

| # | 位置 | `StmtId` | 身份键 | 使用索引 | 触碰行数 / 步数上界 | 是否随历史增长 | CR-046 处置 |
|---:|---|---|---|---|---|---|---|
| 1 | `ui_projection.rs:139` | `UiRunSpec` | `run_id`, `spec_id` | `sqlite_autoindex_runs_1`, `sqlite_autoindex_specs_1` | ≤1 行（2 次 PK 查找） | 否（O(1)） | 保留 |
| 2 | `ui_projection.rs:155` | `UiCompletedRuns` | `project_id`, `state='COMPLETED'` | `runs_project_state` | 项目全部 COMPLETED Run（**无 LIMIT**） | **是（O(N_completed)）** | **退役**，由 `UiProjectBaselineAtH` 替代 |
| 3 | `ui_projection.rs:169` | `UiRunAcceptedCandidate` | `run_id`, `kind='candidate.accepted'`, `seq<=H`, `c.state='ACCEPTED'` | `events_run_kind`, `sqlite_autoindex_candidates_1` | 每次调用扫该 Run 候选直到 `c.state='ACCEPTED'`，且外层循环 **N+1 调用** | **是（O(N_completed) + 残余 `c.state` 过滤）** | **退役**，由 `UiProjectBaselineAtH` 替代 |
| 4 | `ui_projection.rs:202,223,243,262` | `UiEventPayloadAtH` | `event_id`, `seq<=H` | `sqlite_autoindex_events_1` | 单次 ≤1 行；但 `:243` 在 `UiBaselineProcessesAtH` 循环中被 **N+1 调用** | 自身 O(1)；因 #5 导致总调用 **O(N_proc)** | 保留（移除 `:243` 循环后固定 ≤3 次/请求） |
| 5 | `ui_projection.rs:230` | `UiBaselineProcessesAtH` | `run_id`, `kind='run.baseline_process'`, `seq<=H` | `events_run_kind` | 该 Run 全部基线进程事件（**无 LIMIT**） | **是（O(N_proc)）** | **退役**，由 `UiRunBaselineUnsettledAtH` 替代 |
| 6 | `ui_projection.rs:284` | `UiLastPublicActivityAtH` | `run_id`, `kind`, `seq<=H` + 残余 `json_extract($.current)` | `events_run_kind` | 遍历所有尾部 `current=0` 的 `public.activity`/`public.usage` 行（2 次调用） | **是（O(N_stale_act) 残余过滤）** | **退役**，由 `UiRunLastActivityAtH` 替代 |
| 7 | `ui.rs:411`（经 `serving_at_counted`） | `Watermark` | `events.rowid` | `INTEGER PRIMARY KEY` | 1 行（`DESC LIMIT 1`） | 否（O(1)） | 保留 |
| 8 | `ui.rs:384`（经 `status_counted`） | `ServingGeneration` | `active=1`（partial unique） | `ui_one_active_generation` | ≤1 行 | 否（O(1)） | 保留（`access_version=4`→`5`） |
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

改造后，`getRun.projection.ui` 路径共 **12 条 `StmtId`**（退役 4 条、新增 3 条），**0 条随历史增长**；整库 `query_sql::REGISTER` 共 **90 条 `StmtId`**（原有 82 条 - 4 条 + 3 条 reader + 9 条 maintenance = 90 条），其中 `guarded_distinct = 55`。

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
| `ProjectBaselineRunGet`（新增） | `SELECT completed,candidate_id,git_commit,accepted_seq FROM ui_project_baseline_runs WHERE generation=?1 AND run_id=?2` | `sqlite_autoindex_ui_project_baseline_runs_1` | `generation`, `run_id`；≤1 行（仅 writer/backfill） | `SEARCH ui_project_baseline_runs USING INDEX sqlite_autoindex_ui_project_baseline_runs_1 (generation=? AND run_id=?)` |
| `ProjectBaselineRunUpsert`（新增） | `INSERT INTO ui_project_baseline_runs(generation,project_id,run_id,completed,candidate_id,git_commit,accepted_seq) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(generation,run_id) DO UPDATE SET completed=excluded.completed,candidate_id=excluded.candidate_id,git_commit=excluded.git_commit,accepted_seq=excluded.accepted_seq;` | PK upsert | 1 行写（仅 writer/backfill） | N/A（写语句） |
| `ProjectBaselineHeadWinner`（新增） | `SELECT run_id,candidate_id,git_commit,accepted_seq FROM ui_project_baseline_runs INDEXED BY ui_project_baseline_rank WHERE generation=?1 AND project_id=?2 AND completed=1 AND accepted_seq IS NOT NULL ORDER BY accepted_seq DESC,run_id ASC LIMIT 1` | `ui_project_baseline_rank` | `generation`, `project_id`, `completed=1`, `accepted_seq>?`；≤1 行（仅 writer/backfill） | `SEARCH ui_project_baseline_runs USING INDEX ui_project_baseline_rank (generation=? AND project_id=? AND completed=? AND accepted_seq>?)` |
| `ProjectBaselineFactInsert`（新增） | `INSERT INTO ui_project_baseline_facts(generation,project_id,seq,run_id,candidate_id,git_commit,accepted_seq) VALUES(?1,?2,?3,?4,?5,?6,?7);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `BaselineProcessFactInsert`（新增） | `INSERT INTO ui_run_baseline_process_facts(generation,run_id,seq,unsettled_count) VALUES(?1,?2,?3,?4);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `LastActivityFactInsert`（新增） | `INSERT INTO ui_run_last_activity_facts(generation,run_id,current,seq) VALUES(?1,?2,?3,?4);` | PK insert | 1 行写（普通 `INSERT` 拒重复） | N/A（写语句） |
| `BackfillSourceNext`（更新） | `SELECT seq,run_id,kind,event_id FROM events WHERE seq>?1 AND seq<=?2 ORDER BY seq LIMIT 1` | `INTEGER PRIMARY KEY` | `through < seq <= max`；≤1 行（不读 payload） | `SEARCH events USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)` |
| `BackfillSourceAt`（更新） | `SELECT seq,run_id,kind,event_id FROM events WHERE seq=?1` | `INTEGER PRIMARY KEY` | 1 行（不读 payload） | `SEARCH events USING INTEGER PRIMARY KEY (rowid=?)` |

> `GenerationCreate`、`GenerationAdvance`、`LiveGenerationAdvance`、`GenerationReady` 四条控制语句的 `access_version` 常量同步从 `4` 升为 `5`，索引与执行计划完全不变。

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
| **Option 2（选定方案：`005_ui_projection_read_paths.sql` 仅建空派生表 + `ui_index_generations` 升 `access_version=5` + 复用现有 backfill）** | 是（最小可重建 005） | 一次性根治全部 3 个增长轴 + 历史 H 语义 + `current` 残余过滤 | **选定**：(1) 迁移事务只建 4 张空表 + 重建仅数行的 `ui_index_generations`，**不扫描 `events`/`ui_event_index` 或任何权威表**（实测 DDL 耗时 ~54–69 ms）；(2) 全五轴 N→16N 均达到 **1.00×**（306→306 VM steps，16→16 语句，comp=0，fullscan=0）；(3) 完全复用 CR-044 既有的 `backfill` 分批机制、子批预算、CAS 激活与 live/backfill 共享 reducer。 |

### 5.2 拟议锁定编辑清单（批准后落地；本 DRAFT 分支未编辑）

| 文件 | 变更类型 | 变更前 | 变更后 |
|---|---|---|---|
| `contracts/sql/005_ui_projection_read_paths.sql` | 新增（受锁） | 不存在 | 见 §5.3 完整 DDL；`PRAGMA user_version = 5`、`schema_migrations` 版本 5 |
| `scripts/product/persistence-whitelist.json` | 增项（受锁/白名单） | 含 `001`..`004` | 新增 `"contracts/sql/005_ui_projection_read_paths.sql": "CR-046: rebuildable generation-scoped access paths for getRun.projection.ui; embedded only by Persistence MIGRATIONS."` |
| `contracts/baseline-lock.json` | 重锁（批准时执行） | 锁定 001..004 | 批准后按 CR-003 D1 执行 `tools/baseline.py relock --cr CR-046 --add contracts/sql/005_ui_projection_read_paths.sql`（若 Q4 更新了 `openapi.json` 描述亦同批重锁） |
| `contracts/openapi.json`（可选，视 §9 Q4） | 仅文档描述微调（不改 schema 结构/字段/必填项） | `UiProjection.index_status.description` 仅提及 `task null` | 补充说明 `rebuilding` 期间依赖索引的 `baseline`/`run_baseline`/`last_activity`/`task` 均为空值、`getRun` 保持 HTTP 200 |

> 既有 `contracts/sql/001..004`、`contracts/requirements.json`、`contracts/release-policy.json`、`tests/check-plan.json` 均**不做任何修改**。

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

-- Writer/backfill frontier for project baseline; read routes never query this table.
CREATE TABLE ui_project_baseline_runs(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    project_id TEXT NOT NULL REFERENCES projects(project_id),
    run_id TEXT NOT NULL REFERENCES runs(run_id),
    completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1)),
    candidate_id TEXT REFERENCES candidates(candidate_id),
    git_commit TEXT CHECK(git_commit IS NULL OR length(git_commit) IN (40,64)),
    accepted_seq INTEGER REFERENCES events(seq),
    PRIMARY KEY(generation,run_id),
    CHECK((candidate_id IS NULL AND git_commit IS NULL AND accepted_seq IS NULL)
       OR (candidate_id IS NOT NULL AND git_commit IS NOT NULL AND accepted_seq IS NOT NULL))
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

-- Historical public.activity / public.usage index partitioned by payload.current (0 or 1).
CREATE TABLE ui_run_last_activity_facts(
    generation INTEGER NOT NULL REFERENCES ui_index_generations(generation),
    run_id TEXT NOT NULL REFERENCES runs(run_id),
    current INTEGER NOT NULL CHECK(current IN (0,1)),
    seq INTEGER NOT NULL REFERENCES events(seq),
    PRIMARY KEY(generation,run_id,current,seq)
);

-- Upgrade an untouched v4 generation (fresh empty DB or 002->005 before backfill) in place;
-- otherwise deactivate any populated v4 generation and open a building v5 generation.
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
   - **Live 路径**：`writer::insert_event`（`writer.rs:2021`）在写事件所在的同一 `BEGIN IMMEDIATE` 事务内调用 `ui::inserted(tx, seq, &event.event_id, run_id, kind_wire, &payload)`。仅当存在 `active=1 AND index_ready=1 AND access_version=5` 的代时，调用共享 reducer（`classify` → `resolve` → `apply`）同步写入上述 4 张表，随后经 `LiveGenerationAdvance` 推进 `indexed_through`。若尚无 ready v5 代（building 中），按 CR044-101 规则只保留权威事件，由后续 backfill 顺序消费。
   - **Backfill 路径**：`ui::backfill` 在独立写者事务内按 `seq` 升序逐事件经 `stream::Parser` 提取固定标量字段（新增选中 `evidence.recorded.outcome`、`run.baseline_process_ended.process`、`public.activity|public.usage.current`；`candidate_id` 与 `run.result.state` 原已选中），在 `fixed` 阶段复用**完全相同的** `classification` → `reducer::apply_one`，与 live 逐行等价。
2. **回填与升级规则**：
   - **全新空库 / `002→005`（如 CR-042 百万库升级）**：`004` 刚创建的 untouched generation 1（`indexed_through=0 AND pending_seq IS NULL`）在 `005` 内原地升级为 `access_version=5`，不浪费代号，后续仅需**单遍** backfill 填满所有 v4+v5 表。
   - **已有数据的 `004→005` 升级**：`005` 失活旧 v4 generation 并插入新的 building v5 generation（`index_ready=0, active=0`），随后由单 writer 异步分批（每批 ≤500 行写入 / ≤1 MiB 输入+携带字节）回填并在最后消费事务内经 `GenerationDeactivate` + `GenerationReady` 原子激活。
   - **v5→v5 后续重建**：沿用 CR-044 规则，重建期间保留健康 active v5 代继续服务，完成全部回填后再原子切换。
   - **删除重建等价性**：4 张新表均为纯派生、generation-scoped 表，可随时随新 generation 从 `events` + 不可变元数据完整重建，不含任何权威真值。
3. **写路径与存储开销**：
   - 每条相关源事件新增写操作均为 O(1)：`candidate.accepted`/`candidate.frozen`/`candidate.stale`/`evidence.recorded{INVALID}`/`run.result{COMPLETED}` 至多 1 次 `ProjectBaselineRunUpsert` +（仅当项目 winner 确实变化时）1 次 `ProjectBaselineFactInsert`；`run.baseline_process*` 恰 1 次 `BaselineProcessFactInsert`；`public.activity`/`public.usage` 恰 1 次 `LastActivityFactInsert`。无关事件（如 `adapter.item`、`public.message` 等高频事件）**0 额外查询、0 额外写入**。
   - 迁移 DDL 在沙箱已填充 v4 库上实测耗时 **53.7–69.1 ms**（`53683 us` / `69054 us`，日志：`after-proof.log` / `after-proof-green.log`），与库中事件总量无关。

---

## 6. 代码实证与 N vs 16N 测量（自测，非验收）

本设计在落稿前已于独立沙箱副本（由 `git archive 1fcc1e26` 解出至临时目录、独立 `CARGO_TARGET_DIR`，验证后已按登记路径删除）完成全量编码与测试。以下全部数据均来自真实执行日志，明确标注为 **自测，非验收**。

### 6.1 五轴 N=16 对 16N=256 前后对照（热执行，`compiled_statements=0`，`fullscan_steps=0`）

| 测试轴 | 改造前 N=16 VM（语句） | 改造前 16N=256 VM（语句） | 改造前 16N/N | 改造后 N=16 VM（语句） | 改造后 16N=256 VM（语句） | 改造后 16N/N | 16N 降幅 |
|---|---:|---:|---:|---:|---:|---:|---:|
| `completed_runs` | 1,034（35） | 10,874（275） | 10.52×（7.86×） | **306（16）** | **306（16）** | **1.00×（1.00×）** | -97.2% |
| `non_completed_runs` | 378（19） | 378（19） | 1.00×（1.00×） | **306（16）** | **306（16）** | **1.00×（1.00×）** | -19.0% |
| `baseline_processes` | 678（34） | 5,478（274） | 8.08×（8.06×） | **306（16）** | **306（16）** | **1.00×（1.00×）** | -94.4% |
| `stale_public_activity` | 474（19） | 1,914（19） | 4.04×（1.00×） | **306（16）** | **306（16）** | **1.00×（1.00×）** | -84.0% |
| `combined_all` | 1,430（50） | 17,510（530） | 12.24×（10.60×） | **306（16）** | **306（16）** | **1.00×（1.00×）** | **-98.3%**（57.2× 提速） |

> 16 条语句构成：`UiRunSpec`(1) + `Watermark`(1) + `ServingGeneration`(1) + `UiProjectBaselineAtH`(1) + `UiEventPayloadAtH`(3：`baseline`、`baseline/commands`、`baseline_tests/question` 或其中 2 条) + `UiRunBaselineUnsettledAtH`(1) + `UiRunLastActivityAtH`(1) + `ui_task_in_counted`(7：`Watermark` + `ServingGeneration` + `TaskWinnerAtH` + `TaskStateAtH` + `ImmutableTaskMeta` + `TaskWorkOf` + `TaskRework`；其中 `baseline/commands` 存在时省略 `baseline_tests/question`，恰为 16 条)。所有 5 轴均满足 `compiled_statements == 0`、`fullscan_steps == 0`、`ratio <= 1.5×`。

### 6.2 CR-044 注册/计划守卫与回归测试结果

沙箱命令（完整日志：`.hoh-dev/self-tests/cr046/after-proof-green.log`，退出码 `0`）：
```text
cargo test --locked -p hoh-core --lib -- \
  query_sql ui_projection persistence::ui::tests persistence::ui::stream::tests \
  persistence::ui::reducer::tests persistence::ui_task::tests \
  persistence::tests::reopening_keeps_the_schema \
  persistence::ui::producers::test_064_01_cr044_round_publication_and_verifier_end_equivalence \
  --nocapture
```
结果：**61 passed; 0 failed; 1 ignored**（`cr044_cost_100k_events_through_the_production_store` 为显式 release 长跑项）；0 编译告警。关键验证点：
- `S5D_REGISTER`：`registered=90 production_referenced=90 guarded_distinct=55`（所有 90 条 `StmtId` 均有生产引用、全部通过 `qpsg=false` 与 `qpsg=true` 精确 plan 断言、无 `SCAN`、无 `TEMP B-TREE`、无未登记 `Connection` 逃逸）。
- 语义与边界：`cr046_after_semantics_rebuilding_and_live_backfill_equivalence` 逐项验证：跨 Run 乱序完成、历史 `H` 早于完成时刻、`events.run_id=NULL` 迟到 `INVALID` 证据触发回落及全部失效显式 `NULL`、基线进程 `0→1→2→1→0` 历史计数、`public.activity`/`public.usage` 的 `current=true/false/缺失/NULL run`、`rebuilding` 返回空值且 0 fullscan、4 张新表 live 与 `debug_rebuild` 逐行完全一致、以及已填充 v4 库执行 `004→005` 迁移后回填就绪。
- 真实 `Store` 生产者：`persistence::ui::producers::test_064_01_cr044_round_publication_and_verifier_end_equivalence` 在 `audit::Enabled` 下通过。

---

## 7. 影响与不变内容

### 7.1 批准后受影响的分支、文件与测试

- **落地分支**：本 CR 批准并按 §8 在主线/目标分支完成锁定编辑与重锁后，M4-T02 实施在 `task/M4-T02-main` 跟进（关闭 `M4T02S3-101` 与 `M4T02S3-103`）。
- **生产代码受影响文件（`crates/hoh-core/src/persistence/`）**：
  - `mod.rs`（`MIGRATIONS` 加入 `(5, include_str!("../../../../contracts/sql/005_ui_projection_read_paths.sql"))`）
  - `query_sql.rs`、`query_sql/readers.rs`、`query_sql/identities.rs`、`query_sql/tests.rs`
  - `ui.rs`、`ui/stream.rs`、`ui/backfill.rs`、`ui/reducer.rs`、`writer.rs`（`:2021` 传递 `&event.event_id`）
  - `ui_projection.rs`
- **受影响的既有测试（须同步更新）**：
  - `crates/hoh-core/src/persistence/tests.rs`：`applied == 5`、`user_version == 5`（旧版本拒绝测试随之测试 6）。
  - `crates/hoh-core/src/persistence/ui/audit.rs`、`ui_task/tests.rs`：`access_version == 5`；`ui/tests.rs`、`ui_task/tests.rs`、`evidence_page/tests.rs` 测试辅助调用 `ui::inserted` 补传 `event_id`。
  - `crates/hoh-app/tests/ui_queries/s3_projection_ui.rs`：现有直接向 `runs` 表播种 `state='COMPLETED'` 但未写 `run.result{state:"COMPLETED"}` 的合成夹具，须按 §3.1 补写 `run.result{state:"COMPLETED"}`（以匹配真实生产提交语义）。

### 7.2 CR-003 D1 预授权核对与不变内容

- 不删除任何 REQ/AC 范围，不降低任何验收或性能门槛（AC-010-01..04、AC-064-01、C5、CR-044 1.5× 门槛均保持或更严）。
- 不修改 `contracts/sql/001..004`、`contracts/requirements.json`、`contracts/release-policy.json`、`tests/check-plan.json`，不修改任何权威表结构或权威真值定义。
- 符合 CR-003 D1 细化 CR 预授权范围（独立审查通过后由 CTO 批准并执行 relock）。

---

## 8. 批准后机械步骤与实施验证

### 8.1 批准与重锁步骤（仅批准后执行）

1. 将本文状态由 `DRAFT` 更新为 `APPROVED`，记录批准人与审查轮次。
2. 写入 `contracts/sql/005_ui_projection_read_paths.sql`（§5.3 精确全文）并更新 `scripts/product/persistence-whitelist.json`（及若 Q4 批准，微调 `contracts/openapi.json` 描述）。
3. 执行基线重锁与完整性校验：
   - `python3 tools/baseline.py relock --cr CR-046 --add contracts/sql/005_ui_projection_read_paths.sql`
   - `bash scripts/check.sh --bundle`（须退出码 0）

### 8.2 M4-T02 实施与验收前验证清单

1. **红→绿 TDD**：先在 `ui_projection.rs` 写入五轴 N/16N（16 vs 256）测试、历史 `H` 与乱序完成/迟到 `INVALID` 语义测试，确认改造前按预期红灯（10.52× / 8.08× / 4.04× / 12.24×），再合入 `005` 与 reducer/reader 改造使之全绿。
2. **CR-044 守卫全套**：运行 `query_sql::tests`（含 `qpsg=false/true` plan assertion、completeness、connection escape guard），确认 0 未登记语句、0 `SCAN`、0 `TEMP B-TREE`、0 残余过滤。
3. **全量等价与迁移回归**：运行 `persistence::ui::`（含 `producers` 全部真实 Store 等价性测试）、`persistence::ui_task::`、`persistence::evidence_page::`、`persistence::input_page::`、`persistence::timeline::`、`persistence::tests::`、`crates/hoh-app/tests/ui_queries/`（含 `s3_projection_ui` 与 HTTP 200 `rebuilding` 回归）。
4. **C5 性能回归**：按 CR-028 C5 / CR-044 要求在 release 模式复测 `002→005` 百万库迁移与回填时延，确认 `kill→reconcile` 与 `host ready ≤ 30s`、`backfill ≤ 600s` 不退化。

---

## 9. 待 Lead / CTO 确认的问题

以下 4 项在现有锁定文本中存在可进一步钉死的细节边界，请审阅确认：

### Q1. 项目 baseline 是否严格按水印 `H` 的 `run.result{state:"COMPLETED"}` 事件驱动？

- **背景**：现状 `UiCompletedRuns` 直接查可变列 `runs.state = 'COMPLETED'`，导致在较早水印 `H` 查询时泄漏未来完成态；同时 `s3_projection_ui.rs` 中有合成夹具仅 `INSERT INTO runs(..., state='COMPLETED')` 而未插入 `run.result{state:"COMPLETED"}`。
- **选项**：
  - **Option A（推荐）**：严格事件驱动——仅以 `seq <= H` 的 `run.result{state:"COMPLETED"}` 认定 Run 在 `H` 已完成，从根上满足 CR-028 C3 / CR-044 单一水印 H 规则；同步更新 `s3_projection_ui.rs` 合成夹具补发 `run.result{state:"COMPLETED"}`（与真实 `writer::commit` 行为一致）。
  - **Option B**：在 `getRun` 读取时额外回退检查 `runs.state = 'COMPLETED'`。这会破坏“历史 H 不借用后来可变状态”的不变量，且需要维护跨表可变连接。
- **推荐**：**Option A**。

### Q2. 跨 COMPLETED Run 的“最近 `candidate.accepted`”排序键及事后 `INVALID` 证据撤回规则？

- **背景**：ADR-031 决定 13 明确规定按 `candidate.accepted` 的 `seq` 最大者取优，但未显式写出两个边界：(1) 若 R1 先 `candidate.accepted`、R2 后 `candidate.accepted`，但 R2 先 `COMPLETED`、R1 后 `COMPLETED`，是否仍以 `accepted_seq` 更大的 R2 为准？(2) 若已 `COMPLETED` 的 R2 其候选在事后通过 `Intent::Record` 补记了 `evidence.recorded{outcome:"INVALID"}`，项目 baseline 应回落至上一个仍有效的 COMPLETED Run（R1），还是直接置 `null`？
- **选项**：
  - **Option A（推荐）**：按 **`accepted_seq DESC, run_id ASC`** 排序（忠实于 ADR-031 决定 13 原文）；若当前 winner 的候选因 `candidate.frozen`/`candidate.stale`/`evidence.recorded{outcome:"INVALID"}` 失效，自动回落至其余 COMPLETED Run 中 `accepted_seq` 最大的仍有效 `ACCEPTED` 候选，若全无则写入显式 `NULL` 事实行返回 `{commit:null, source:null}`。
  - **Option B**：按 `completed_seq DESC` 排序（若采用，仅需调整 `ui_project_baseline_rank` 排序列为 `completed_seq DESC, run_id ASC`，其余结构不变）。
- **推荐**：**Option A**。

### Q3. `projection.ui.last_activity` 是否保持仅返回 `current = 1`（排除 `current = 0`）？（M4T02S3-103）

- **背景**：`public.rs:39-48` 在 Attempt 非 `RUNNING` 或旧 `role_epoch` 时将 `public.activity`/`public.usage` 标记为 `current: false`。现状代码与 `s3_projection_ui.rs` 使用 `json_extract(payload_json, '$.current') IS NOT 0` 排除 `current: false`，但审查者（M4T02S3-103）指出若 Attempt 结束时附带 `public.usage{current:false}`，按 `current=1` 过滤将不会出现在 `last_activity` 中。
- **选项**：
  - **Option A（推荐）**：保持 `UiRunLastActivityAtH` 按 `f.current = 1` 查询（等价于现有 `IS NOT 0` 契约，屏蔽旧 epoch / 非活动帧对顶部“当前活动”的污染）；同时 `ui_run_last_activity_facts` 已把 `current ∈ {0,1}` 均建入主键前缀，若后续需要读取最近非 current 帧（例如结束 usage），无需改表结构即可 O(1) 查询。
  - **Option B**：`UiRunLastActivityAtH` 改为不按 `current` 过滤（只需去掉 `AND f.current = 1` 并将 `ui_run_last_activity_facts` 主键改为 `(generation, run_id, seq)`），但需同步修改 `s3_projection_ui.rs` 中显式断言忽略 `current:false` 的测试用例。
- **推荐**：**Option A**。

### Q4. `index_status.state == "rebuilding"` 期间 `getRun.projection.ui` 中依赖 v5 索引的字段返回值？

- **背景**：在首次 `002→005` 回填或一次性 `004→005` 升级回填窗口期（此后 v5→v5 重建保持旧 active v5 在线，不进入 `rebuilding`），尚无可用 v5 generation。CR044-104 规定 `getRun` 保持 HTTP 200 且不得回退全历史扫描。
- **选项**：
  - **Option A（推荐）**：`serving.index_ready == false` 时，`getRun` 返回 HTTP 200，保留 `spec`、`input_states`（同 `H` 的 `InputStatePageRef`）、`team_revision` 与 `index_status={state:"rebuilding",generation:null,indexed_through:null}`；将依赖 v5 索引的 `baseline`（`{commit:null,source:null}`）、`run_baseline`（`null`）、`last_activity`（`null`）与 `task`（`null`）统一置空，零回退扫描，并在批准时同步微调 `contracts/openapi.json` 中 `UiProjection.index_status.description` 的文字说明。
  - **Option B**：在 `rebuilding` 时对 `run_baseline` 的 3 条唯一 `event_id` 点查仍返回（但 `baseline_complete` 无法在 O(1) 内校验 `unsettled_count`，易给出半完整结论）。不推荐。
- **推荐**：**Option A**。

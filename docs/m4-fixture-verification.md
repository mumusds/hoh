# M4 fixture 核验接口（ADR-042 F2）

本页描述 `scripts/product/m4measure/fixture_verify.py` 与 release dispatcher。约束来自 CR-042 决定 3、4，
以及 ADR-042 的七步核验与 M4T03R-600。这里的组件自测不是 AC-064-01 验收；全量准备、C5 与独立 QA/Review 由主会话执行。

`cargo-tests.sh integration` 的第三阶段为 `fixture_verify`。冻结环境须含 manifest 摘要 `m4_reference.fixture`、
绝对路径 `fixture_root` 和正整数 `phase_limits.fixture_verify`（至多 600 秒）。C5 feasibility 也要求这三项。
阶段计入工作预算；缺项在启动工作前以 `REFERENCE_INCOMPLETE` 失败。

guardian 只在 `fixture_verify` 已结束且为 PASS 时放行正式或 feasibility 的 backfill 与 measure。
生命周期组件测试使用 `--dry-run-limits` 时可以直接启动阶段，但这种运行只产生诊断记录（M4T03F2-L02）：
phase 记录含 `formal=false`、`dry_run=true`，guardian 在放行前持久保存 dry-run 标记；阶段结束不会清除它。
最终裁决为 `NON_MEASUREMENT / DRY_RUN_LIMITS`，`verdict --final` 与原本成功的 wrapper 退出 78。
派生器既核对阶段记录，也接收这一最终裁决，将受影响 TEST 的非 FAIL 行记为 SKIPPED；已有 FAIL、
缺失的清理或准入证明仍为 FAIL/退出 1。guardian 死亡后的 wrapper 回退也读取持久阶段标记，不能仅凭安静的
噪声样本恢复为测量通过。原始样本和阶段自身的命令 PASS 可供诊断，不能作为正式测量 PASS 或验收证据。

本次组件测试执行的阶段入口是 `python3 scripts/product/m4measure release fixture_verify`，由 phase runner 调用。
入口始终使用代码中的 `EXPECT_FULL`；没有修改规模或注入步骤回调的命令行选项。只有负例测试直接调用 `verify` 时，
可以传 `expected` 与 `step_callback`。回调点为 `before_copy`、`after_copy`、`before_clone`、`before_closing`。

核验依次读入并核对一次 manifest、无链接清点根、复制单一快照并核对所有 hash、核对来源与本次 helper/工具链、
从 immutable 副本读回并独立检查规模与形状、用 helper 制作两个一致性备份并做 integrity_check、最终重算副本与重列源根。
来源树只作为文件读取；它不被登记为待删除根，也不被当作数据库打开。fixture 的缺失和任何不符都为 FAIL。
根或 manifest 缺失、是链接或非普通文件、摘要不符，或 manifest 不是 JSON 对象时，第 1 步即结束，记录只含这一项不符。

证据与兄弟切片接口：

| 工件或函数 | 内容与用途 |
| --- | --- |
| `m4/fixture/manifest.json` | 已核对摘要的原始 manifest 字节。缺失或摘要不符时不生成此副本 |
| `m4/fixture/record.json` | R1 `collect.subrecord` 格式；`record` 内含七步状态、每项 expected/actual、分类耗时、两个克隆和子进程记录 |
| `m4/fixture/listing-1.jsonl`、`listing-2.jsonl` | 源根路径、类型、字节数、mtime_ns、inode、链接数与 ctime_ns；目录只遍历，链接不跟随；链接数不为 1 的文件为 `FIXTURE_NOT_REGULAR` |
| `m4/fixture.json` | 经 `collect.bound_json` 绑定本次执行的 fixture 描述；manifest 和 record 引用均为本证据目录相对路径与 sha256 |
| `m4/builds.json` | 当前 candidate/helper 构建记录；核验器从 manifest 复制 `builds.old` 并标 `source=manifest` |
| `release.root(evidence)` / `m4/release-root.json` | 本次 release 组的私有根，总建在项目盘父目录 `disk.DISK_PARENT` 下，不随 `TMPDIR`；路径和 inode 绑定本次执行，由组 teardown 删除 |
| `<root>/fixture/project` | immutable 核验快照；核验后仍须保持不变 |
| `<root>/backfill-normal/project`、`<root>/backfill-kill/project` | 供 R3 使用的两个备份项目；克隆根亦记录在 fixture record 的 `clones` 中 |
| `builds.candidate.binaries` | `hoh` 与 `m4_measure` 的路径和 sha256 |
| `builds.helper` | `fixture/build.py` 的本次构建结果，包括 binary、sha256、SQLite 版本与 source id |

`release_build` 只构建候选和 helper；候选使用 `--release --locked --offline`，helper 复用 F1 的构建函数。
两者各有私有 target，并只保留 PATH、HOME、CARGO_HOME、RUSTUP_HOME、CARGO_TARGET_DIR。旧树只提供 pin 的 Git 元数据，
本阶段不构建旧 writer。R2 提供 `m4_measure` example 与 measure dispatch，R3 提供 backfill dispatch 与克隆的实际使用；
未合入对应实现时 dispatcher 明确失败，不生成替代工作负载。

`fixture_verify` 失败后，后续 backfill 与 measure 记 `not_executed / PHASE_FAILED_EARLIER`，不向 guardian 发送它们的
`phase_start`，也不建立它们的 phase scope。检查仍执行组 teardown、最终 admission verdict、派生与收取。
最早错误保留在 fixture 阶段记录中；TEST-064-01 得到 `m4_measure::phase_fixture_verify` FAIL 行。
detail 超过 4096 字符时按 code 保留计数与首例，并绑定完整 record。

R3（CR042-401）在第 5 步加“派发通知为零”：按读回的 `outbox_by_kind_recipient_state`，状态为 `PENDING` 或 `DELIVERING`、
收件角色不是 `runtime` 的消息，以及任何未送达的 `schedule.round`，计为派发通知，存在即 `FIXTURE_NOT_QUIESCENT`
（字段 `dispatch_notices`，逐项写出 kind/recipient/state 与计数）。未送达的 runtime 通知（Commander 的 `decision.applied`
run.started，R0-4）不判失败，写入 record 的 `runtime_notices_undelivered`；候选 host 不据它们派发 Attempt，由 backfill
在升级克隆上证明。负例为 `m4_fixture_verify_dispatch_notice_fails`。

## backfill（R3）

`backfill` 阶段串行使用第 6 步的两个克隆（`backfill-normal` 与 `backfill-kill`），共享该阶段的上限，记录分别写入
`m4/backfill/<clone>.json`。编排者自己以 50 ms 轮询 `host.json` 与 `/healthz` 得到首次 ready；把 host.log 当作持有的段
inode 读取（`scripts/product/m4measure/backfill_log.py`）。每个克隆在候选 host 第一次启动之前先走克隆步骤
（`scripts/product/m4measure/clone_project.py`，lead 裁定 D-R3-1）：库中必须恰好一行 projects，用一条记录下来的 UPDATE
把它的 repo_path 改为克隆项目目录的规范路径（改前改后的行与 project_id 写入记录的 `project_row`），准备好的 fixture
从不写入；UPDATE 前后记下库文件头第 18、19 字节与页数，之后经 helper 只读 `integrity <db>`，结果写入 `project_row`，
不是 `ok` 即失败、不启动 host（lead 裁定 D-R23-2）；每次 host 启动之后仍须恰好这一行，host.json 的 `project_id` 等于它，于是候选 host 以 fixture 自己的项目运行。kill 克隆在第一行 `0 < indexed_through < target_watermark` 的
`ui.backfill.progress` 时经 pidfd 对已核对身份的 host 发 SIGKILL，等待 systemd 重启，按断点判据核对重启后的第一行
`ui.backfill.begin`；两个克隆在 host 停止后由 `candidate_readback.py` 经 helper 的 `select` 读回不变量与索引摘要。
outbox 与 receipts 逐行比较（lead 裁定 D-R23-1）：克隆步骤之后、host 第一次启动之前逐行读出快照，其计数须等于 manifest
读回的 `outbox_by_kind_recipient_state`（否则不启动 host，记录的 `outbox_before` 写行数、计数与 sha256）；host 停止后
每行全部列不变，只有快照中 PENDING、收件 `runtime` 的通知必须被候选 runner 确认为 ACKED（只改投递列），按 message_id
写入 `invariants.outbox_settled`（`runtime_notice_settled`）。
失败原因：`BACKFILL_FIRST_READY_BOUND`、`BACKFILL_READY_BOUND`、`BACKFILL_RECONCILE_BOUND`（各 30 s）、`BACKFILL_KILL_MISSED`、
`BACKFILL_CHECKPOINT`、`BACKFILL_NOT_READY`、`BACKFILL_IDENTITY`（unit 的 MainPID 不是 host.json 的 pid、host 不在 slice 内
unit 的 cgroup 中，或 `NRestarts` 在首次 ready 时不为 0、kill 之后不为 1）、`BACKFILL_LOG_GAP`、`BACKFILL_LOG_REPLACED`、`BACKFILL_LOG_ORDER`、
`BACKFILL_LOG_UNATTRIBUTED`、`BACKFILL_INVARIANT`（含快照计数不符、outbox 行改变、缺失或新增、无关的新收据）、
`BACKFILL_NOTICE_UNSETTLED`（快照中 PENDING 的 runtime 通知停止后不是 ACKED）、`BACKFILL_CLONE_PROJECT`（克隆步骤之前不是恰好一行 projects、写入失败，或 host
启动之后多出项目、host.json 的 project_id 不是 fixture 的）、`FIXTURE_NOT_QUIESCENT`（升级克隆上出现派发）、`BACKFILL_CLIENT_FACILITY`
（客户端 120 s 内不结束，或它的 unit 失败）、`BACKFILL_STOP`（停机后 unit 仍在运行或 host 仍存活）与 `BACKFILL_FACILITY`；
屏障客户端在放行前失败时沿用它自己的原因（如 `CLIENT_IDENTITY_UNREAD`）。service 路径是 R2 私有 manager 上的一轮
`private.Backfill`：一个 manager、slice、两个实例 drop-in，真实安装器带两个 `--project` 只运行一次；客户端是 R2 的屏障
客户端 service（`<安装的 hoh> attach <已结束 Run> --output json --project <p>`），host unit 在每次新的 invocation 时登记进
release 组。阶段总是写 `m4/backfill/phase.json`（status、reason、各克隆记录的路径与 sha256）与 `m4/backfill/private.json`，
phase runner 从前者取阶段记录的 reason，即 TEST-064-01 `m4_measure::phase_backfill` 行的 `cause`。

## 判定函数（M4-T10 S0，`judge.py`）

`scripts/product/m4measure/judge.py` 为 T05/T07/T10 之后的 release 子例提供纯判定函数：只读调用方已核验
（`collect.checked_file`）并解析的记录，不访问文件、进程或时钟。`terminal_p95`、`rss_bounds`、`coalesce_windows` 返回
`derive.result()`。`p95_rank` 与 `p95` 返回整数。`measured_row` 返回 release 行（引用不合法，或 PASS 没有摘要时，把该行改成
FAIL）。`descriptors` 返回样本描述列表。缺失、格式不符或样本不足一律 FAIL 并带原因，不会以更少的样本 PASS。AC 原文写明的阈值
（输入 100 ms、事件 500 ms、每尺寸 1000 样本、150 MiB、256 MiB、50 ms、16 KiB）是模块常量，不是参数，驱动不能调低。RSS 覆盖用的
数字不是 AC 原文，是由 CR-028 §5.1 测量表「活动60s、idle10s，100ms采样」推导的，下表每一处都标「推导」。S0 不登记义务：
`derive.REQUIRED` 中 TEST-012-01、TEST-015-03、TEST-015-05、TEST-064-01、TEST-064-02 的 release 仍为 `None`（`NOT_DELIVERED`），
这里构造的行在后续切片把子例写入 `REQUIRED` 之前不会成为 release PASS。组件自测不是任何 AC 的验收。

| 函数 | 判定 | 规格来源 |
| --- | --- | --- |
| `p95_rank(n)`、`p95(values)` | 升序第 ceil(0.95×N) 项（从 1 计），全部样本参与，冷启动与慢样本都保留。返回整数，不是 `derive.result()` | CR-028 §5.1 末段；ADR-042 决定 2；与 `derive.py` 的 `sse_fast` 同一定义 |
| `terminal_p95(kind, samples, renderer, sent, timer)` | 调用方传入该 kind 每个尺寸已发送的 id（`sent`）和外层计时器的 (pid, start_time)（`timer`）。80×24 与 180×40 各 ≥1000 个不重复样本，**input 与 event 都按尺寸分别计**（AC-015-05 Given「80×24与180×40各≥1000样本」；event 不并成一笔总数，最严读法，只会多判 FAIL）。已见集合不等于已发集合为 `SAMPLE_LOST`（丢掉最慢样本，或多出一个未知 id）；发送数与已见数的 1000 下限都保留。`input` p95 ≤100 ms，`event` p95 ≤500 ms。可见时刻须来自外层终端（`clock=outer_pty`），计时进程不能是 renderer；每个样本的 timer 必须等于调用方传入的外层计时器，否则 `CLOCK_SOURCE`。未传入 `sent` 或 `timer` 为 `OBSERVATION_INVALID`。其余原因：`SAMPLE_COUNT`、`DUPLICATE_SAMPLE`、`RENDERER_CLOCK`、`CLOCK_ORDER`、`LATENCY_INVALID`、`LATENCY`、`KIND_UNKNOWN`、`SAMPLE_INVALID` | AC-015-05 Given/Then、AC-064-02；ADR-042 §9；lead 裁定 2026-12-09（R-103、R-104、R-106） |
| `rss_bounds(ticks)` | 只收 `/proc/<pid>/status` 的 VmRSS（`memory.current` 为 `RSS_SOURCE`）；每个 tick 同时有 host 与 TUI（否则 `RSS_SAMPLE_MISSING`）；格式不符为 `SAMPLE_INVALID`，读数异常为 `OBSERVATION_INVALID`。idle 每个 tick host+TUI ≤150 MiB（`RSS_IDLE`），active 每个 tick host、TUI 各 ≤256 MiB（`RSS_ACTIVE`）。覆盖按阶段判定，三条都是推导，不再用 tick 数下限（旧推导 idle 100、active 600 不是门槛）：跨度 ≥ 阶段时长 − 采样间隔（推导：idle 9.9 s、active 59.9 s）；相邻间隔均 ≤ 2×采样间隔（推导：200 ms；大于两个间隔的缺口观测不到其间的 RSS 峰值）；平均间隔 ≤ 1.05×采样间隔（推导：1.05×100 ms，即 count−1 ≥ span / (1.05×interval)，整数式 (count−1)×21×interval ≥ span×20）。任一条失败为 `RSS_COVERAGE`，并标明失败部分是 span、gap 还是 rate。host 重启的新 (pid, start_time) 按角色列出 | AC-064-02 的 150/256 MiB；覆盖数字推导自 CR-028 §5.1 测量表「活动60s、idle10s，100ms采样」（lead 裁定 2026-12-09，R-101、R-102） |
| `coalesce_windows(windows, facts)` | 窗口有序、不重叠；每个 ≤50 ms（`WINDOW_TIME`）且 ≤16 KiB（`WINDOW_BYTES`）；没有窗口为 `WINDOWS_MISSING`，窗口记录不合法为 `WINDOW_INVALID`。tool/decision/acceptance 各 ≥1 且窗口合计等于已提交数（`KEY_EVENT_COUNT`）；每个键恰好出现一次（`KEY_LOST`、`KEY_DUPLICATE`、`KEY_UNEXPECTED`）。`submits_sent` 为空为 `SUBMITS_MISSING`（S3 负载至少提交一次，「无重复提交」必须被观测到，不能空过）；否则每次提交恰好提交一次（`SUBMIT_LOST`、`DUPLICATE_SUBMIT`、`SUBMIT_UNEXPECTED`） | AC-015-05；CR-028 §5.1 测量表；空提交为 lead 裁定 2026-12-09（R-105） |
| `measured_row(test_id, subscenario, path, decision, files)`、`descriptors(row)` | 不是 `derive.result()`：`measured_row` 是 `collect.release_data` 的 release 行形状加 `samples`（每个原始样本文件的证据目录相对路径、sha256、行数），`descriptors` 是 m4-measurements.json 的 `samples` 项。无摘要的 PASS 为 FAIL `SAMPLE_DIGEST_MISSING`。sha256 用 `fullmatch`（64 位十六进制后再跟换行是 `SAMPLE_REF_INVALID`；`collect.NAME` 的 `$` 不在本切片，记入待办）。引用不合法时，原 FAIL 原因放在 `failed_reason`，不覆盖决策里已有的 `cause` | ADR-042 决定 5；lead 裁定 2026-12-09（R-107、R-108） |

尚未判定、留给后续切片：「含后台索引完成后的稳态」需要 S2 驱动在 tick 中记录索引状态；`event` 样本起点在另一个进程的时钟上，boot_id 与时间命名空间的核对仍由调用方做（同 `derive.evaluate` 的 `CLOCK_IDENTITY`）。外层计时器读 `start_mono_ns` 的身份由调用方传入（上面的 `timer`），S2/S3 驱动须让读数进程就是这个身份，而不是 renderer 自报起点。`collect.NAME` 仍用 `$`，末尾换行的 token 不在本切片修改。

## release 规模子句（M4-T10 S1，`scale_judge.py`、`scale_probe.py`）

TEST-064-01 AC-064-01 的 release 规模子句 (1)–(5) 各有一个纯判定函数（`scripts/product/m4measure/scale_judge.py`）与它要的事实。
判定函数只收调用方从保留的原始文件与记录读出的事实，不读被判记录的 `status`，不访问文件、进程或时钟；缺失或格式不符一律 FAIL
（`OBSERVATION_INVALID` 或该子句自己的原因），不会以更少的事实 PASS。AC 的数字是模块常量，不是参数。S1 不登记义务：
`derive.REQUIRED['TEST-064-01']['release']` 仍为 `None`。阶段内的子例记录 `m4/scale/record.json` 经 `collect.read_subcases`
并入 m4-measurements.json 的 `subcases.scale`。阶段内和阶段后的判定都只作记录，不进入 `derive`，不改变阶段状态和退出码
（lead 裁定 Q7、Q11）。S4 再把它们接成 release 行。

**回填的两个观察时点（S4-E2）。** `backfill.release_phase` 返回前，`scale_probe.finish` 调用 `release_clauses`，
从已有的阶段、fixture 与克隆记录判定子句 (1)(2)，把源文件摘要列入 `sources`。此时阶段总耗时尚未写出，
所以保留 `clauses.backfill` 当时的 `NOT_RUN / SOURCE_MISSING`，不回写这份记录。

`phases.run_phase` 与 `phases.not_executed` 统一经 `_publish_phase` 写阶段记录。每次写完 `m4/phases/backfill.json`
立即调用 `scale_probe.finish_backfill`，包括跳过、拒绝、未登记、超时、残留和未执行。它按已发布的事实判定子句 (2)，
单独写入 `m4/scale/backfill-clause.json`。超时时先发布超时记录，再补入停止信息。首次发布的原始字节和判定分别保存在
`m4/scale/backfill-timeout-phase.json` 和 `m4/scale/backfill-timeout-clause.json`，后者绑定前者的摘要。
第二次判定的 `backfill-clause.json` 绑定包含停止信息的最终阶段记录，两份判定均拒绝覆盖。
其中 `run` 绑定本次执行，`clause` 是判定结果，`sources` 按相对路径列出所读文件的 SHA-256。
来源齐全时包含 `.m4-run.json`、阶段记录、阶段内的 scale 记录（控制 Run）、`m4/fixture.json`、其指向的
`m4/fixture/manifest.json`（readback）和两份克隆记录。判定来源缺失仍为 `NOT_RUN / SOURCE_MISSING` 并列出路径，
运行身份或已有摘要不符为 `FAIL / OBSERVATION_INVALID`。写入失败或目标已存在时报告警告，保留先前记录。

| 子句 | 判定函数 | 判定 | 规格来源 |
| --- | --- | --- | --- |
| (1) fixture | `fixture_clause(phase, record, facts)` | fixture_verify 耗时 ≤ min(600, 阶段上限)；manifest 的 sha256 等于 `m4_reference.fixture`（`fullmatch`）；两次列目录都没有清单外的文件（含 `-wal`/`-shm`/`-journal`）、缺项或大小不符；复制的 project/ 文件哈希等于清单；readback 除 `journal_mode_immutable` 外等于 manifest；规模只由 readback 自身计出（100 Run、每 Run 恰好第 1–10 轮已关闭、≥1,000,000 事件且 max_seq ≥1,000,000、≥10,000 个 16 KiB 已登记且被引用的对象、无缺失或不符的对象文件）；两个克隆的 integrity_check 都是 `[['ok']]`。缺记录为 `FIXTURE_MISSING`（FAIL，不是 SKIPPED） | AC-064-01 Given/Then；CR-042；ADR-042 决定 3 |
| (2) backfill | `backfill_clause(phase, clones, fixture_readback, control)` | 阶段耗时 ≤ min(600, 上限)，两个克隆的 span 与各自 integrity_s 之和不超过阶段耗时（Q12：integrity_s 计入阶段总数并逐克隆列出）；两个克隆首次 ready ≤30 s 并各自列出；kill 点 0 < indexed_through < H 且 indexed_through < target、target ≥ H（在 H 处或 0 处杀都不算）；kill→reconcile 与 kill→ready 各 ≤30 s；续建不重置（g_r = g_kill、T_r ≥ P_last、ready_r 为 false、P_seen 等于触发点），并且读到 index_ready=true 的时刻 `index_ready_mono` 等于 t0_mono + index_ready_s（容差 1e-6 s）且晚于 kill 后的 ready（否则 `BACKFILL_CLOCK_RESET`）；H 之后新增事件中控制 Run 的事件单列，其余只能是 reconcile 与 runner.diagnostic，且 diagnostic 数等于 readback 的 attempt.tracking 数（Q10，不用字面数）；控制 Run 只在 normal 克隆、且与探针记录的 id 完全相同；两个克隆在同一 H 的索引完整、摘要相等；ui_task_heads 行数等于 tasks_by_role_state 之和、两克隆 heads 摘要相等，状态直方图只列出不比较（Q10） | AC-064-01 Then；CR-028 l.317；ADR-042 §9；lead 裁定 D-R23-2、D-R23-6 |
| (3) 重建期间的控制 | `rebuild_control_clause(sequence, persisted, children)` | 以应答顺序判定（不用时钟）：任何一次应答在该部分上限之后才完成（`late`）为 `PROBE_TRUNCATED`；StartRun 之前与 CancelRun 之后各有一次 getRun 200 且 `index_status` 为 rebuilding（否则 `REBUILD_WINDOW_MISSED`，FAIL，不重试，Q14）；StartRun 恰好一次 202；StartRun、Pause、Cancel 依次发出（第一次 Pause 在 StartRun 之后，第一次 Cancel 在被接受的 Pause 之后），最后一次尝试 202，之前至多一次 409 STALE_REVISION，重试的 revision 必须是其后 getRun 读到的（G2）；Cancel 只在暂停落定之后发出：被接受的 Pause 与第一次 Cancel 之间有 getRun，最后一次读到 PAUSED 或 revision 超过第一次读，且 Cancel 的 expected_revision 等于最后一次读到的（否则 `CONTROL_CANCEL_UNSETTLED`）；窗口内三条分页路由（run timeline、project timeline、inputs）都是 503 DB_BUSY `index_rebuilding`；停机后读回控制 Run 的状态为 CANCELLED，且至少有一条 cancel 工作区记录（否则 `CONTROL_NOT_CANCELLED`，与 debug 门禁的 `cancelled` 同一要求，T10S1-R-302：REQ-043 只在 Run 的进程组仍有存活进程时保持 CANCEL_REQUESTED，而控制 Run 没有 Attempt，CANCEL_REQUESTED 说明取消没有跑到结尾；没有记录时子进程那一半无从判定），Pause 与 Cancel 的 command_id 已持久化；控制 Run 是新建的（停机后 runs 行数等于 manifest 的 Run 数加 1，fixture Run 的 id 与 manifest 的 Run 数一样多，且它的 id 不是 fixture Run 的，否则 `CONTROL_RUN_NOT_NEW`）；控制 Run 的 tasks、attempts、sessions、leases 行数都是整数 0（否则 `CONTROL_DISPATCHED`）；窗口内 host 的进程按下文「子进程（裁定 G1）」判定（`children_clause`：`OBSERVATION_INVALID` 或 `CONTROL_CHILD`），PASS 列出窗口内的 git（pid、argv、退出码）、窗口之前启动而只列不判的 git、轮询看到的进程、轮询次数与最大间隔、pid_max，以及规则 6 的限度原文 | AC-064-01 Then；CR-044 CR044-104；CR-028 l.317「控制ACK持久」；lead 裁定 Q1 A、G1、G2；DC-T10S1-CHILDREN |
| (4) 分页 | `paging_clause(chains, reference, errors, inputs, truncated, runs)` | 每条链从第一页走到 next_cursor 为 null，链内 H 不变；每页 ≤ limit 项、正文 ≤256 KiB；seq 严格递增，且整条链等于停机后 events 表在该链 H 下的权威 seq 列表（Q9）；末页重放结果相同；Run/iteration/attempt × limit 100/500 六种组合都出现；两条路由的错误码（project limit 0/501 → 400 QUERY_INVALID，run limit 0/501 → 404 BAD_REQUEST，未知 Run 的 timeline 与 inputs → 404 RUN_NOT_FOUND）；`runs`（manifest readback 的 fixture Run）中每个 Run 恰好一页 inputs，第一页为空、无 cursor、watermark 等于所请求的 H | AC-064-01 When/Then；contracts/openapi.json TimelinePage、InputStatePageRef；lead 裁定 Q4、Q5、Q6、Q9 |
| (4) EXPLAIN | `explain_clause(plans, register)` | 黄金登记文件 `timeline-register.json` 恰好登记一次 timeline 请求会执行的全部 13 条语句（`EXPLAIN_REQUIRED`：timeline.rs 的 TimelineRun、TimelineIteration、TimelineAttempt、Watermark、RunExists、ServingGeneration、IterationRun、LegacyIterationRun、AttemptRun、IterationRange，ui.rs 的 TailKind、TailResumed、TailReconcile；黄金文件少一条即 `EXPLAIN_MISSING`）；每条的计划包含它登记的全部 SEARCH 行，登记的索引都出现在其中（`EXPLAIN_INDEX`），除整行恰为 `SCAN CONSTANT ROW` 外禁止任何以 `SCAN ` 开头的行（`EXPLAIN_SCAN`），也没有 TEMP B-TREE（`EXPLAIN_TEMP_BTREE`） | AC-064-01「EXPLAIN用指定索引，无全库加载」；lead 裁定 Q8 |
| (5) 查询 p95 | `query_p95_clause(samples, ready, timer, host, truncated)` | 每个 (filter, limit) ≥100 个样本（Q3），全部 200，全部在显示索引 ready 的 getRun 结束之后开始；时钟为 `outer_http`（Q13：编排进程在请求写出前与正文读完后各读一次 CLOCK_MONOTONIC），计时进程不是 host；p95（`judge.p95`，最近秩）≤500 ms | AC-064-01 When/Then「查询p95≤500ms」；CR-028 l.300；lead 裁定 Q3、Q13 |

**无 FROM 的外层查询（S4-E1）。** 本仓库的 rusqlite 0.41.0 使用 bundled SQLite 3.54.1。
`libsqlite3-sys-0.39.1/sqlite3/sqlite3.c` 的 `sqlite3WhereBegin` 在 `nTabList == 0` 且非多值的 SELECT 分支
输出 `SCAN CONSTANT ROW`（176544、176604、176658–176670 行）。S1 的 RunExists 和 Watermark 都有这条明细。
例如 RunExists 的外层 `SELECT EXISTS(...)` 没有要扫描的表，内层仍须逐行检查，包括对 runs 的登记索引搜索。
例外只适用于这条完整明细，多一个字符也不豁免。

三个读法（lead 裁定）：Q4，过滤器取 AC 原文列举的 Run、iteration、attempt（不加 project 与 openapi 的其他参数）；Q5，410
CURSOR_EXPIRED 只在 debug 覆盖（`test_064_01_inputs_generation_410` 等），release 没有不改索引版本就能触发它的路径；Q6，多页
inputs 只在 debug 覆盖，release 覆盖 100 个 fixture Run 的空 inputs 页（fixture 没有 input）。

**驱动。** `scale_probe.py`（`Probe`）只在 release 入口的 normal 克隆上运行（Q2；kill 克隆与测试都不传探针），在 `backfill._subcase`
的四处被调用：首次 ready 之后、索引仍在重建时（`rebuild`：先启动子进程轮询器并等它的第一次轮询，再记窗口读数、发控制 Run 与分页 503；Pause 之后每 `POLL_S` 读一次 getRun，直到 PAUSED 或 revision 前进，至多 `SETTLE_S`，Cancel 用最后读到的 revision，G2）；读到 index_ready=true 且客户端结束已判定之后（`ready`：ready 的
getRun、各过滤器与 limit 的链、错误码、inputs），之后在停机请求之前读一次 host 的进程（`pre_stop`）；克隆证明 host 已停止之后（`host_ended`：结束轮询器、读 trace2 流）；停机且 T03 的 invariants 与索引摘要读完之后（`stopped`：经 helper 读控制 Run 的持久行与工作区记录、
黄金语句的 EXPLAIN QUERY PLAN、各链在其 H 下的权威 seq）。它只记录事实，失败记入子例记录，从不抛进克隆：克隆记录仍是 T03 的。
iteration 过滤器的目标用索引的键 `<run>/iteration/<n>`（n 为该 Run 此前 `iteration.completed` 的个数加 1，键长不超过 MAX_ID 160）；iteration 的权威划分取索引自己的规则：第 N 轮是该 Run 第 N−1 个与第 N 个 `iteration.completed` 之间（不含前者、含后者）的事件；attempt
是该 Run 中 `$.attempt_id` 等于它、且在该 Run 下登记过的 attempt 的事件。

**上限（Q15）。** 每部分 `PROBE_S` = 30 s，且不超过阶段截止时刻减去其后还要运行的部分的预留：`KILL_CLONE_RESERVE_S` = 175 s
（C5 attempt 11 的 kill 克隆从 t0 到读回结束 163.2 s，加余量），停机之前的两部分另减 `NORMAL_READBACK_RESERVE_S` = 150 s
（normal 克隆停机到读回结束 141.9 s，加余量）；HTTP 交换的每一次读（连接、写出、每段正文）的超时是 `REQUEST_S` = 10 s 与该部分剩余时间中较小者，部分截止时刻一过即停止读正文；暂停落定 `SETTLE_S` = 10 s，轮询 `POLL_S` = 0.05 s，轮询器的第一次轮询至多等 `POLLER_READY_S` = 5 s，都受该部分截止时刻约束；轮询器在 SIGTERM 后至多 `POLLER_STOP_S` = 5 s 内结束，否则由克隆的 ledger 杀掉（记为观察无效）。到达上限记 `truncated`，
子句 (4)(5) 因此为 FAIL（`PROBE_TRUNCATED`），不以更少的样本 PASS；从未运行的部分同样算截断。

**子进程（裁定 G1，DC-T10S1-CHILDREN）。** 规则只有一份，release 的 `scale_judge.children_clause` 与 debug 门禁
`s1_control.rs` 的 `children_verdict` 都按它判定（规则 7）：

1. 两个来源，分工不同。(a) git 的 trace2 事件流记录 host 启动的每一个 git：pid 取 sid 最后一段 `-P<十六进制>`，argv 逐项，
   另有退出码。release 由 `private.py` 的 `dropin()` 只给 backfill normal 克隆的 host 实例加一行
   `Environment=GIT_TRACE2_EVENT=<组私有运行目录 r/ 下的 hoh-m4-git-trace2.jsonl>`；kill 克隆与其他所有被测 host 的
   drop-in 与 S1 之前逐字节相同。该文件由 `Backfill.start` 以 O_EXCL、0600 预先创建，位于组的已登记私有根目录之内，随组清理；
   drop-in 记录把它标为声明的观察辅助（`observation_aid`）：它只改变 git 写什么，不改变 host 的代码路径。启动后再经 systemd
   读回每个实例的 `Environment`，normal 克隆必须恰好是这一行、其余必须为空，否则建组失败（`SetupError`）。debug 门禁自己设置
   同一个变量。git 自己的文档（git 2.53.0，`/usr/share/man/man1/git-config.1.gz` 的 `trace2.eventTarget` 与
   `trace2.destinationDebug`，`/usr/share/man/man1/git.1.gz` 的 `GIT_TRACE2`；T10S1-R-307：以下引文逐字取自这两页，
   `GIT_TRACE2_EVENT` 在 git(1) 中只写 "See GIT_TRACE2 for available trace output options"）说明：`trace2.eventTarget`
   表中 `<absolute-pathname>` 一行是 "<absolute-pathname> - Writes to the file in append mode. If the target already
   exists and is a directory, the traces will be written to files (one per process) underneath the given directory."
   （git(1) 的 `GIT_TRACE2` 同义："Git will interpret this as a file path and will try to append the trace messages to
   it."）；目标打不开时错误默认被抑制、跟踪静默关闭（`trace2.destinationDebug`："When true Git will print error
   messages when a trace target destination cannot be opened for writing. By default, these errors are suppressed and
   tracing is silently disabled."）。所以一个记录了 git 读却没有任何 trace2 事件的流判为
   `OBSERVATION_INVALID`，不会被当成「没有 git」。(b) 对 host 进程的轮询记录任何进程：release 读 host unit 的 cgroup
   及其全部子 cgroup 的 `cgroup.procs`，debug 读 host 各线程的 `task/<tid>/children`。轮询在独立进程 `child_poll.py` 中进行
   （不是探针的线程，探针的 GIL 不会拖慢它），经克隆的 ledger（m4measure 的 owned 进程）启动；host 停止之后探针向它发 SIGTERM，
   它再轮询一次、写出事实后以 0 退出，等待有上限，ledger 行的结果（`ended`、`stop.exit`）即被记录的事实。
   轮询器随启动它的进程（探针所在的编排进程，命令行最后一个参数）一起结束（T10S1-R-301）：装好 SIGTERM 处理之后经
   ctypes 调 `prctl(PR_SET_PDEATHSIG, SIGTERM)`（系统调用，不是 ptrace），随即以 `getppid()` 核对启动者的 pid（启动者已经
   不在就一次也不轮询，立即写出事实退出）；启动者被单独 SIGKILL 或 OOM 杀掉时，轮询器由此走与探针发 SIGTERM 相同的路径，
   不会再成为 1 kHz 的孤儿，事实的 `ended_by` 写明是哪一种（`stop` 或 `starter ended`）。它的 stderr 写在 work 目录的
   `child-poll.stderr`（随组的私有根目录清理），末尾 2000 字节读进探针的事实（`poller.stderr_tail`），崩溃的原因因此留在
   证据里（T10S1-R-304）。
2. 窗口：从发出 StartRun 之前（探针在此读一次 CLOCK_REALTIME 与 CLOCK_MONOTONIC）到 host 进程结束为止，跨越重建与 ready
   两部分。停机请求之前再读一次存活集合：此时除 host 本身外还有任何进程存活即 FAIL（`CONTROL_CHILD`，「alive at the host
   stop」）。trace2 的 start 时间（UTC 微秒）早于窗口的 CLOCK_REALTIME 读数的 git 单独列出（`apart`），不在窗口内判定。
3. 期望集合是精确的多重集：停机后在克隆上读回控制 Run 的每条 cancel 工作区记录（`cancel.workspace` 事件的 payload），
   每条记录对应它实际运行的 git：`workspace_within` 依次运行 `rev-parse --verify HEAD`、`rev-parse --verify HEAD^{tree}`、
   `diff --binary --no-ext-diff --no-textconv <基准>`、`ls-files -z --others --exclude-standard`、`status --porcelain -z`，
   都带前缀 `git --no-optional-locks -c core.fsmonitor=false`；基准是记录的 head（head 为 null 时为 git 的空树
   `4b825dc6…`）。没有 error 的记录对应全部五个；有 error 的记录止于 error 所指的那个 git（`git <参数>: exit status: N`，
   只能是 diff、ls-files 或 status），例如 release fixture 的克隆不是工作树，记录是 head null、diff 以 129 失败，对应前三个。
   窗口内的 trace2 start 必须恰好等于这些读的多重集，每个 start 都有 exit，任何一个发出 child_start 即 FAIL。产品若在窗口
   内合法地运行了别的 git，测试只会 FAIL，不扩大允许列表。
4. 匹配：轮询在窗口内看到的每一个 pid（无论能否读到 argv、是否仍是 host 自己的命令行、是否只剩空命令行）都必须是窗口内某个
   trace2 start 的 pid（或被跟踪 git 的 child_exit pid），否则 FAIL `CONTROL_CHILD` 并列出读到的内容。按 pid 匹配；同一 host
   生命期内的 pid 复用不在此上限之内（记录 pid_max）。
5. 观察有效性，任一不满足即 FAIL `OBSERVATION_INVALID`：trace2 文件存在并可解析（且一个有记录的窗口里至少有一个事件）；
   轮询器在上限内结束（ledger 只有一行，`ended` 为真且退出码 0）且没有报告错误；host 自己的 pid 在第一次轮询与停机前那次读取
   时都在来源中（证明 cgroup 路径正确）；轮询的时间戳都被记录（第一次、最后一次、次数 ≥2、相邻两次的最大间隔），第一次轮询
   不晚于窗口读数、窗口读数不晚于 StartRun 发出、最后一次轮询不早于 host 结束，最大间隔 ≤ `CHILD_GAP_MAX_S` = 0.050 s。
6. 声明的限度（不是放宽）：一个非 git 进程若在一次轮询间隔（≤ 记录的最大间隔）之内启动并结束，就看不到；agent 进程要活
   若干秒，而持久事实（没有 Attempt、session、lease 或 task）独立证明没有派发。这段话原文（`CHILD_LIMIT`）随每个 PASS 给出。
7. debug 门禁按同样的规则 2–5 判定，见下文。

**读回中的控制 Run。** `candidate_readback.invariants` 与 `index_digest` 增加 `control_runs`（探针记录的精确 id）：这些 Run
自己的行从状态计数与带 run_id 列的索引表中剔除，逐表计数列在 `control`/`control_rows` 中；只有快照之后新增且属于控制 Run
的 outbox 行及其收据离开比较。attempts 与 effects 从不剔除，控制 Run 的 Attempt 仍是 `FIXTURE_NOT_QUIESCENT`；不传控制 Run
时每条语句与每个结果都与 S1 之前相同。DC-T10S1-CTLOBJ（S1 第 3 轮修复，正式 C5 两个克隆都因此 `BACKFILL_INVARIANT`）补两条规则：

- 规则 N（NULL）：按 run_id 剔除控制 Run 的每一处（状态计数、未关闭的 iteration、索引表）都写成
  `(列 IS NULL OR 列 NOT IN (ids))`，run_id 为 NULL 的行保留（单写 `NOT IN` 对 NULL 得 NULL，会把行丢掉：fixture 的 seq 1
  `team.configured` 没有 Run，normal 克隆的 ui_event_index 因此比 kill 克隆少一行）；单列的计数仍是精确的 `run_id IN (ids)`。
- 规则 O（控制 Run 的对象）：控制 Run 自己在 H 之后的事件（seq > H、run_id 是记录的控制 Run id）按产品字段点名的对象单列，
  只认这些字段，不按大小、类型或路径匹配：`team.binding_blocked`、`team.binding_change_pending`、`team.binding_fallback`
  的 `probe_artifact_id`（artifacts 行的 id，`probe_sha256` 须等于该行的 sha256）与 `resource.pinned` 的 `bundle_sha256`
  （只有对象文件，没有 artifacts 行）；字段出处是产品自己的对象根解析
  `crates/hoh-core/src/persistence/object_lifecycle/roots.rs`，写入处是 `staffing.rs` 的 `register`/`probe` 与
  `resources.rs` 的 `events`。这些 artifacts 行不计入 artifacts 读回（rows、bytes、digest、artifacts_by_bytes、references），
  逐个列在 `invariants` 的 `control.objects`（artifact_id、sha256、bytes、第一个点名它的事件的 seq、kind 与字段、
  点名它的全部 seq）；以这些 sha256 为键的索引行（带 `object_sha256` 列的表：ui_object_metadata、ui_object_references、
  ui_object_tombstones）不进 `index_digest`，计在 `control_rows`。其余任何新增对象仍是 `BACKFILL_INVARIANT`；控制对象的
  文件仍与它的行比较（不符为 `objects.mismatched`，缺失为 `objects.missing`），点名的 id 没有行、或行的 sha256 与事件的
  `probe_sha256` 不同为 `control.objects.<id>`。限度（失败方向）：控制对象若与 fixture 已有的对象同一 id 或 sha256（内容
  相同），剔除会连 fixture 的行一起拿掉，结果是 `BACKFILL_INVARIANT` 而不是误判 PASS。

**秒数（估计，未做正式测量）。** 依据 C5 attempt 11 的阶段记录：backfill 373.538 s（上限 430，余 56）、measure 224.799 s
（255，余 30）、debug_integration 1753.057 s（2050，余 297）。没有逐页 HTTP 延迟的记录，每个请求按 10–40 ms 估计。

| 增量 | 阶段 | 秒 |
| --- | --- | --- |
| 重建期间：控制 Run 与分页 503（约 12 个请求，含暂停落定的轮询） | backfill（normal 克隆约 64 s 的重建窗口内） | 0–2（落定至多 10） |
| ready getRun | backfill | ≤0.1 |
| 查询样本 3 个过滤器 × 2 个 limit × 100 = 600 个请求 | backfill | 6–24 |
| 100 个 fixture Run 的 inputs 首页 | backfill | 1–4 |
| 错误码、未知 Run、末页重放（约 20 个请求） | backfill | 0.2–0.8 |
| 停机后经 helper：EXPLAIN、权威 seq、控制 Run 读回（约 13 次） | backfill | 3–13 |
| 子例记录与哈希 | backfill | <0.5 |
| **backfill 合计** | | **约 10–44，余量 56**；每部分另受 `PROBE_S` 与预留约束，超出记 `truncated` |
| measure | measure | 0（S1 不改 measure.py） |
| debug 控制 Run 门禁测试 `t10s1_control_run_during_first_backfill_answers_202_persists_and_dispatches_nothing` | debug_integration | 单独迭代实测约 55 s（与该目标其他测试并行），余量 297 |
| 黄金登记等式测试（hoh-core 单元测试） | 无（CI/pre-pr） | 0 |

**debug 门禁与组件。** `crates/hoh-app/tests/ui_queries/s1_control.rs`（仅 debug 构建）在一个持有已批准规格与 release fixture
团队文件的小项目的首次 backfill 期间，经产品 host 的 HTTP 依次发出 StartRun、PauseRun、（暂停落定后）CancelRun：StartRun 是
202；PauseRun 与 CancelRun 各恰好是 202，或一次 409 STALE_REVISION 之后以重新读到的 revision 得到 202（`s1_control.rs` 的
`pause_202` 与 `cancel_202` 接受的正是这两种序列，与 release 探针的裁定 G2 同一规则；T10S1-R-403），Pause 与 Cancel 已持久化，
没有 Attempt、session、lease 或 task；窗口内 host 的进程按上文「子进程」规则 2–5 判定（该项目是 git 工作树，每条记录对应
五个读），轮询线程在 StartRun 之前开始、在 host 退出后结束，每次读之间的等待与单次 HTTP 都受门禁自己的上限约束；
对轮询读到的残缺或 exec 撕裂命令行，`selected_argv` 按 DC-T10S1-EXECTEAR amendment 2（D2''）判定：同一 pid 有 trace2
start argv `T`（按 sid 末段 `-P<十六进制>` 匹配）且全部非空读都与 `T` 一致（字节前缀或与 host 自身命令行的 exec 撕裂）时
选 `T`（有不一致读则 `None`）；无 `T` 时保持 D2'(b)（单次残缺读维持残缺，由 `workspace_git_read` 拒绝）。门禁另要求
轮询本身在窗口内看到过至少一个被跟踪的 git pid（`children_saw_a_traced_git`，不要求全部：活在一次轮询间隔之内的 git 看不到，
规则 6），只靠 trace2 而看不到 host 子进程的轮询不能通过。`m4_backfill_release_service_path`（组件）的 normal fixture 由 fixture host
的生产命令路径加入一个 Run（无规格，BLOCKED 后取消），service.py 在 normal 克隆上运行同一个 `Probe`，只核对与重建窗口长短
无关的事实（各部分无异常且未截断、StartRun 202、ready getRun、run 过滤器的链、两条路由的错误码、inputs 首页、子进程观察来自
cgroup）；子句本身只在 release 规模判定。该组件的 fixture 留有上一代已就绪的索引，重建期间 getRun 已显示 ready、分页为 200，看不到 release 首次 backfill 的重建窗口，所以窗口相关的事实只由 debug 门禁与 release 记录覆盖。单独迭代实测该组件测试约 129 s。

**已知风险与限度。** 规则 6 的限度见上文。trace2 目标在 release 上能否被 host 的 git 写入，只能由首次正式运行的记录确认：
写不进去时 git 静默关闭跟踪（见规则 1 所引文档），子句 (3) 因此是 `OBSERVATION_INVALID`，不会 PASS。

## TUI 轮的 RSS 采样与判定函数（M4-T10 S2-A，`rss_poll.py`、`tui_judge.py`）

S2-A 只交付采样进程、纯判定函数与 `m4/tui/record.json` 的形状，不关闭任何 AC，integration 的五个阶段都不增加秒数（`measure`
与 `debug_integration` 各 0 s；只有 bundle 多 84 个测试，单独运行约 3 s）。release TUI 驱动（S2-B）、百万库克隆上的 `tui` 轮与 100 MiB 块（S2-C）、事件与合并
窗口（S3-A）都未写，下文的事实形状是它们要交来的。`derive.REQUIRED` 中 TEST-015-05 与 TEST-064-02 的 release 仍为 `None`
（`NOT_DELIVERED`），判定结果只留在子例记录里，由 S4 接成 release 行；脱离（detach）结果是 M4-T10 `done_when` 的事实，
永远不是 TEST 行。组件自测不是任何 AC 的验收。

**采样进程 `rss_poll.py`（计划 P2）。** 编排进程经自己的 ledger（`Owned.popen`）以隔离模式启动它，位于被测 slice 之外
（CR-028 l.269「Attempt/Agent/driver/监护者另列」），只用标准库，编排进程的线程与 GIL 不会拖慢采样：

    python3 -I rss_poll.py <host pid> <tui pid> <ticks.jsonl> <facts.json> <ready.json> <starter pid>

- 生命期与 `child_poll.py` 相同（T10S1-R-301）：先装 SIGTERM 处理，再经 ctypes 调 `prctl(PR_SET_PDEATHSIG, SIGTERM)`（系统
  调用，不是 ptrace），随即以 `getppid()` 核对启动者；启动者已不在就一次也不采样。启动者被杀时它走与 SIGTERM 相同的路径，
  事实的 `ended_by` 写明 `stop` 或 `starter ended`。
- 时间表是绝对的：第 k 次在 t0 + k×100 ms（CLOCK_MONOTONIC，S0 的 lead 转交「t0 + k×interval 的单调时间表」），不在读完后
  `sleep(interval)`（那样每次读的耗时都会累积成漂移）。迟到的一次立即采样，之后回到网格；整格错过的直接跳过（`skipped_slots`），
  不连发补采。缺口交给 gap 规则：相邻两次的间隔超过 200 ms 才判 FAIL（`rss_phase_ticks` 的窗口覆盖与 `judge.rss_bounds`
  都用这条规则），跳过一格本身不一定超过 200 ms，恰好 200 ms 通过。它一直采到被停止；驱动在最后一个窗口结束一个间隔之后才停它
  （「through duration + interval」）。
- 每次对 host 与 TUI 各读 `/proc/<pid>/stat` 的第 22 字段（启动时间，与 pid 一起是进程身份）和 `/proc/<pid>/status` 的
  VmRSS 行（单位 kB，即 KiB）。两次读经同一个 `/proc/<pid>` 目录描述符：该描述符绑定打开时的那个进程，进程结束后再读得到
  ESRCH，不会读到复用了这个 pid 的新进程。每次记录读到的身份；与该角色上一次不同的身份是新身份（事实
  `roles.<role>.identities`），从不把同一个 pid 当成同一个进程接着读。进程不在了只记录不抛出：没有 `/proc/<pid>`（或在打开
  与读之间结束）是 `gone: 'absent'`，已结束未回收（僵尸，status 没有 VmRSS 行）是 `gone: 'zombie'`。从不读 memory.current
  （CR-028 l.269「不能把memory.current冒称RSS」）。
- 输出：`ticks.jsonl` 每行一次，`judge.rss_bounds` 的 tick 形状去掉 `phase` 再加槽号：`{t_mono_ns, slot, source:
  proc_status_vmrss, host: {pid, start_time, vm_rss_kib}, tui: {...}}`；第一次之后写 `ready.json`（`pid`、`t0_mono_ns`、
  `first_ns`）；收到 SIGTERM 后写 `facts.json`（首末时刻、次数、最大间隔、跳过的槽、相对时间表的最大迟到、每角色的身份与
  gone 次数、自身时钟身份 `{boot_id, time_ns}`、错误、`ended_by`）并以 0 退出。每个 JSON 文件先写临时名再改名。只记事实，
  不判定。`RSS_INTERVAL_NS`、`RSS_SOURCE`、`ROLES` 与 `judge` 的同名常量由 bundle 测试绑定。

**判定函数（`tui_judge.py`）。** 只收调用方从已核验（`collect.checked_file`）的原始文件读出的事实，不访问文件、进程或时钟；
返回 `derive.result()`。每个函数只判定下表中它那一行写明的义务：这些义务缺事实或格式不符就 FAIL（`OBSERVATION_INVALID`、
`SAMPLE_INVALID` 或该子句自己的原因），不会以更少的事实 PASS；行里没写的义务不由该函数证明（各行末尾写明了不判什么）。任何
输入中任何位置出现 NaN 或无穷（Python 的 json 能读写它们，严格 JSON 没有）都是 `OBSERVATION_INVALID`（S2A-R-109）。规格写明
的数字是模块常量，不是参数；测试用写死的协议字面值（`M4T10-`、262144、500、1000、4194304）及其两侧邻值核对它们（S2A-R-110）。

**本轮的时钟来源（DC-T10S2A-CLOCKS）。** 必需的时钟来源由本轮声明的角色决定，从不取自 `clocks` 实际有哪些键：
`required_clock_sources(readers)` 是 `ROUND_CLOCK_SOURCES`（驱动即外层计时器 `driver`、计数代理 `proxy`、锁轮询
`lock_poller`），本轮声明了负载 agent（`readers['agent']` 是有效的 `{pid, start_time}`）时再加 `agent`；`readers['agent']`
缺省或为 null 表示本轮没有负载 agent，其他任何值都是 `OBSERVATION_INVALID`，不当作「没有 agent」。
`start_identity` 与 `detach_clause` 共用 `clock_check(clocks, readers)` 的时钟判定。只有判定为 FAIL 时，两者才原样返回它。
判定为 PASS 时，`start_identity` 继续核对每个样本的起点读者，`detach_clause` 继续判定脱离样本。

每个必需来源都要带与驱动相同的时钟。非必需来源（如采样进程 `sampler`）可以缺省或为 null（未使用），若带有时钟，
也必须与驱动相同。时钟身份只比较 `(boot_id, time_ns)` 这一对非空字符串，忽略额外的元数据字段。
违反这些时钟要求时返回 `CLOCK_IDENTITY`，带 `required`（必需来源的列表）与四个错误名单，分别为
`absent`（必需而缺键）、`null`（必需而为 null）、`invalid`（值既不是 null，也不是两个非空字符串组成的时钟；名称不是字符串；
`clocks` 不是对象时为 `clocks`）、`differs`（有效时钟但不等于驱动的 (boot_id, 时间命名空间)；驱动没有有效时钟时，其余有效
时钟都算）。缺键与 null 判定相同（FAIL）、诊断不同。名单按名称排序，每个名称截到 80 个字符，每个名单至多 10 个；PASS 带
`sources`（带时钟的名称，排序）。`rss_phase_ticks` 仍只核对 `sampler` 与 `driver` 这一对（它自己的必需来源）。

| 函数 | 判定 | 规格来源 |
| --- | --- | --- |
| `rss_phase_ticks(ticks, windows, clocks, processes)` | 把采样进程的 tick 按驱动的窗口打上 `phase`，交给 `judge.rss_bounds`。`windows` 恰好一个 active、一个 idle，start < end，互不重叠（否则 `WINDOWS_INVALID`）；每个窗口至少持续该阶段的时长（active ≥60 s、idle ≥10 s，`judge.RSS_PHASE_NS`），否则 `RSS_WINDOW`（S2A-R-100）。`clocks` 中采样进程与驱动的时钟身份（boot_id、时间命名空间）都在且相等，否则 `CLOCK_IDENTITY`（窗口在驱动的时钟上，tick 在采样进程的时钟上）。`processes` 中 host 与 TUI 是两个进程，`(pid, start_time)` 相同为 `ROLE_IDENTITY`（S2A-R-101）。tick 的时刻严格递增，否则 `SAMPLE_INVALID`。落在 [start, end]（两端都含）的 tick 取该阶段；不在任何窗口内的 tick 不计（`outside`），也不判其身份。窗口内某角色的进程已不在为 `RSS_PROCESS_GONE`，身份不是本轮的 host 或 TUI（同 pid 另一启动时间也算）为 `RSS_IDENTITY`。每个窗口从开始到结束都要被 tick 覆盖：窗口开始到第一次、相邻两次之间、最后一次到窗口结束，每段都不超过 200 ms（S0 的 gap 规则，恰好 200 ms 通过），否则 `RSS_COVERAGE`（`part: window`，窗口内一次都没有也是如此，S2A-R-100）。PASS 带打好阶段的 tick（原顺序）、每阶段计数与 `outside`。不判：RSS 上限、采样跨度、平均速率与 `source`，这些由随后的 `judge.rss_bounds` 判定；也不判 idle 窗口是否在克隆索引完成之后、active 与 idle 的先后（S2-C 的编排）。记录里只放 `judge.rss_bounds` 的结果，不放整串 tick | AC-064-02 When「60s ... idle10s采RSS」、Then「不含Agent/浏览器，不排除TUI」；CR-028 l.269「host重启换PID时结束旧区间、登记新身份，不沿用PID数值」；计划 P2-L；lead 裁定 S2A-R-100、R-101 |
| `marker_clause(facts)` | 事实 `{nonce, reaches: [{marker, view, via, action_mono_ns, frame_mono_ns, row, text}]}`，全在驱动的时钟上。一次到达只有在帧晚于动作（`frame_mono_ns > action_mono_ns`，同一时刻也不算）且文本恰好等于带生产者 nonce 的标记（`M4T10-FIRST-<nonce>`、`-MIDDLE-`、`-LAST-`；前缀相同的旧块标记不算）时才计。首、中、尾每个标记在 Workspace 与 Focus 各要有一次计入的**搜索**到达（`via: search`）；首与尾在每个视图里还各要有一次计入的**翻页**到达（`via: page`，「末页」到尾、「往返滚动」回到首）。两项分别计：翻页到达不能代替搜索，搜索到达也不能代替翻页（S2A-R-102）。缺哪一项就是 `MARKER_UNREACHED`，写明标记、视图与 via。为某标记发起的搜索没有命中（`frame_mono_ns`、`row`、`text` 三个键都在且都为 null），或命中的帧不晚于动作、文本不是该标记，也是 `MARKER_UNREACHED`（via 为 search），即使另一次搜索已到达该标记；翻页时看到别的文本只是不计。缺少这三个键中任何一个（三个都缺或缺一部分：观测丢失不是产品搜索失败，S2A-R-301）、只有部分字段为 null 或字段不合格的到达、没有命中的翻页到达为 `OBSERVATION_INVALID`。不判：`row` 是否在终端可见范围内、动作时刻是否落在本轮之内（驱动给出的事实） | AC-064-02 Given「单块100MiB，首/中/尾唯一标记」、When「开Workspace/Focus，末页/搜索/往返滚动60s」、Then「所有标记可达」（两个视图都要，最严读法，只会多判 FAIL）；计划 P4、P5；lead 裁定 S2A-R-102 |
| `anchor_clause(facts)` | 事实 `{round_trips: [{view, before, after}], edits: [{before, after, committed}]}`。锚点是 `{block, grapheme_offset, text, row}`：CR-028 §1 与 docs/07 §8 的滚动锚点（块 id 与块内字素偏移，`block_action.rs` 的 `Anchor`），加上该偏移处的文本；外层屏幕的行号只作诊断，从不参与比较（S2A-R-103：重排只改行号，同块里重复的文本只改偏移）：可以缺省或为 null，给出时必须是非负整数（S2A-R-303）。每次往返回到同一（块、偏移、文本），否则 `ANCHOR_LOST`；每次编辑前后锚点不变（`committed = 0` 的编辑也一样），事件同时提交时也一样，否则 `ANCHOR_MOVED`。块 id 为 null 或空、偏移缺失或为负、行号给出却不是非负整数的锚点为 `OBSERVATION_INVALID`。必须被观测到：两个视图各至少一次往返，至少一次编辑期间有事件提交（`committed ≥ 1`），否则 `ANCHOR_UNOBSERVED`。不判：块 id 与偏移是否为产品内部的真值（由驱动从屏幕与块文本恢复） | AC-064-02 Then「锚点稳定」；AC-015-05 When「并发提交事件并编辑/滚动/resize」；CR-028 l.94「滚动锚点是 `(block_id, grapheme_offset)`，不使用会随流式追加改变的绝对屏幕行号」；计划 P5；lead 裁定 S2A-R-103（严格读法 2 不成立） |
| `cache_clause(facts)` | 计数代理的事实：`requests`（`kind` 为 descriptors、body、run、events、command 或 other，`start_mono_ns`、`headers_mono_ns`、`end_mono_ns`（正文读完；null 为一直没结束）、`bytes`，descriptors 另有 `limit`、`items`，body 另有 `range: [first, last]`）、`attach {start_mono_ns, stable_mono_ns, head_seq}`、`sse_frames [{seq, body_bytes}]`。页请求（descriptors 与 body 都算）从请求开始到正文读完都在途，任何时刻至多 2 个（同一时刻一个开始、一个结束算重叠，没结束的一直在途），否则 `CACHE_IN_FLIGHT`；body 页的范围必须有界且 ≤256 KiB、字节数 ≤256 KiB，否则 `CACHE_PAGE_BYTES`；descriptors 页 limit 在 1–500、items ≤ limit，否则 `CACHE_PAGE_LIMIT`；没有任何 body 页为 `CACHE_UNOBSERVED`。`head_seq` 是附着时 getRun 的水位，必须是 ≥0 的整数，每帧 `seq` 必须是 ≥1 的整数（events 的 AUTOINCREMENT），否则 `OBSERVATION_INVALID`（S2A-R-105）；缺 `sse_frames` 也是 `OBSERVATION_INVALID`。附着规则（Q6）见下。不判：`other` 类请求的字节数、`headers_mono_ns`、水位 H 之后的重连补发（事实里只有 seq 与 body_bytes，没有帧时刻或订阅区间），以及 `head_seq` 是否等于 getRun 原始响应的水位（由代理从原始响应取） | AC-064-02 Then「在途页≤2，初始不回放百万正文」；CR-028 l.96「新客户端最多缓存 1000 个块描述、4 MiB 正文、2 个在途页面请求；每页正文最多 256 KiB」「分页 limit 沿用缺省 100、合法 1–500」；lead 裁定 Q5 (i)、Q6、S2A-R-104、R-105；计划 P3 |
| `detach_clause(samples, clocks, readers)` | 每个样本 `{id（样本自己的 id）, tui {pid, start_time}（这次样本新启动的 TUI）, enter_mono_ns（在「脱离」上按 Enter）, exit_mono_ns（TUI 退出）, restore_mono_ns（外层屏幕的 ESC[?1049l）, lock {held_from_mono_ns, held_until_mono_ns}（锁轮询看到的 host 写锁连续持有区间）, send_input {command_id, start_mono_ns, response_mono_ns 或 null}（那条逻辑 SendInput：命令 id、第一次请求的开始、第一个应答）, commands [{name, command_id}]（样本期间 TUI 发出的每个命令请求，传输重试也在内）}`。`clocks` 与 `readers`（与 `start_identity` 收到的同一份角色）先经 `clock_check(clocks, readers)`，它的 FAIL 原样返回（见上文「本轮的时钟来源」；S2A-R-106、DC-T10S2A-CLOCKS D3）。缺 id 或 TUI 身份、时刻或命令格式不符为 `SAMPLE_INVALID`。样本必须是不同的观测（S2A-R-107）：id 或 TUI 身份与前面某个样本相同即 `DETACH_SAMPLE_DUPLICATE`，不计数。退出与屏幕恢复都必须晚于 Enter（各自比较，不取较晚者掩盖），否则 `CLOCK_ORDER`；结束时刻取两者中较晚者。忙证明缺一即 `OBSERVATION_INVALID`（FAIL，不跳过、不重试覆盖）：锁从 Enter 之前（含）一直持有到结束之后（含），SendInput 在 Enter 之前（含）发出且到 Enter 时还没有应答。样本的命令按命令 id 归为逻辑命令后恰好是那一条 SendInput（lead 对严格读法 3 的细化：同一 id 的传输重试只算一次；第二个命令 id、PauseRun 或 CancelRun 都不行），否则 `DETACH_COMMAND`。每个样本 结束 − Enter ≤1 s（含 1 s），否则 `DETACH_LATENCY`；样本数恰好 5，否则 `DETACH_SAMPLE_COUNT`。只判 release 参考样本：普通 debug 不按 1 s 判。不判：SendInput 的 acceptance seq 是否在结束之后才提交（P11 的队列事实，S3-A） | M4-T10 `done_when`「参考测量含writer忙时脱离≤1s，普通debug不以1s抖动判失败」；CR-028 §5.1 测量表「writer busy期间脱离」一行的「≤1s」与「记录锁/队列与PTY时钟」；lead 裁定 Q11（5 个样本，每个 ≤1 s 取最大而非 p95）、S2A-R-106、R-107 与严格读法 3 的细化；DC-T10S2A-CLOCKS；计划 P11 |
| `start_identity(kind, samples, readers, clocks)` | 每个样本的 `start_reader {pid, start_time}` 是读 `start_mono_ns` 的进程。input：就是外层计时器本身（`readers['timer']`，两端在同一时钟上），否则 `START_READER`。event：负载 agent（`readers['agent']`），否则 `START_READER`。renderer（`readers['renderer']`）永远不是起点读者（`RENDERER_CLOCK`）。计时器（驱动）、renderer 与 agent（给出时；event 必须给出）是三个进程，任两个 `(pid, start_time)` 相同即 `ROLE_IDENTITY`（S2A-R-101）。这些角色检查之后，两种 kind 都经 `clock_check(clocks, readers)`，它的 FAIL 原样返回（DC-T10S2A-CLOCKS D3：声明了 agent 就要求 `agent` 的时钟，event 总是声明了 agent；agent 的时钟等于驱动的，同 `derive.evaluate` 的 `CLOCK_IDENTITY`；input 也要有驱动、代理与锁轮询的时钟）。没有样本为 `OBSERVATION_INVALID`。不判：各角色的身份是否就是驱动记录里那几个进程（由调用方从各自的进程记录取来），`start_time` 必须是整数（现有 Rust `identity()` 给出的是文本，S2-B/C 按 `scale_probe.py` 的做法换成整数） | lead 裁定 R-106 的起点读者转交、S2A-R-101；DC-T10S2A-CLOCKS；AC-015-05「非renderer独立计时」；ADR-042 决定 2；计划 P8 |
| `clock_check(clocks, readers)`、`required_clock_sources(readers)` | 见上文「本轮的时钟来源」。`readers` 声明的角色决定必需来源。每个必需来源都要带与驱动相同的时钟。非必需来源可以带与驱动相同的时钟，也可以缺省或为 null。PASS 的 `sources` 按名称排序，列出所有带时钟的来源。错误名单 `absent`、`null`、`invalid`、`differs` 任一非空即 `CLOCK_IDENTITY`。`readers` 不合格为 `OBSERVATION_INVALID`。不判：各来源的时钟身份是否就是对应进程实际读到的（由调用方从各自的事实文件取来） | lead 裁定 R-106 的来源清单；DC-T10S2A-CLOCKS D1、D2；S2A-R-300 |
| `record_problems(record)` | `m4/tui/record.json` 中 `record` 的形状，见下；记录中任何位置的 NaN 或无穷都是问题（S2A-R-109）。不判：各子句决定是否与原始样本相符（由 S4 接线时重新判定） | 计划 §8；与 S1 的 `m4/scale/record.json` 同一做法（S1 裁定 Q7） |

**Q5：release 与 debug 的分工。** AC-064-02 的「描述≤1000/正文≤4MiB/在途页≤2」在 release 里只有在途页、每页大小与 limit
能从 TUI 外面观察到：由 TUI 与 host 之间的字节透明计数代理记录（Q5 (i)，`cache_clause`；代理只会让事件延迟偏大，PASS 仍可靠）。
TUI 内部保留的描述数（≤1000）与正文字节（≤4 MiB）从外面看不到，由 S4 在同一检查的 debug 阶段读 debug 记录里块缓存计数的行
判定（Q5 (ii)，CR-028 l.329「功能/故障子例按该节在同一检查的 debug libtest 执行」）；release 的 RSS（idle 合计 ≤150 MiB、活动各 ≤256 MiB）只作
佐证（Q5 (iii)），不替代这两个数。两个半边缺一不通过；审查者可以质疑这一分工。

**Q6：「初始不回放百万正文」（lead 裁定 S2A-R-104 的说法）。** 附着预算是从附着到第一次稳定屏幕这段时间
（`attach.start_mono_ns` 到 `attach.stable_mono_ns`，两端都含，按请求开始时刻归入）内的**累计读取**：至多一次 getRun；
descriptors 页每页 ≤500 项，合计读取 ≤1000 个描述；body 页每页 ≤256 KiB，合计读取 ≤4 MiB 正文字节；任何时刻至多 2 个页请求在途。
这段时间里逐出之后再读的页同样计入（第一屏不需要逐出）。超出为 `ATTACH_READS`（写明 run、descriptors 或 body_bytes）。TUI
实际**保留**的描述数与正文字节（逐出后的峰值）不是这条规则，而是 debug 半边（Q5 (ii)）。事件流上 seq ≤ 附着时 getRun 的水位
`head_seq` 且带正文（`body_bytes > 0`）的帧是在回放旧正文，一帧即 `INITIAL_REPLAY`；水位之后的实时事件可以带正文，水位之前
不带正文的帧不算正文回放。本条只判初始附着：水位之后的重连补发（例如 101、102、101）不在这些事实里。附着究竟显示什么（getRun H、有界的描述页与按需正文）由 DC-T10-TRANSCRIPT 决定；今天 main 上的附着从 seq 0 回放，
在百万库上会被本规则判 FAIL（S2 计划 §5，T10S2-A-01）。

**`m4/tui/record.json`。** 由 `collect.subrecord(evidence, 'tui', record, raw)` 写出（外层是 `{subcase: 'tui', at, run,
record, files}`，`files` 为原始样本文件的证据目录相对路径与 sha256），`collect.read_subcases` 读回时逐个核对。`record` 恰好有
这些键（`record_problems` 为空列表即符合）：

| 键 | 内容 |
| --- | --- |
| `gate`、`mode` | 布尔与匹配的 `gate`/`component`（`collect.check_mode`） |
| `clauses` | 恰好 `input`、`event`、`windows`、`start_identity`、`rss`、`markers`、`anchors`、`cache`，各为一个决定：`PASS` 不带 reason，`FAIL` 或 `NOT_RUN` 带非空 reason；尚未交付的子句为 `NOT_RUN`（如 S3 之前的 `event`、`windows`） |
| `detach` | 一个决定（`done_when`，不成为 TEST 行） |
| `identities` | 恰好 `timer`、`renderer`、`host`、`agent`，各为 `{pid, start_time}` 或 null（会话没走到那一步时；`agent` 为 null 表示本轮没有负载 agent）：记录也声明本轮的角色（DC-T10S2A-CLOCKS D3） |
| `clocks` | 名称到 `{boot_id, time_ns}` 或 null，必须有 `driver`；对记录的 identities 求 `required_clock_sources`（计时器即驱动，`identities.agent` 决定是否要 `agent`），每个必需来源都要有键：缺键是形状问题（`clocks: missing key <名称>`），显式 null 在形状上允许（由判定函数判 FAIL） |
| `seconds` | 步骤名到非负秒数：浮点数须有限；任意大小的整数都是有限的，只查非负（S2A-R-302：`10**309` 给出问题列表或空列表，从不抛异常） |
| `failures` | 字符串列表（记录下来的异常） |

**限度与未做。** 采样进程每 100 ms 只读一次，两次之间的 RSS 峰值看不到（judge 的 gap 规则把缺口限在两个间隔内，峰值观测
仍以 100 ms 为粒度，CR-028 的采样率本身如此）。`rss_phase_ticks` 不判「后台索引完成后的稳态」：S2-C 的 idle 窗口须在克隆的
索引已完成之后开始，由该轮的记录给出。标记、锚点、代理与锁轮询的事实都还没有生产者（S2-B、S2-C、S3-A）；`/proc/locks` 能否
看到 SQLite 的写锁要在 S3-A 第 B 步先证实，看不到就停下报告（Q11）。

## release TUI 驱动与计数代理（M4-T10 S2-B，`m4_measure tui`、`m4_measure proxy`、`tui_path.py`）

S2-B 只交付驱动、代理、编排侧的读回与登记和它们的组件测试，不关闭任何 AC，不接入 `measure`/`derive`（S2-C、S4）。
`debug_integration` 多一个测试目标 `crates/hoh-app/tests/m4measure_tui.rs`：39 个测试，本机经 cargo 整目标一次 23.8–26.3 s（2026-12-13
S2-B 修复 4 的两次槽位会话共 10 次，全绿；修复 2 时 30 个测试 24.8 s，修复 1 时 25 个测试 27.4 s，修复前 12 个测试 17.0 s），`m4_measure` example 的
单元测试经 cargo 一次 5.0 s（33 个测试），`measure` 为 0 s。组件测试用 debug `hoh` 与小项目，不是任何门禁证据。

**进程布局（ADR-042 决定 1 的 TUI 行，第 B 步）。** 驱动经 `Private.launcher` 进入自己的字面 scope（启动器 service +
`hoh-m4-driver-<exec>-<path>-run.scope`，taskset 0-3），持有 PTY master（`O_RDWR|O_NOCTTY|O_CLOEXEC`，slave 以 `O_NOCTTY` 打开），
并把 TUI 作为自己的子进程启动在 `hoh-m4-tui-<exec>-<n>.scope`（`private.tui_unit`）中：`setsid --ctty --wait systemd-run --user
--scope … -- taskset -c 0-3 <hoh> attach <run>`，fd 0-2 为 slave。编排侧（`tui_path.py`）的次序：

1. `scope_duty`：TUI scope 按名成为该路径账本的职责（驱动会创建它），在驱动放行之前；
2. `ready_readback`：驱动写 `D/ready.json`（自身 `{pid, start_time}`、时钟 `{boot_id, time_ns}`、PTY 路径与设备号、代理的
   就绪记录）之后，`Private.driver_readback` 读回并登记驱动的 scope 与进程；代理须是驱动的子进程、在驱动的 cgroup 中、
   `Cpus_allowed_list` ⊆ 0-3、start_time 与其自报相同，然后以角色 `tui-proxy` 登记；否则 `DRIVER_IDENTITY_UNREAD`；
3. 编排者写 `D/release`；驱动在启动 TUI 之前写 `attach` 行（附着开始），启动后写 `child` 行（子进程 pid），等到第一帧（顶栏、
   空编辑行、状态行，首个尺寸）与安静的屏幕（附着的 `settle`），写 `D/tui.json` 与 `tui` 行；
4. `tui_readback`：TUI scope 是字面名且在 slice 内，TUI 进程在该 scope 的 cgroup 中（不是驱动的 scope）、是会话首进程、
   `tty_nr` 等于 slave 的设备号、`tpgid` 等于其进程组且等于 master 的前台进程组、fd 0-2 是 slave、`Cpus_allowed_list` ⊆ 0-3、
   exe 是被测 `hoh`；不符为 `TUI_IDENTITY_UNREAD`。随后 scope（unit）与进程以角色 `tui` 登记，经 `tui_path.registration`
   写 `D/tui-registered.json`（`{unit, pid, start_time}`，整数），驱动把这个对象原样记为 `registered` 行，这才发第一个输入。
   写入者与每个读者用同一个投影（`tui_path.REGISTRATION`，R-509）。

**两份观察日志（DC-T10S2B-OBS r4 P1）。** 代理与驱动各写一份只追加的 JSONL 日志（`D/proxy.jsonl`、`D/driver.jsonl`），每行
一个原始观察：`seq` 从 0 连续，`mono_ns` 为 CLOCK_MONOTONIC 且不减（代理在同一把锁里取时并写行，驱动单线程写），`kind` 与该
种类自己的字段，属于更早一行时有 `of`（那一行的 seq）。字节进度是累计偏移；任何行都不存时长、结束时刻、总数、计数或摘要；
第一行是 `begin`（身份与时钟），最后一行是 `exit`（只有退出状态）。种类与字段在 `tui_path.GRAMMAR` 中声明（类型、范围或语法、
可否为 null、`of` 可指的种类），以下即其全部：

| 生产者 | 种类（字段） |
| --- | --- |
| 代理（24 种，29 个字段） | `begin`（pid、start_time、boot_id、time_ns）；`accept`；`connect`、`connect_failed`（why）；`client_read`（offset：已从客户端接受的字节）、`host_write`（offset：其中已写给 host 的字节）；`request`（method、path、query：解码后每键一值、query_repeated：解码后重复的键）、`request_head`（length：头部与声明正文的字节、range：`bytes=a-b` 为 `[a, b]` 或 null）、`command`（name、command_id，`POST /v1/commands` 的正文读完时）；`response`（status、media：json/sse/other，响应头完整转发时）、`body`（offset：已写给客户端的正文字节，去分块，trailer 不算）、`event`（id、data_bytes、json、text_bytes，完成它的字节转发时）、`body_end`（items：JSON 页的 `items` 数、watermark：getRun 的水位，正文最后一个字节及 trailer 转发时）；`invalid`（why，连接、请求或响应的事实不可读）；`stray`（side、bytes）；`client_eof`、`client_close`（客户端完全关闭，代理看到挂断时）、`host_shut`（客户端的 EOF 传给 host）、`host_eof`、`client_shut`（host 的 EOF 传给客户端）、`relay_end`；`stop`；`swap_back`（restored）；`exit`（status） |
| 驱动（25 种，37 个字段） | `begin`（pid、start_time、boot_id、time_ns）；`plan`（bound_ns、settle_ns）；`proxy`（pid、start_time）；`release`；`phase`（size）；`attach`；`child`（pid）；`tui`（unit、pid、start_time）；`registered`（unit、pid、start_time）；`input`（key、expected、single_line，写入之前）；`out`（read_ns：读时刻、offset：已解析的输出字节，解析之后）；`frame`（end：show_cup/hide、size、cursor、editor，该块输出里的每个帧结束）；`outcome`（status：seen/late/premature）；`timeout`；`settle`（outcome：quiet/cap/eof）；`check`（ok）；`enter`、`restore`、`lock_held`、`lock_free`（S3-A 的脱离时刻与锁窗口，S2-B 的驱动不写）；`hangup`（master_closed）；`tui_exit`、`proxy_exit`（exit、signal、killed）；`stop`（why：signal、`predicate: …`、`observation_invalid: …`、`error: …`）；`exit`（status） |

运行身份、登记的 TUI、锁窗口与 Enter/退出/恢复时刻都是驱动日志的行；`D/ready.json`、`D/tui.json` 只供编排的读回，判定不读。

**闭环输入（计划 §4 P1；DC-T10S2B-OBS O1-O5）。** 外层时钟是驱动的 CLOCK_MONOTONIC（`parts::mono_ns`），计时器是驱动的
`(pid, start_time)`，renderer 是登记的 TUI。每个输入之前先应用已读到的全部输出并核对链条（`check` 行）；`input` 行写在
`write()`（调整尺寸时是 TIOCSWINSZ）之前，其 `mono_ns` 即开始时刻，写入成功即 sent（R-108）。读线程在每次 `read()` 返回后给这块
输出打读时刻（`out` 行的 `read_ns`，只作诊断）；`out` 行由解析这块输出的代码在 vt100 解析器消费完它之后写，其后是这块输出里每个
帧结束一行 `frame`（属于当时在等的输入，否则属于该阶段）。谓词首次成立的帧有 `outcome` 行：可见时刻是该 `frame` 行的 `mono_ns`
（O1），上限按它核对（晚于上限为 late）；在开始之前读到的块使谓词成立为 premature，从不算看到；上限内未看到为 `timeout`。

帧结束（DC-T10S2B-OBS r2 F1，R-300）：TUI 只经 Ratatui 的 `Terminal::draw` 绘制（crates/hoh-client/src/tui.rs:1774 的全屏
终端，:2454 唯一的绘制处；:2546、:2950、:2988 是测试后端；terminal.rs 的进入与退出不是帧），`draw` 以 ratatui-core 0.1.2
`apply_buffer_with_cursor`（src/terminal/render.rs:288-308）结束：先写缓冲差异（ratatui-crossterm 0.1.2 的 `draw`，src/lib.rs:232-292，
只有 MoveTo、颜色、属性与 Print），再 `show_cursor` 与 `set_cursor_position`，帧不设光标时 `hide_cursor`（src/lib.rs:294-311，
crossterm 0.29.0 的 `Show` 为 `CSI ?25h`、`Hide` 为 `CSI ?25l`、`MoveTo` 为 `CSI <行>;<列>H`）。所以解析器消费了 `CSI ?25h` 及其后
的下一个光标定位，或 `CSI ?25l`，就是一个帧结束；屏幕模型数帧结束并保存每个帧结束时的屏幕（`Frame`：序号、尺寸、各行、光标、
已解析的 `CSI 2J` 数、结束类型），一块输出里的多个帧结束按序判定。帧结束保留类型（r3 F3，R-409）：`show_cup`（`CSI ?25h`
加光标定位）或 `hide`（`CSI ?25l`）；每个谓词都要求编辑行的光标位置，而 `hide` 帧结束处的光标只是绘制留下的位置，所以谓词只在
`show_cup` 帧结束处成立（评审 hide.log：光标恰在 (22,4) 的 `hide` 帧不再满足）。谓词只在帧结束处判定，从不判定差异中间的解析状态：评审的 `ab` 差异
在 56 字节中的第 8 字节光标已到期望列、状态栏仍是上一帧，旧谓词在那里成立；第一个帧结束之前的字节（终端设置）不是帧。
样本的 `frame_index` 是该帧在整轮日志中的序号（跨尺寸不重新计数，R-504）。谓词只读屏幕：字符、Ctrl+J、Backspace、Enter 要求编辑行（底行之上一行）**等于** `> ` 加期望
草稿的当前行，并且帧结束处的光标在编辑行、列为提示宽度加该行显示宽度（TUI 的光标放置：crates/hoh-client/src/tui/app.rs:6751-6758；
所以 `ab` 与 `ab ` 可分，按两次的键显示 `> abb` 也不等于 `> ab`）；翻页要求计划给定的转写区顶行等于期望行且编辑行完成。

新尺寸的一帧（r2 F2，R-305）：调整尺寸不清空模型，只改解析器的尺寸。Ratatui 每次 `draw` 先 `autoresize`（render.rs:189-204），
后端尺寸与上次不同时调 `resize`（src/terminal/resize.rs:64-73），`resize` 调 `clear_viewport`（resize.rs:23-55），全屏视口即
`clear_region(ClearType::All)`（src/terminal/buffers.rs:158-174），crossterm 的 `Clear(All)` 为 `CSI 2J`（src/terminal.rs:346；
水平缩小时之前还有一次）；调整到已有的尺寸什么也不重绘。所以调整尺寸的样本只在 TIOCSWINSZ 之后解析的一次 `CSI 2J` 之后的第一个
帧结束处、且该帧是新尺寸的完整一帧（O3：顶栏含固定文字 `HoH`、`模式`，新底行上的状态行含固定记号 `事件`、`#`，编辑行与光标）
时看到；旧版面加一个 SGR（评审的情形）或加一次光标定位都不是。计划中相邻两个尺寸相同（调整到当前尺寸）在构建计划时拒绝。


链条前提（O2）：每次写入之前，以及每个尺寸最后一个输入之后（读完并安静之后），屏幕必须仍是上一个输入的期望后状态（`check`
行，`ok` 为真或假）；核对失败时驱动写 `stop`（`observation_invalid: …`）并以 1 退出，不从屏幕重新同步草稿（R-314）。哪些
输入是样本由推导决定、从不存储：看到的输入在其后第一次 `ok` 的单行草稿核对（`single_line`，或附着的核对）处确认，失败的核对
撤回自上次确认以来看到的全部输入，推导因而 `OBSERVATION_INVALID`，并指出该 `check` 行的 seq（期望行在其输入行的 `expected`：提示加草稿的当前行，不去尾部空白，光标由尺寸与该行决定；
首次看到与撤回时的帧是日志里的 `frame` 行，R-306）。编辑行只显示光标所在行（app.rs:6654-6662 一个编辑行，editor.rs:123-142
显示到 `\n` 为止），按两次的 Ctrl+J 多出的空行看不到，所以计划规则要求每个 Ctrl+J 之后紧跟把它并回的 Backspace，多出的那一行在
Backspace 之后的核对中被发现。安静（settle，O4）的结果是 `settle` 行（quiet、cap、eof，R-311）；附着的安静时刻是附着
`settle` 之前最后一个 `out` 或 `frame` 行（稳定时刻不早于第一帧）；第一帧之后、输入之后或尺寸末尾的 cap 与 eof 都使驱动以
`observation_invalid` 停止，从不与有效的观察并存。上限内未看到的输入（`timeout`）从不重发：驱动等屏幕安静，随即核对链条，
不符即停止。输入 ID 为 `<size>/<k>`（推导按阶段内的输入行计数），第二个尺寸的第一个输入是调整尺寸。

计划（O5）在启动 TUI 之前核对（`validate_plan`）：键入的字符是可打印 ASCII（U+0020–U+007E，R-113：vt100 回放 Ratatui 的
`👩‍💻a` 会丢掉 `💻`，宽字形与组合序列不在可靠判定的范围内）、编辑行放得下、每个输入都改变屏幕（前后状态不同；翻页的顶行不是
屏幕上已有的；调整尺寸不到当前尺寸，F2）、Ctrl+J 之后是 Backspace、非末尾尺寸以空草稿结束。默认计划以编辑单元划分：单元为输入 `m4in:<u>`、Ctrl+J、
Backspace，再以 Enter 提交（`--submits`，每个 Enter 提交唯一的 `m4in:<u>`）或以 Backspace 删掉；每个尺寸只在单元边界截断，
从空草稿开始。


**计数代理（Q5 (i)；DC-T10S2B-OBS O6）。** 代理在 `<project>/.hoh/` 旁绑定 `m4px.sock`，以一次 `renameat2(RENAME_EXCHANGE)` 与
`host.sock` 互换名字（互换失败时删掉自己的 socket，R-201）：TUI 经 `host.json` 的 socket 路径连到代理，代理以非阻塞的 connect
连到改名后的 host socket（r2 E2，R-307：listen 队列满时每个 tick 用新 socket 重试，直到停止；停止时记 `connect_failed`，
`why: proxy_stop`），两个方向的字节原样转发（字节透明）。每条连接的转发是非阻塞的：一侧待写的字节不超过 256 KiB 时才读另一侧，
只写对方接受的部分，所以不读的客户端只让转发停在 poll 里而不是阻塞的写里，停止信号在一个 tick（20 ms）内被每个转发看到。两个
方向的文件结束与完全关闭分开记录（R-109）：客户端半关闭（`client_eof`）后仍等响应；完全关闭（挂断，`client_close`）在代理看到
时记，背压下也是（r3 E3）；其后已接受的上传仍写给 host（`host_write` 的偏移，r2 E2，R-301），host 的字节读后丢弃；host 的
半关闭（`host_eof`）不截断客户端剩余的上传。请求行解析出来时、该次读的字节转发之前写 `request`（O6）；`POST /v1/commands` 的
正文总读到其声明的结尾，与响应是否已结束无关（R-410），读完写 `command`（没有 kind 与 command_id 时写 `invalid`）。同一次读里
的多个流水线响应各自只消费其分帧的字节，余下的开始下一个（R-110；TUI 每个请求都发 `Connection: close`，
crates/hoh-client/src/client.rs:101-111）；没有请求在等的 host 字节记为 `stray`。SSE 响应的每个事件在完成它的字节转发时一行
`event`（未结束的分块里已完整的事件也记；`json` 表示 data 能否解析为 JSON，host 的事件总是 JSON：
crates/hoh-app/src/host/http.rs:1912-1922）。它从不记录头部的值（令牌不读）。SIGTERM、SIGINT、SIGHUP 或启动者结束
（PR_SET_PDEATHSIG）时写 `stop`，停止接受、结束转发（各自 `relay_end`），两个名字都还是记录的 inode 时换回（`swap_back`），删除
自己的 socket，写 `exit`：转发线程未在停止期限内回收、连接 host 失败、上传未送达（已接受的字节没有全部写给 host，或不全属于
完整的请求：例如还没有 CRLF 的请求行，r3 E3，R-406）或日志写入、flush 失败时以 1 退出（stderr 写出这些计数），否则 0。

**推导（P2）与模型（P3）。** `tui_path.derive(proxy_raw, driver_raw)`（`read_jsonl` 读的两份日志，不能解码的行为 null）先由
`load` 只核对通用不变量：日志是非空列表，每行是对象，`kind` 已声明，键恰是 `seq`、`mono_ns`、`kind`、可有的 `of` 与该种类的
字段，`seq` 等于行号，`mono_ns` 不减，`of` 指更早的、声明允许的种类的行，每个字段合其声明，`begin` 恰在第一行、`exit` 恰在
最后一行。然后每份日志按整轮的日志顺序只走一遍（`_Proxy`、`_Driver`），把每行放进模型：

- 代理：连接（`accept` 之后的 `connect`，读写偏移递增且写不超过读，`client_eof` 之后不再读，关闭的连接上没有请求）；请求
  （开始为其 `request` 行；头部、命令；`limit`、`after` 按 host 的语法与路由范围，重复的键为无效，Q5、R-308）；响应（头、
  `media`、正文偏移递增，`body_end`）；SSE 事件在其响应的正文字节之内（事件流、非 204、`id` 是高于流的 `after` 的序号、data
  不超过正文字节）；P4 的结束（下）；上传完成为第一个不小于该请求末字节偏移的 `host_write`；
- 驱动：运行绑定（`begin`、`proxy`、`child`、`tui`、`registered`：发布的 TUI 必须是生成的子进程（R-503），登记的必须是发布的
  （R-509））；阶段、输入（属于当前阶段，一次只等一个）、帧（属于在等的输入或阶段，跟在其输出块之后，`frame_index` 在整轮上
  计数，R-504）、结果与安静、核对与确认、收尾（`hangup`、`tui_exit`、`proxy_exit` 0、`exit` 0 紧跟代理的退出）。

放不下的行（顺序、归属、重复、矛盾、`stop`）即 `OBSERVATION_INVALID`，原因指出该行的 seq（`proxy line N (kind): …`、
`driver line N (kind): …`，R-500 至 R-502、R-504、R-505）；推导从不抛异常。跨日志的比较只在共享的 CLOCK_MONOTONIC 与 boot 上做，
每项注明使用它的判定：

| 比较 | 内容 | 使用它的判定 |
| --- | --- | --- |
| `run.boot` | 两份日志的 `begin` 同一 boot_id 与时间命名空间 | 全部（否则模型无效） |
| `run.proxy` | 驱动 `proxy` 行的身份是写代理日志的进程（代理的 `begin`） | 全部 |
| `run.window` | 代理日志在驱动的 `begin` 与 `proxy_exit` 之间，第一个连接不早于 `attach` | 全部 |
| `run.identity` | 驱动、TUI、代理是三个进程 | 全部；`detach_verdict` 另要求五次运行的驱动与 TUI 两两不同 |
| `attach.head_seq` | 附着窗口 [attach, 稳定时刻] 内开始的第一个 200 的 getRun 请求的 `body_end.watermark` | `cache_verdict`（INITIAL_REPLAY） |
| 命令与 Enter | 驱动日志的 Enter、退出、恢复与锁窗口对代理日志的命令尝试（开始、响应头、P4 的结束） | `detach_sample`、`detach_verdict` |

模型（`tui_path.Model`）是不可变的（frozen dataclass，元组）：`driver`、`tui`（登记的 TUI）、`proxy`、`boot` 即运行绑定，是
样本值的一部分；`attach`（开始、第一帧及其读时刻、稳定时刻、child_pid、head_seq）、`requests`（`Request`：连接、seq、种类、
方法、路径、开始、响应头、状态、结束与 `ended_by`、正文字节、limit、items、watermark、range、命令、上传完成）、`events`、`sent`、
`samples`（`Sample`：尺寸、ID、开始、可见、读时刻、frame_index、键、期望）、`detach`；无效时只有 `invalid`。转换函数只接受模型
（`attach_window`、`cache_facts`、`cache_verdict`、`command_facts`、`detach_sample`、`detach_verdict(runs)`、`input_samples`、
`input_verdict`，R-507；bundle 钉住它们的签名），无效时每个都给 `OBSERVATION_INVALID`。`detach_verdict` 只接受五次运行的模型的
元组，每个样本由它自己的模型构建（R-402、R-503），没有可以单独传递或改写的样本。

**P4：请求的结束（R-500）。** 正文结束的请求结束于 `body_end`；否则结束于请求行之后不再可能有响应的最早时刻：客户端的完全关闭
（`client_close`）、host 的 EOF 已传给客户端（`client_shut`，`ended_by: host_close`：之后不会再有字节到达客户端）或转发的结束
（`relay_end`，停止之后为 `proxy_stop`）。半关闭本身不结束任何请求。排空完成（上传最后一个字节写给 host）是它自己的行，只作
上传完成，从不作结束（第四轮 fin.py：host 的 FIN、客户端的完全关闭、然后 Enter，候选把结束放在排空处，判定为 PASS）。

**生命期。** 驱动启动的每个进程（TUI 及其 scope、代理）都按上文读回并登记；驱动以关闭 master（挂断）结束 TUI，等待子进程，
再以 SIGTERM 停止代理并收割；收到 SIGTERM/SIGINT/SIGHUP、必需谓词失败（计划步骤的 `require`）、观察无效、驱动自己的期限
（如第一帧 `--first-screen-s`）到期或出错时，写 `stop` 后走同一收尾，以 143 或 1 退出。TUI 启动之后驱动立即关闭自己的 slave
（R-200）：TUI 提前结束时 master 读到 EIO/HUP，驱动随即结束，不等第一帧的期限。驱动被 SIGKILL 时没有自己的收尾（驱动日志没有
`stop`、`exit`）：内核关闭 master（TUI 挂断），PR_SET_PDEATHSIG 让代理停止、换回名字并写 `exit`（R-202）。TUI scope 的读回
（lead 的 Q3-PAR 裁定，替换修复 2b 的至多 2 s 的单元状态轮询）：驱动结束之后立即读一次该单元 ControlGroup 的 `cgroup.procs`
（含子树；已删除的 cgroup 视为空），必须没有进程，没有时间上限；单元的结束由账本在关闭时的 scope 职责证明（每行已断言
`ended`）；此刻的单元状态只记录，不断言。

**组件测试（`m4measure_tui.rs`）。** 集成检查（`cargo test --workspace --test '*'`）不构建 `m4_measure` example，持久化扫描又拒绝
`#[path]` 模块与 `include!`，所以测试用运行它的 cargo 构建一次普通 example（`cargo build --workspace --locked --offline --example
m4_measure`，与工作区同一特性集，只编译 example 本身），再以 `m4_measure tui` 与 `m4_measure proxy` 两个角色运行它。
驱动测试由内嵌的 python 编排：私有 manager 与 slice、小项目的 host 与 Run（debug `hoh`，替身 agent）、`Private.launcher` 启动驱动、
`tui_path` 读回与登记；计划步骤的 `hold_ms` 让编排在输入之前以 TCOOFF 挂起 slave 的输出、`hold_ms` 后 TCOON 并记下
恢复时刻，所以输入的效果不可能早于该时刻到达 master。测试不提交（Run 的待答问题会把 Enter 当作回答）。每个断言都读两份日志的
行或 `tui_path.derive` 的模型与转换函数的输出（VIEW、PVIEW、SYNTH 三段内嵌 python），从不读存储的摘要；有效的真实日志还要通过
P5 的性质：语法生成的每个损坏都推导为 `OBSERVATION_INVALID`。设 `HOH_M4T10_RECORD`（目录）时，每次驱动运行的两份日志与视图
复制到其下。

| 测试 | 证明 |
| --- | --- |
| `t10s2_driver_input_sample_is_closed_loop_on_the_outer_clock` | 输入的 `out` 读时刻 ≥ 输出恢复时刻，可见时刻（`frame` 行）≥ 读时刻（O1）；计时器是驱动，不是 renderer；`tui_judge.start_identity` 为 PASS（R-114）；只有一个尺寸时 `input_verdict` 为 `OBSERVATION_INVALID`；帧的光标 `[22, 3]` |
| `t10s2_driver_resize_sample_ends_at_the_first_frame_of_the_new_size` | 调整尺寸的样本结束于新尺寸的第一帧（O3），`frame_index` 跨尺寸递增；`sent` 为 `{80x24: [], 180x40: [..]}`，`input_verdict` 为 `SAMPLE_COUNT`；没有正文页时 `cache_verdict` 为 `CACHE_UNOBSERVED` |
| `t10s2_driver_an_input_whose_effect_never_shows_is_sent_not_seen` | 上限内未显示的输入有 `timeout` 行、sent 非 seen，无样本；下一个键从屏幕上的草稿继续（`> ab`）；`input_verdict` 为 `SAMPLE_LOST`（80x24 缺 1）——真实的丢样本基线（R-508） |
| `t10s2_driver_a_doubled_key_is_seen_as_a_mismatch_not_a_pass` | 按两次的键显示 `> abb`：期望 `> ab` 的 `check` 失败，`stop` 为 `observation_invalid`，退出 1，模型无效并指出该 `check` 行（O2） |
| `t10s2_tui_runs_in_its_own_scope_with_the_pty_as_its_ctty` | TUI 在 `hoh-m4-tui-<exec>-1.scope`（slice 内，不是驱动的 scope）、会话首进程、控制终端与 fd 0-2 是 slave、`Cpus_allowed_list` 0-3；`registered` 行等于读回的 TUI、`child` 的 pid 是它（R-503、R-509）；模型的 `attach.head_seq` 来自 getRun；无 Enter 时 `detach_sample` 无 ID |
| `t10s2_driver_sigterm_leaves_no_scope_and_no_process` | 输入被挂起时向驱动发 SIGTERM：`stop` 为 `signal`、`exit` 143，挂起的输入既无 `outcome` 也无 `timeout`（R-108）；收尾行（挂断、TUI 与代理的退出、`swap_back`）与 Q3-PAR 的读回 |
| `t10s2_driver_a_failed_predicate_leaves_no_scope_and_no_process` | 必需输入未看到：`stop` 为 `predicate: …`，同一收尾，退出 1 |
| `t10s2_driver_a_first_screen_timeout_leaves_no_scope_and_no_process` | `--first-screen-s 0`：驱动自己的期限先到，日志没有 `tui`、`registered`、`input` 行；同一收尾，退出 1；Q3-PAR：驱动结束之后 TUI scope 的 cgroup 立即没有进程 |
| `t10s2b_driver_a_doubled_ctrl_j_is_retracted_at_the_next_input` | 真实 PTY 上按两次的 Ctrl+J：其后 Backspace 的核对（期望 `> ka`）失败，模型无效、没有样本（O2） |
| `t10s2b_driver_a_tui_that_ends_early_ends_the_driver_at_once` | `--hoh /bin/false`：`hangup` 距 `attach` 不到 10 s（第一帧期限 20 s），`tui_exit` 为 1（R-200） |
| `t10s2b_driver_sigkill_leaves_the_host_socket_restored_and_no_process` | 向驱动发 SIGKILL：驱动日志没有 `stop`、`exit`、`hangup`，代理日志以 `exit` 0 结束、名字换回，模型无效，之后全部结束（R-202） |
| `t10s2_proxy_a_page_is_in_flight_from_its_request_start_to_its_body_end` | 上游在响应头后 400 ms 才发正文：推导的结束 − 响应头 ≥ 300 ms，`ended_by: body`，不早于正文写出之前读的时刻（R-115）；query、range、items |
| `t10s2_proxy_records_the_end_of_a_page_the_client_abandoned` | 客户端读到 1000 字节后关闭：等 `client_close` 行（屏障，R-115），结束即该行的时刻、`client_close`，正文字节 1000 |
| `t10s2_proxy_passes_every_byte_unchanged` | 300 000 字节的分块响应与请求逐字节一致 |
| `t10s2_proxy_records_each_command_id_as_sent` | 同一 ID 的两次与另一 ID：`command` 行为 `[c1, c1, c2]` |
| `t10s2b_proxy_a_relay_blocked_by_back_pressure_ends_at_stop_with_its_record` | 客户端不读、host 发 4 MiB：停止在 2 s 内，在途请求 `proxy_stop`、无 `body_end`、已转发字节 > 0，每条连接的 `relay_end` 在 `stop` 之后，`exit` 0（R-104） |
| `t10s2b_proxy_a_log_that_cannot_be_written_makes_the_exit_non_zero` | `--log /dev/full`：退出 1，stderr 计入日志错误（R-104） |
| `t10s2b_proxy_logs_a_request_start_before_forwarding_it` | host 收到请求时日志已有它的 `request` 行，其后才有 `host_write`（O6） |
| `t10s2b_proxy_a_full_close_after_a_half_close_ends_the_request_at_that_close` | 客户端半关闭后再完全关闭：`client_close`，无响应头（R-109） |
| `t10s2b_proxy_a_host_half_close_does_not_cut_the_upload` | host 发完响应并半关闭后，客户端剩余的上传仍到达 host（R-109） |
| `t10s2b_proxy_parses_pipelined_responses_in_one_read` | 两个响应头在一次读中：正文字节 `[3, 262145]`，都 `body`（R-110） |
| `t10s2b_proxy_counts_the_bytes_of_a_chunk_cancelled_midway` | 分块中途取消：字节 1000、`client_close`、无 `body_end`（R-111） |
| `t10s2b_proxy_ends_a_chunked_body_after_its_trailers` | trailer 之后才有 `body_end`，字节 3（R-111） |
| `t10s2b_proxy_records_an_event_inside_an_unfinished_chunk` | 未结束的分块里已完整的事件有 `event` 行（R-111） |
| `t10s2b_proxy_reads_each_event_once_across_byte_splits` | 逐字节转发的注释、CRLF/LF、多行 data、跨两个分块的事件：`[(41, 4), (42, 1)]`（R-116） |
| `t10s2b_fix2_proxy_an_upload_before_a_full_close_reaches_the_host` | 客户端写完请求立即完全关闭，10 次：host 每次收到全部字节，上传完成不早于开始（r2 E2，R-301） |
| `t10s2b_fix2_proxy_an_upload_it_could_not_deliver_is_truncated` | host 不读、客户端写 400 kB 后关闭：停止在 2 s 内，`exit` 1，模型无效（r2 E2） |
| `t10s2b_fix2_proxy_a_connect_to_a_full_listen_queue_ends_at_stop` | host 的 listen 队列满：等待连接的两个转发在停止时 2 s 内结束，各有 `connect_failed`（`proxy_stop`），`exit` 1（r2 E2，R-307） |
| `t10s2b_fix2_proxy_an_event_that_is_not_json_makes_its_request_invalid` | data 不是 JSON 的事件：模型无效并指出该 `event` 行（R-313） |
| `t10s2b_fix2_proxy_a_chunk_framing_error_keeps_framing_error` | 分块格式错误：其响应的一行 `invalid`（`chunk framing`），模型无效（R-310；第一轮的 `framing_error` 标志随摘要记录消失） |
| `t10s2b_fix2b_proxy_records_the_repeated_query_keys` | `query_repeated` 为解码后重复的键（`[]`、`["limit"]`、`["after"]`，r3 V3，R-412），重复的键使模型无效（fix 2b Q5） |
| `t10s2b_fix3_proxy_a_full_close_ends_its_request_at_the_close_not_the_drain` | 客户端写 300 kB 的 SendInput、半关闭再关闭，host 300 ms 后才读，5 次：推导的结束早于排空开始、`client_close`，上传完成不早于 host 的读（r3 E3，R-403） |
| `t10s2b_fix3_proxy_a_close_under_back_pressure_ends_its_request_at_the_close` | 客户端非阻塞写 4 MB 的 SendInput、背压下关闭，3 次：`client_close` 行在排空开始之前、客户端的文件结束在其后，host 收到写出的全部字节，`exit` 1、日志无效（正文被截断，没有可推导的请求，所以钉住的是 P4 所依据的那一行，不是推导的结束）（r3 E3，R-403） |
| `t10s2b_fix3_proxy_accepted_bytes_without_a_request_are_truncated` | 没有 CRLF 的请求行后关闭：`exit` 1，没有行含该字节（r3 E3，R-406） |
| `t10s2b_fix3_proxy_a_command_body_after_an_early_response_is_read` | host 在正文最后 20 字节之前回答：`command` 行仍是 `SendInput`/`m4-early`（r3 E3，R-410） |
| `t10s2b_fix4_detach_baseline_a_busy_writer_passes` | 真实基线（R-508）：五次真实代理运行，SendInput 跨过 Enter、响应在其后：`detach_verdict` PASS |
| `t10s2b_fix4_detach_baseline_an_idle_writer_is_not_busy` | 真实基线：host 在 Enter 之前已回答：`OBSERVATION_INVALID`（`no SendInput outstanding at the Enter`） |
| `t10s2b_fix4_p4_a_command_nobody_can_await_is_not_a_busy_writer` | P4（R-500，第四轮 fin.py）：host 的 FIN 已传给客户端、客户端完全关闭、然后 Enter、然后排空：请求结束于 `host_close`、早于 Enter，上传完成晚于 Enter，没有在途的 SendInput，五次运行的判定不是 PASS |
| `t10s2b_fix4_cache_baselines_pass_and_an_sse_drop_replays` | 真实基线：getRun（水位 5）、正文页、只有水位之后的事件：`cache_verdict` PASS；SSE 断开后从 0 重连、再收到带文字的事件 1-3：`INITIAL_REPLAY` |

脱离与缓存的真实基线用真实的代理日志（脚本化的 host 与真实的 `m4_measure proxy`），驱动日志由 SYNTH 按语法围绕它生成（Enter、
恢复与锁窗口在 S2-B 的驱动里没有来源：S3-A）。

**bundle（`tests/bundle/test_m4measure_tui.py`）。** `T10S2BFix4Logs` 钉住两个生产者的种类、字段与 `of`（存储的摘要即多出的字段
或种类）、R-509 的单一投影与 `load` 的通用不变量；`T10S2BFix4Generator`（P5）：`tui_path.corruptions(raw, producer)` 只读
`BASE` 与 `GRAMMAR`，对日志的每一行生成删除、重复、与下一行互换、`mono_ns` 越过下一行、`of` 指向不允许的种类与之后的行、每个
声明字段的错误类型与每个越界值；完备性测试要求每个声明的种类与字段都有其损坏，并以改过的声明证明生成器只读声明；性质测试要求
有效日志的每个损坏都推导为 `OBSERVATION_INVALID`。`T10S2BFix4Derivation`：有效日志推导出的模型、模型不可变且绑定其运行、登记的
TUI 即生成的子进程（R-503）、P4 的三种关闭次序（R-500）、放不下的行指出 seq（第四轮 own.py 中仍可表达的情形，R-501、R-502）、
帧与输入在整轮上的顺序（p95.py，R-504）、计数到声明上限仍可推导（R-505）、跨日志比较。`T10S2BFix4Converters`：每个转换函数
只接受模型（签名钉住，R-507）、在有效模型上的精确输出、每尺寸 1000 个输入为 PASS 而丢一个为 `SAMPLE_LOST`、五次运行的
`detach_verdict`、无效模型上都为 `OBSERVATION_INVALID`。修复 1 至 3 的摘要模式测试（`T10S2BTuiPathFacts`、`T10S2BFix1Facts`、
`T10S2BFix2Boundary`、`T10S2BFix3Schema`、`T10S2BFix3Converters`）随其记录一起消失；仍适用的性质在上面的类中重写，修复 1 的性质在 `T10S2BFix4Fix1Properties` 中按日志重写：放弃的页在途直到 P4 的结束（客户端完全关闭）、页从请求行起在途而不是从响应头起（Y8）、推导出的每个值决定缓存判定（Y1 回放、Y2 范围、Y5 条数、Y6 字节）、没有 `limit` 的描述页读路由默认值 100 而 host 拒绝的 limit 无效（R-112、R-308）、丢了请求行或连接失败的证据无效（R-104）、命令尝试按 id 归组且同一 id 名字须一致（R-304）、被切断的尝试没有响应时刻而其重试跨过 Enter 时五次运行 PASS（Y4）。

**修复 4 的具名变异。** 每个变异在本工作树中写入或构建，运行后按 sha256 逐字节还原（2026-12-13，证据在 `.hoh-dev/self-tests/m4t10/s2b-fix4/`）。`tui_path.py` 的变异在 bundle 通道中跑上面的五个类：`M4-S`（存储的摘要被再读（代理的 `exit` 行带回请求数、推导核对它））被 `test_s2b_fix4_a_counter_at_its_declared_maximum_derives`、`test_s2b_fix4_a_descriptor_page_without_limit_reads_the_route_default`、`test_s2b_fix4_a_line_the_pass_cannot_place_names_its_seq`、`test_s2b_fix4_an_abandoned_page_is_in_flight_until_its_close` 等 19 个测试 杀死；`M4-B`（运行绑定可赋值（`Model` 不冻结））被 `test_s2b_fix4_the_model_is_immutable_and_binds_its_run` 杀死；`M4-F`（帧序号按尺寸重置）被 `test_s2b_fix4_the_valid_logs_derive_the_model` 杀死；`M4-P4`（P4 的结束取排空（没有正文结束的请求若上传更晚完成则结束于排空））被 `test_s2b_fix4_p4_a_request_ends_when_no_response_can_still_come` 杀死；`M4-X`（转换函数多一个参数（`attach_window(m, raw=None)`））被 `test_s2b_fix4_each_converter_takes_only_the_model` 杀死；`M4-G`（生成器跳过一个种类（`event`））被 `test_s2b_fix4_every_declared_kind_and_field_has_its_generated_corruptions`、`test_s2b_fix4_every_generated_corruption_of_the_valid_logs_is_observation_invalid`、`test_s2b_fix4_the_generator_reads_only_the_declaration` 杀死；每个都按 sha256 逐字节还原。 组件测试（两次槽位会话）：`M4-P4` 被 `t10s2b_fix4_p4_a_command_nobody_can_await_is_not_a_busy_writer`（结束早于 Enter）与 `t10s2b_fix3_proxy_a_full_close_ends_its_request_at_the_close_not_the_drain`（结束早于排空）在两次会话中都杀死；`t10s2b_fix3_proxy_a_close_under_back_pressure_ends_its_request_at_the_close` 不杀死它（该日志无效，没有可推导的请求）。Q3-PAR：`M-Q3a`（修复 2b 的变异：scope 的命令忽略 SIGHUP，留下脱离的 `setsid sleep 29.5`）被 `t10s2_driver_sigterm_leaves_no_scope_and_no_process`（两次会话）与 `t10s2_tui_runs_in_its_own_scope_with_the_pty_as_its_ctty`（第二次会话）的 cgroup 读回杀死（驱动结束之后 scope 里还有那个进程）；`t10s2_driver_a_first_screen_timeout_leaves_no_scope_and_no_process` 在第一次会话由收尾杀死（TUI 被 SIGKILL），第二次会话中存活（`--first-screen-s 0` 的挂断可以早于 scope 的命令启动它留下的进程，取决于时序）。`M-Q3b`（留在 scope 里的进程：一个脱离进程等 TUI 结束后再留 1.5 s，按构造会在旧的 2 s 轮询之内清空并停止；未对旧轮询实测）在两次会话中被这三个测试都杀死（第一屏超时测试第一次由 cgroup 读回、第二次由收尾杀死，另外两个由 cgroup 读回）。

example 自身的单元测试（`cargo test --workspace` 运行 `m4_measure` 的 `#[cfg(test)]`）以伪 PTY 流与 Ratatui 的真实帧（同版
`CrosstermBackend`；r2 起还有同一个 Ratatui 终端逐帧绘制的增量差异，`screen::testing::Tui`）证明 r2 F1、F2：增量帧逐字节喂入时
谓词只在帧结束处成立，不在差异中途光标到达期望列处（评审的 `ab` 情形），也不在差异里移到期望位置的光标定位处
（`t10s2b_fix2_an_incremental_frame_holds_only_at_its_frame_end`）；输入在含其帧结束的那块输出处看到
（`t10s2b_fix2_an_input_is_seen_at_the_chunk_that_ends_its_frame`）；撤回时期望行与光标、首次看到与撤回时的帧都在日志里
（`t10s2b_fix2_a_retraction_keeps_the_expected_line_cursor_and_both_states`）；调整到当前尺寸在构建计划时拒绝，只改宽度的调整只在
其后的 `CSI 2J` 之后的帧结束处看到（`t10s2b_fix2_a_resize_is_seen_only_at_a_frame_after_its_clear`）；输入末尾 TUI 结束为
`OBSERVATION_INVALID` 且安静结果是 `settle` 行（`t10s2b_fix2_an_eof_at_an_inputs_end_is_observation_invalid`）；`out` 行在自己的
解析时刻旁保留块的读时刻（`t10s2b_fix4_a_chunk_line_keeps_its_read_time_beside_its_parse_stamp`，替换修复 2 的屏幕记录
`mono_ns` 测试：屏幕记录已不存在）；`hide` 帧结束不满足任何谓词、其后的 `show_cup` 帧满足
（`t10s2b_fix3_a_hide_frame_end_never_satisfies_a_cursor_predicate`）；最后的光标定位单独成块时，含它的那块之后仍有该帧结束的
`frame` 行（读时刻、解析时刻、所属输入、光标，`t10s2b_fix3_a_frame_end_alone_in_its_chunk_has_its_screen_record`，LEAD-S2B-301）。
它们还证明 O1-O5：解析时刻而非读时刻、上限按解析时刻核对、写入在样本之内、写入之前读到的字节不算、旧顶行加未完成 CSI 与写前
文本加写后 SGR 不算、分两块到达的双键在下一个输入与尺寸末尾被发现、调整尺寸结束于新尺寸的完整一帧（`screen.rs` 的帧测试：
Ratatui 新尺寸帧在光标移回编辑行之前的每个前缀都不通过）、`ab` 与 `ab ` 由光标区分、Quiet/Cap/Eof、第一帧不安静时没有稳定
时刻、写入成功即 sent、默认计划每个 Enter 提交唯一草稿、计划规则；`proxy.rs` 的单元测试证明增量去分块与 R-201。

**限度与未做。** 默认计划不含翻页（顶行的期望由 S2-C 的负载给出）；锁轮询、Enter 与恢复时刻属 S3-A（语法已声明其行，S2-B 的
驱动不写，所以脱离与缓存的真实基线的驱动一半由 SYNTH 生成）；按尺寸 ≥1000 个输入、百万库克隆与 100 MiB 块属 S2-C。请求正文只认
`Content-Length`。`detach_sample` 的回看窗口 1 s 假定同一运行里两个脱离样本的命令相隔 1 s 以上（S3-A 每个样本一个新 TUI 与它自己
的代理日志）。计划只用可打印 ASCII（R-113：宽字形与组合序列的判定不在本驱动的可靠范围内，不改 vt100）；编辑行只显示光标所在行，
所以多行草稿的输入只在回到单行时确认（Ctrl+J 必须紧跟 Backspace）。

**r5 阶段 A（修订 2）：生产者的状态机（DC-T10S2B-OBS r5 M1/M2，设计第 1 轮 R-700..R-717，先评审规格再实现）。**
`tui_machines.py` 把两个生产者写日志的状态机写成数据：代理一侧是 `proxy` 进程、每个 `accept` 一个 `connection` 及其三个正交区域
（`upload`、`download`、`client`）、每个请求行一个 `request`、每个响应头一个 `response`；驱动一侧是 `run`、`attach`、每个阶段一个
`phase`（第一个阶段由 `release` 之后的 `phase` 行打开为 `open`，后续阶段打开为 `awaiting_resize`）、每个输入一个 `input`。S3-A 的
`enter`、`restore`、`lock_held`、`lock_free` 保留语法名与路由、没有任何行（Q9，“拒绝的种类”表），修订 1 的 `detach` 与 `lock` 两台
机器删除。每一行是一个（机器，状态，种类）的允许转移：命名守卫全部成立才走，下一状态（“拒绝”即生产者能写这一行、证据却因此
无效），命名效果，它打开的实例，以及在 `dcc327ed` 上写这一种类的生产者代码（写入点；合并的拒绝行同时列出其余写入点）和把它带到
该状态的调用处（经由）。同一（机器，状态，种类）的几行以第一个守卫（选择子）区分。没有行的（状态，种类）默认拒绝；到生产者的
终止行 `exit` 时，每个实例必须处在其机器允许的终止状态且终止守卫成立。守卫与效果在本阶段只是带一句契约的桩（调用即
`NotImplementedError`）；阶段 B 的通用解释器按契约实现它们，替换 `_Proxy` 与 `_Driver` 的接受代码。跨日志守卫读代理日志的派生输出，
所以代理的机器先走。模块不导入 `tui_path`、不做 I/O；下面的表由 `markdown()` 生成，`tests/bundle/test_m4measure_tui_machines.py`
比较两者，并检查每行的机器、状态、种类、守卫、效果都已声明，每个语法种类都有路由和行（拒绝的种类有路由、无行、无写入点），
每台机器有终止状态，每个引用指向写该种类的那一行，写入点就是生产者全部的写日志调用，每个新字段只声明一次、被某个守卫读到、
并出现在其种类每个写入点的生产者改动里，每个物理上限引用决定它的代码。

修订 2 对设计第 1 轮各项的处理（括号内为表中的守卫与新字段）：

- 读与解析同步（R-700）：一次读的字节在它的 `client_read` 行之后立即解析，连接的上一行是 `client_read` 或解析行（`in_feed`）；
  请求行、头与命令正文各由补全它的那次读写出（`request_line_completed_by_read`、`head_completed_by_read`、
  `command_completed_by_read`：`R_prev < at + 长度 <= R`，新字段 `request.line_bytes`、`request_head.head_bytes`）；下一请求行之前
  上一请求的头与命令已解析（`previous_request_complete`）。
- 物理上限（R-701，“上限”表）：一次客户端读不超过 READ_BUF，只在待写少于 PENDING_MAX 时读（`read_within_buffer`、
  `read_with_room`），一次 body 增量不超过 WRITE_MAX（`body_increment_within_write`；代理改为每次写客户端至多 WRITE_MAX 字节，
  proxy.rs:1073 的行为改动；修订 3 撤销此改动，见下），一块终端输出不超过 CHUNK_MAX，一块的帧数受 CSI_MIN 限制（`chunk_within_buffer`、
  `frames_within_chunk`）；请求行、头、命令、事件与 JSON 事实按最短编码核对（`request_line_minimal`、`head_minimal`、
  `command_minimal`、`event_minimal`、`event_json`，`json_facts_from_body` 把 items 与 watermark 合在一个最短对象里、按
  `min(offset, KEEP_BODY)` 核对）。
- 临时响应（R-702）：100..199（101 除外）的头被代理跳过、从不记录（`final_status`）。
- 无体与 JSON 事实（R-703）：见上；无体响应的 `body_end` 紧跟其头且不带事实（`follows_its_head`、`no_json_facts`）。
- SSE（R-704）：事件记录它在解码正文中的起止偏移和之前跳过的注释、空行字节（`event.start`、`end`、`skipped`），由其 body 增量
  补全（`event_completed_by_increment`），与上一事件连续（`event_contiguous`），id 是规范十进制且递增（`event_id_advances`）；
  正文结束与中断时的尾段（`body_end.tail`、`relay_end.tail`，`sse_tail_closes`、`cut_tail_closes`）使删去首个或末个事件都可见。
- 中继结束（R-705）：`relay_end` 记录原因与仍排队的交换数（`relay_end.cause`、`pending`；`relay_end_cause_consistent`、
  `pending_matches`）；客户端 EOF 之后把上传排空的那一轮必须写 `host_shut`（`no_shut_due`、`shut_obligation_met`）；两个方向都
  关闭之后没有 `client_close`（`close_via_consistent`，`client_close.via` 区分 hangup、read_error、write_error）。
- 关闭与上传（R-706）：HUP 关闭不等于客户端离开（离开是 HUP 加上传 EOF，或读写错误：`client_not_gone`）；HUP 之后读到的缓冲
  请求、主机 FIN 之后的上传、主机 EOF 时结束的 close 分帧正文、命令正文读完之前的早到响应都接受（`end_as_framed`、
  `close_end_adjacent`）；响应头记录实际分帧与长度（`response.framing`、`length`，`framing_consistent`），完整的 length 正文一定有
  `body_end`（`open_only_if_unfinished`）。
- S3-A 种类（R-707）：见上。
- 草稿重放（R-708）：按草稿重放核对 expected 与 single_line（`input_replays_draft`），按键改变编辑行（`key_changes_line`）、编辑行
  放得下（`line_fits_editor`）、Ctrl+J 后紧跟 Backspace（`ctrl_j_then_backspace`、`no_ctrl_j_open`），非末阶段以空草稿结束
  （`draft_is_empty`）。
- 首次命中（R-709）：outcome 只指向等待中第一个满足谓词的帧（`is_first_hit`），有命中就没有 timeout（`no_hit_seen`），命中之后
  与截止之后都不再接收块（`no_hit_pending`、`wait_not_expired`）；seen、late、premature 由块的读时刻、帧的时刻与上界决定，删除
  `outcome.status`。
- 链检查（R-710）：check 的 `ok` 等于当前期望的谓词在最后一帧上的值（`check_agrees_with_last_frame`），按键的谓词在按键之前不
  成立（`predicate_not_on_screen`）。
- 整屏与翻页（R-711）：帧记录行数、清屏计数、首末行令牌与翻页谓词的目标行文本（`frame.rows`、`clears`、`top_ok`、`status_ok`、
  `target`；`target_within_rows`），resize 记录按键之前的清屏基准（`input.after_clear`，`resize_baseline`），翻页键记录按键时的行文本
  （`input.pre_text`）。
- 身份与次序（R-712）：代理的 `begin` 在驱动的 `plan` 与 `proxy` 行之间（`proxy_begun_before`），驱动、TUI 子进程与代理的 pid 两两
  不同（`pids_distinct`）。
- 输出块与安静（R-713）：读时刻非递减（`reads_in_order`）；settle 记录自己的开始（`settle.start_ns`，`settle_start_in_place`），
  安静窗口与 5 s 上限都按开始与最后一次进料核对（`quiet_after_last_feed`、`quiet_within_cap`）。
- 收尾（R-714）：`hangup` 关闭了 master（`master_closed`），TUI 未被强杀（`not_killed`），信号有效（`signal_valid`）；正常挂断时
  TUI 的 exit=129 接受。
- 尺寸与计划（R-715）：尺寸不小于 80x12（`size_at_least_minimum`），只排除相邻的相同尺寸（`size_differs_from_previous`，A→B→A
  接受），bound 与 settle 是整毫秒、首屏上限是整秒（`plan_in_whole_units`，新字段 `plan.first_screen_ns`，`visible_within_first_screen_bound`），
  unit 以 `.scope` 结尾（`unit_is_scope`）。

新字段与生产者改动：“新字段”表列出阶段 B 给 11 个种类新增的 21 个字段（以及删除的 `outcome.status`），“生产者改动”表列出每个
写入点（file:line）要加的字段和一处行为改动。阶段 A 不改生产者，阶段 B 实现它们；同一清单在
`.hoh-dev/self-tests/m4t10/s2b-r5a2/producer-changes.md`。

符合性（R-716）：proxy.rs 有 30 个写入点，tui.rs 有 22 个（screen.rs 不写日志，只计算 tui.rs:1089 记录的帧事实）。写入点可能
处在的 78 个（机器，状态）中 71 个有行，7 个在“无行”表里说明（只在 `connect_failed` 或驱动的 `stop` 之后才到达，那时证据已在
更早的 seq 被拒绝；包括 tui.rs:765 在没有代理和 TUI 时从 `hung_up` 直接退出的失败路径），没有 MISSING，也没有引用未声明写入点
的行；proxy.rs:664 的空命令只进入 `invalid`。生产者能写出、却被表拒绝的序列列在“生产者能写、表拒绝”表里，各附理由。修订 1 的
`follows_begin`、`follows_release`、`follows_its_phase` 删除：所在状态里没有别的行，插入的任何行都先被别的守卫或缺行拒绝，它们
不能单独拒绝任何轨迹。

桌面检查（R-717，隔离）：`.hoh-dev/self-tests/m4t10/s2b-r5a2/walker.py` 只导入本表，按名字和一句契约实现每个守卫；修复 4 的真实
日志按阶段 B 的字段加注（取与生产者一致的最宽松值，标为 ANNOTATED）。209 个用例：设计第 1 轮与 r5 的每个反例
（R-600..R-609、R-700..R-717）、每个未被它们覆盖的守卫各一个负例（M7）、真实日志 dr1–dr5 与 ctrlj（dr4 与 ctrlj 是失败的检查，
作为负例）、17 份代理日志和生产者可写的正例。每个负例在声明的 seq 被指名的守卫或缺行拒绝；去掉这些目标（守卫当作成立、拒绝行去掉或补一行、补终止
状态）之后接受；多目标用例中每个目标单独去掉仍然拒绝。M7 的覆盖由此给出：59 条允许行都被接受轨迹走到，7 条拒绝行都在负例
声明的 seq 命中，131 个守卫中 122 个是某个负例的目标，其余 9 个是互补的选择子（两支都被接受轨迹走到）。

**r5 阶段 A（修订 3）：原子组、编码器与读关系（设计第 2 轮 T10S2B-R-750..R-761）。** 修订 3 不改解释器、不改生产者，只改
`tui_machines.py`、它的一致性测试与本段。修订 2 中按形状逐条加的守卫由三类数据取代：

- 原子组（S1，“原子组”与“多行写入路径”表）：生产者在两次回到 poll 或读循环之间写多行的每条调用路径都是一个组，成员有序（种类、
  字段过滤、选择子，`when` 为 must、opt 或一个“到期”守卫：恰在它成立时写），带生产者行号。组的第一行之后，同一范围（连接或整个
  日志）的下一行必须接续该组（更后的成员，或可重复成员本身），直到没有 must 成员、也没有到期成员欠着才能结束；循环组（中继的
  一轮，proxy.rs:990-1137）结束后开下一轮。不接续也不开组的行，若是 `bound` 成员（只在组内写）或到期规则不成立的到期成员，即
  拒绝。成员的 `terminal` 只指 `relay_end`：一次 break 结束这一轮，同一成员的其他种类（`host_eof`、`host_write`）不结束。12 个组：
  `relay_round`（13 个成员，循环顶的三种 break、poll 错误、客户端读及其解析、HUP 关闭、一次客户端写及其解码出的转发行、主机读、
  一次主机写、主机错误 break、到期的 `host_shut`、主机 EOF 时 close 分帧的 `body_end`、到期的 `client_shut`）、`length_end`、
  `bodiless_end`、`close_end`、`connect_failed`、`proxy_end`、`driver_start`、`chunk`、`attach_end`、`settle_check`、`chain`、
  `finish`。“多行写入路径”表列出 22 条路径，12 条有组，其余 10 条各引用把它的写分开的 poll、读或线程边界。R-750（定长正文补全之后
  必须紧跟 `body_end`）、R-751（close 分帧结束后紧跟 `client_shut`）、R-752（循环出口与动作次序）、R-758（回收两个子进程之后不再
  写检查）都由组得出；删除的守卫：`no_shut_due`、`shut_obligation_met`、`close_end_adjacent`、`all_accepted_written`、
  `follows_its_head`、`no_hit_pending`、`outcome_follows_its_chunk`、`frame_follows_chunk`、`frames_within_chunk`、
  `body_increment_within_write` 以及驱动的 `follows_*`。
- 编码器（S2，“编码器”表）：每种产物一个纯函数给出最短字节数，所有尺寸守卫调用它（“守卫”表的“调用”列）：请求行
  （`enc_request_line`，含 `+`、`&`、键中 `=`、`%XX` 与 CRLF 的转义）、请求头（`enc_request_head`，`Content-Length: n` 至少 17+位数、
  `Range: bytes=a-b` 至少 15+位数）、命令 JSON（`enc_command`，字符串转义）、响应头、SSE 事件（空 id 是 3 字节的 `id` 行）、JSON 页
  事实、帧结束（show_cup 至少 CSI ?25h 加 CUP，9 字节；hide 6 字节）与屏幕下限（`enc_screen_floor`：上一帧下限加本帧结束加每次
  CSI 2J 4 字节，且不小于块起点加 1）。R-753 与 R-756 由此得出。阶段 B 的生成式交叉核对（每个编码器对照生产者自己的解析器或
  写出器）列在“编码器”表与 `CROSS_CHECKS`。
- R-754：无体响应的 `body_end` 的 items 与 watermark 为 null，tail 按 `sse_tail_closes`（SSE 为 0，其他为 null）。R-755：每个安静与
  上限守卫的下界取 settle 开始、最后一个 `out`、最后一个 `frame` 中最晚者。R-757：帧与输入记录是一个一致快照
  （`frame_snapshot_consistent`、`input_facts_by_key`）。
- Q1–Q3（“新种类”“新字段”“生产者改动”表）：Q1 撤销 WRITE_MAX 的行为改动，代理在 proxy.rs:1073 记一行 `client_write`（`n` 为
  `writable` 返回的字节数，`pending` 为写后的 `down.pending`），转发行 `response`、`body`、`stray` 带 `write`（所属写的 seq），同一次
  写的增量和不超过 n（`write_covers_increments`）；Q2：`host_eof.pending` 与每次客户端写后的 `pending`（`eof_pending_consistent`、
  `down_pending_accounts`）；Q3：输出读到早结束时驱动写自己的原因，`timeout` 只在截止时刻写（tui.rs:1108 的行为改动）。
- R-761：“新字段”表的“读取者”列即 `READS`：每个（生产者，种类，字段）被哪些守卫、效果与组规则读到，测试核对它与声明一致。

修订 3 的数目：11 台机器、49 个状态、67 行（60 允许、7 拒绝）、129 个守卫（15 个选择子）、47 个效果、14 个上限、12 个组
（47 个成员）、22 条多写路径、8 个编码器、1 个新种类、27 个新字段、19 项生产者改动。符合性：52 个写入点加 1 个计划写入点
（proxy.rs:1073 的 `client_write`），每个可能的（机器，状态）都有行或在“无行”表里，没有 MISSING，没有引用未声明写入点的行。

桌面检查（修订 3，证据在 `.hoh-dev/self-tests/m4t10/s2b-r5a3/`）：`walker.py` 只导入本表，组按数据通用执行，尺寸守卫调用编码器，
每次读字段按读者记录。评审的 97 个设计第 2 轮探针（`probes.tsv`）、首轮 83 个与历史 79 个输入（`round1.tsv`、`historical.tsv`）
与评审的判决逐例一致：生产者不可写的都在所述行被拒绝，可写的都接受（Q1 之下单次写 65537、98304、131072 字节接受）。桌检用例
包括修订 2 的 209 个（按修订 3 的编码器重新加注、补上 `client_write`，删去的守卫换成接替它的组成员或编码器守卫，R-760 的两个
底座重建为重复的合法正偏移与“上一帧 clears=1、基准 0”）、97 个探针、手工的 Q1/Q2/R-752 单目标负例与变异搜索找到的单目标负例。
每个用例的底座先通过 `tui_path` 的语法层（新字段按声明核对后投影掉，`client_write` 按新种类核对后去掉）；每个负例在所述行被
拒绝，去掉全部目标后接受，多目标时每个目标单独去掉仍拒绝、单独保留也拒绝。没有单目标负例的守卫与组规则逐个给出保留单目标
仍拒绝的用例或可核对的理由（`desk-check.md`）。

<!-- tui_machines:begin -->
<!-- generated from scripts/product/m4measure/tui_machines.py (AT dcc327ed); do not edit by hand -->

| 机器 | 生产者 | 状态 | 初始 | 实例 | 终止时允许 | 终止守卫 | 说明 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `proxy` | proxy | init, listening, stopping, restored, exited | init | 每份日志一个 | exited | — | The proxy process: begin, accepts until the stop, the names exchanged back, exit (proxy.rs:229-345). |
| `connection` | proxy | accepted, relaying, ended | accepted | 每个打开行一个 | ended | — | One client connection (its accept seq): connect, byte offsets R (accepted), R_prev (before the last read) and W (written to the host), requests cut in order in each read's parse, the client writes and the download's pending bytes, the relay's end and its cause (proxy.rs:938-1140). |
| `upload` | proxy | open, eof, shut | open | 每个打开行一个 | open, eof, shut | — | The client-to-host direction of a connection: the client's end of file, then passed on to the host. |
| `download` | proxy | open, eof, shut | open | 每个打开行一个 | open, eof, shut | — | The host-to-client direction: the host's end of file, then passed on to the client (bytes read before the end of file are still forwarded in `eof`). |
| `client` | proxy | open, closed | open | 每个打开行一个 | open, closed | — | The client's full close (hang-up, a failed read or write: its `via`), logged once (proxy.rs:965-971); after a hang-up the bytes already in the socket are still read and parsed until its end of file. |
| `request` | proxy | line, awaiting_body, uploading | line | 每个打开行一个 | uploading | upload_delivered | One request (its request seq): its line, its head (the interval [at, at + length) of the connection's bytes), a command's body read to its end, its upload delivered to the host; its P4 end set once. |
| `response` | proxy | open, bodiless, ended | open | 每个打开行一个 | open, ended | open_only_if_unfinished | One final response head forwarded whole (its response seq) and its framing: its body and SSE events while open, its body end; open at the terminator only when the relay ended first. |
| `run` | driver | init, begun, planned, proxy_ready, released, first_phase, attached, hung_up, tui_reaped, proxy_reaped, exited | init | 每份日志一个 | exited | — | The driver process: begin, plan, the proxy ready, the release, the first phase and the attach, chunks while attached, then hangup, TUI reaped, proxy stopped and reaped, exit (tui.rs:727-766, 1388-1421); the replayed draft, the last frame and the awaited point are its variables. |
| `attach` | driver | spawning, spawned, first_screen, stable, published, registered, checked | spawning | 每个打开行一个 | checked | — | The attach (its attach seq): the child, the first screen (the first frame where its predicate holds), its quiet settle, the TUI published and registered, then checked as the first expectation (tui.rs:868-895, 1046-1069). |
| `phase` | driver | open, awaiting_resize, settled | open | 每个打开行一个 | settled | phase_close_checked | A size's phase (its phase seq): the first opens open, a later one awaits its resize first; its frames when no input awaits, its inputs, its quiet settle followed by the chain check (tui.rs:902-926). |
| `input` | driver | awaiting, seen, late, timed_out, settled, checked | awaiting | 每个打开行一个 | checked | — | One input (its input seq): sent, its frames, its first hit (seen or late) or timeout, the settle a late or timed-out input owes, the check it owes (tui.rs:1284-1385). |

| 生产者 | 种类 | `of` 路径 | 机器 | 实例 |
| --- | --- | --- | --- | --- |
| proxy | `begin` | — | `proxy` | one |
| proxy | `accept` | — | `proxy` | one |
| proxy | `connect` | accept | `connection` | last |
| proxy | `connect_failed` | accept | `connection` | last |
| proxy | `client_read` | accept | `connection` | last |
| proxy | `host_write` | accept | `connection` | last |
| proxy | `client_write` | accept | `connection` | last |
| proxy | `request` | accept | `connection` | last |
| proxy | `stray` | accept | `connection` | last |
| proxy | `relay_end` | accept | `connection` | last |
| proxy | `invalid` | accept | `connection` | last |
| proxy | `client_eof` | accept | `upload` | last |
| proxy | `host_shut` | accept | `upload` | last |
| proxy | `host_eof` | accept | `download` | last |
| proxy | `client_shut` | accept | `download` | last |
| proxy | `client_close` | accept | `client` | last |
| proxy | `request_head` | request | `request` | last |
| proxy | `command` | request | `request` | last |
| proxy | `response` | request | `request` | last |
| proxy | `invalid` | request | `request` | last |
| proxy | `body` | response | `response` | last |
| proxy | `event` | response | `response` | last |
| proxy | `body_end` | response | `response` | last |
| proxy | `invalid` | response | `response` | last |
| proxy | `stop` | — | `proxy` | one |
| proxy | `swap_back` | — | `proxy` | one |
| proxy | `exit` | — | `proxy` | one |
| driver | `begin` | — | `run` | one |
| driver | `plan` | begin | `run` | one |
| driver | `proxy` | begin | `run` | one |
| driver | `release` | begin | `run` | one |
| driver | `phase` | begin | `run` | one |
| driver | `attach` | release | `run` | one |
| driver | `out` | — | `run` | one |
| driver | `hangup` | begin | `run` | one |
| driver | `tui_exit` | child → attach | `run` | one |
| driver | `proxy_exit` | proxy | `run` | one |
| driver | `stop` | — | `run` | one |
| driver | `exit` | — | `run` | one |
| driver | `child` | attach | `attach` | last |
| driver | `tui` | child → attach | `attach` | last |
| driver | `registered` | tui → child → attach | `attach` | last |
| driver | `outcome` | frame → phase | `attach` | one |
| driver | `settle` | attach | `attach` | last |
| driver | `check` | attach | `attach` | last |
| driver | `input` | phase | `phase` | last |
| driver | `frame` | phase | `phase` | last |
| driver | `settle` | phase | `phase` | last |
| driver | `frame` | input | `input` | last |
| driver | `outcome` | frame → input | `input` | last |
| driver | `timeout` | input | `input` | last |
| driver | `settle` | input | `input` | last |
| driver | `check` | input | `input` | last |
| driver | `enter` | phase | `run` | one |
| driver | `restore` | child → attach | `run` | one |
| driver | `lock_held` | begin | `run` | one |
| driver | `lock_free` | lock_held | `run` | one |

| 生产者 | 无行的种类（默认拒绝） | 说明 |
| --- | --- | --- |
| driver | `enter` | S3-A's detach Enter: no write point at the spec commit (Q9) |
| driver | `restore` | S3-A's restore of the TUI's screen: no write point at the spec commit (Q9) |
| driver | `lock_held` | S3-A's lock-window poller: no write point at the spec commit (Q9) |
| driver | `lock_free` | S3-A's lock-window poller: no write point at the spec commit (Q9) |

| # | 机器 | 状态 | 种类 | 守卫 | 下一状态 | 效果 | 打开 | 写入点 | 经由 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0 | `proxy` | init | `begin` | — | listening | begin_proxy | — | proxy.rs:270 | proxy.rs:266-269 |
| 1 | `proxy` | listening | `accept` | — | listening | open_connection | connection:accepted, upload:open, download:open, client:open | proxy.rs:297 | proxy.rs:285-307 |
| 2 | `proxy` | listening | `stop` | — | stopping | stop_proxy | — | proxy.rs:314 | proxy.rs:285, 313-315 |
| 3 | `proxy` | stopping | `swap_back` | restored, all_relays_ended | restored | swap_back | — | proxy.rs:328 | proxy.rs:316-327 |
| 4 | `proxy` | restored | `exit` | exit_status_zero | exited | exit_proxy | — | proxy.rs:337 | proxy.rs:333-337 |
| 5 | `connection` | accepted | `connect` | — | relaying | connect | — | proxy.rs:949 | proxy.rs:939-949 |
| 6 | `connection` | * | `connect_failed` | — | 拒绝 | refuse | — | proxy.rs:944 | proxy.rs:941-946 — the connect to the host failed (also `proxy_stop`): the producer exits 1 |
| 7 | `connection` | relaying | `client_read` | read_advances, read_within_buffer, read_with_room, upload_open, client_not_gone | relaying | advance_read | — | proxy.rs:1048 | proxy.rs:1039-1055 |
| 8 | `connection` | relaying | `host_write` | write_within_read | relaying | advance_write | — | proxy.rs:1105 | proxy.rs:1098-1112 |
| 9 | `connection` | relaying | `client_write` | client_not_gone, client_open, down_pending_accounts | relaying | record_client_write | — | proxy.rs:1073 | proxy.rs:1072-1076 (phase B: after a write of n > 0) |
| 10 | `connection` | relaying | `request` | in_feed, previous_request_complete, request_line_completed_by_read, request_line_minimal, query_as_host_reads | relaying | open_request | request:line | proxy.rs:607 | proxy.rs:1053 -> 583-611 |
| 11 | `connection` | * | `stray` | — | 拒绝 | refuse | — | proxy.rs:1150 | proxy.rs:1076 -> 1142-1155 — host bytes with no request waiting |
| 12 | `connection` | * | `invalid` | — | 拒绝 | refuse | — | proxy.rs:622 | proxy.rs:1053 -> 618-628 — a request head the proxy could not parse (before its request line) |
| 13 | `connection` | relaying | `relay_end` | upload_delivered_whole, relay_end_cause_consistent, pending_matches, cut_tail_closes | ended | end_relay | — | proxy.rs:961 | proxy.rs:952-961 |
| 14 | `upload` | open | `client_eof` | relay_live, read_with_room, client_not_gone | eof | record_client_eof | — | proxy.rs:1044 | proxy.rs:1039-1046 |
| 15 | `upload` | eof | `host_shut` | relay_live | shut | record_host_shut | — | proxy.rs:1122 | proxy.rs:1117-1123 |
| 16 | `download` | open | `host_eof` | relay_live, eof_pending_consistent | eof | record_host_eof | — | proxy.rs:1089 | proxy.rs:1084-1094 |
| 17 | `download` | eof | `client_shut` | relay_live | shut | record_client_shut | — | proxy.rs:1135 | proxy.rs:1124-1136 |
| 18 | `client` | open | `client_close` | relay_live, close_via_consistent | closed | record_client_close | — | proxy.rs:968 | proxy.rs:1058 (read error), 1067 (hang-up), 1079 (write error) -> 965-971 |
| 19 | `request` | line | `request_head` | routes_elsewhere, in_feed, head_completed_by_read, head_minimal, body_page_has_range | uploading | set_interval | — | proxy.rs:645 | proxy.rs:1053 -> 630-669 |
| 20 | `request` | line | `request_head` | routes_to_command, in_feed, head_completed_by_read, head_minimal | awaiting_body | set_interval | — | proxy.rs:645 | proxy.rs:1053 -> 630-669 |
| 21 | `request` | awaiting_body | `command` | in_feed, command_completed_by_read, command_minimal, command_id_one_name | uploading | record_command | — | proxy.rs:686 | proxy.rs:594 -> 676-691 |
| 22 | `request` | * | `invalid` | — | 拒绝 | refuse | — | proxy.rs:622, proxy.rs:651, proxy.rs:693, proxy.rs:731 | proxy.rs:618-628; proxy.rs:650-655; proxy.rs:594, 664 -> 692-697; proxy.rs:727-735 — a request head, a Range, a command body or a response head the proxy could not parse |
| 23 | `request` | awaiting_body | `response` | response_has_body, relay_live, in_forward, write_covers_increments, final_status, framing_consistent, head_of_line, client_open, download_open | awaiting_body | open_response | response:open | proxy.rs:770 | proxy.rs:1076 -> 1157 -> 713-786; early response: before its upload or command body ended (R-410) |
| 24 | `request` | awaiting_body | `response` | response_is_bodiless, relay_live, in_forward, write_covers_increments, final_status, framing_consistent, head_of_line, client_open, download_open | awaiting_body | open_response | response:bodiless | proxy.rs:770 | proxy.rs:1076 -> 1157 -> 713-786; early response: before its upload or command body ended (R-410) |
| 25 | `request` | uploading | `response` | response_has_body, relay_live, in_forward, write_covers_increments, final_status, framing_consistent, head_of_line, client_open, download_open | uploading | open_response | response:open | proxy.rs:770 | proxy.rs:1076 -> 1157 -> 713-786; early response: before its upload or command body ended (R-410) |
| 26 | `request` | uploading | `response` | response_is_bodiless, relay_live, in_forward, write_covers_increments, final_status, framing_consistent, head_of_line, client_open, download_open | uploading | open_response | response:bodiless | proxy.rs:770 | proxy.rs:1076 -> 1157 -> 713-786; early response: before its upload or command body ended (R-410) |
| 27 | `response` | open | `body` | relay_live, in_forward, body_advances, write_covers_increments, body_within_length, client_open, download_open | open | advance_body | — | proxy.rs:819 | proxy.rs:720 -> 788-822 |
| 28 | `response` | open | `event` | event_stream, event_follows_body, event_completed_by_increment, event_contiguous, event_minimal, event_id_advances, event_json | open | record_event | — | proxy.rs:831 | proxy.rs:720 -> 826-837 |
| 29 | `response` | open | `body_end` | relay_live, end_as_framed, json_facts_from_body, sse_tail_closes | ended | end_response | — | proxy.rs:865 | proxy.rs:1165 (framed end), 1130 (close-framed end at the host's EOF) -> 853-869 |
| 30 | `response` | bodiless | `body_end` | no_json_facts, sse_tail_closes | ended | end_response | — | proxy.rs:865 | proxy.rs:780-782 -> 1157-1165 -> 853-869 |
| 31 | `response` | * | `invalid` | — | 拒绝 | refuse | — | proxy.rs:800, proxy.rs:840 | proxy.rs:797-804; proxy.rs:839-844 — chunk framing the proxy could not read, or an SSE stream that does not decode |
| 32 | `run` | init | `begin` | same_clock_as_proxy | begun | begin_run | — | tui.rs:780 | tui.rs:739 -> 770-785 |
| 33 | `run` | begun | `plan` | plan_in_whole_units | planned | record_plan | — | tui.rs:786 | tui.rs:786-790 |
| 34 | `run` | planned | `proxy` | proxy_named, proxy_begun_before | proxy_ready | record_proxy | — | tui.rs:957 | tui.rs:829 -> 928-965 |
| 35 | `run` | proxy_ready | `release` | — | released | release | — | tui.rs:841 | tui.rs:835-841 |
| 36 | `run` | released | `phase` | size_at_least_minimum | first_phase | open_first_phase | phase:open | tui.rs:860 | tui.rs:842 -> 857-865 |
| 37 | `run` | first_phase | `attach` | no_connection_before_attach | attached | open_attach | attach:spawning | tui.rs:1030 | tui.rs:843 -> 992-1033 |
| 38 | `run` | attached | `out` | read_not_after_parse, offset_advances, chunk_within_buffer, reads_in_order, read_after_attach, wait_not_expired | attached | record_chunk | — | tui.rs:1084 | tui.rs:1125 (drain), 1147 (wait), 1184 (settle) -> 1075-1086 |
| 39 | `run` | attached | `phase` | previous_phase_closed, size_differs_from_previous, size_at_least_minimum, draft_is_empty | attached | open_later_phase | phase:awaiting_resize | tui.rs:860 | tui.rs:908 -> 1356-1367 -> 857-865 |
| 40 | `run` | attached | `hangup` | follows_phase_close, master_closed | hung_up | hang_up | — | tui.rs:1406 | tui.rs:764 -> 1388-1406 |
| 41 | `run` | hung_up | `tui_exit` | exit_xor_signal, signal_valid, not_killed | tui_reaped | record_tui_exit | — | tui.rs:1409 | tui.rs:1407-1410 |
| 42 | `run` | tui_reaped | `proxy_exit` | proxy_exit_clean, proxy_log_within_run, proxy_stopped_after_tui_exit | proxy_reaped | record_proxy_exit | — | tui.rs:1419 | tui.rs:1411-1420 |
| 43 | `run` | proxy_reaped | `exit` | exit_status_zero, pids_distinct | exited | exit_run | — | tui.rs:765 | tui.rs:764-766 |
| 44 | `run` | * | `stop` | — | 拒绝 | refuse | — | tui.rs:756 | tui.rs:744-762 — the driver stopped before its plan's end (signal, a required input, an invalid chain, an error) |
| 45 | `attach` | spawning | `child` | — | spawned | record_child | — | tui.rs:1037 | tui.rs:1034-1040 |
| 46 | `attach` | spawned | `outcome` | hit_predicate_holds, is_first_hit, visible_within_first_screen_bound | first_screen | record_first_screen | — | tui.rs:879 | tui.rs:844 -> 868-880 |
| 47 | `attach` | first_screen | `settle` | settle_quiet, settle_start_in_place, quiet_after_last_feed, quiet_within_cap | stable | record_attach_settle | — | tui.rs:1205 | tui.rs:886 -> 1197-1206 |
| 48 | `attach` | stable | `tui` | published_is_child, unit_is_scope | published | publish | — | tui.rs:1063 | tui.rs:845 -> 1046-1068 |
| 49 | `attach` | published | `registered` | registered_is_published | registered | register | — | tui.rs:852 | tui.rs:846-852 |
| 50 | `attach` | registered | `check` | check_ok, is_current_expectation, check_agrees_with_last_frame | checked | confirm_if_single_line | — | tui.rs:1232 | tui.rs:1322 (first key), 925 (end of a first phase without inputs) -> 1226-1233 |
| 51 | `attach` | checked | `check` | check_ok, is_current_expectation, check_agrees_with_last_frame | checked | confirm_if_single_line | — | tui.rs:1232 | tui.rs:1359 (the resize after an input-less first phase) -> 1226-1233 |
| 52 | `phase` | open | `frame` | frame_size_is_phase_size, cursor_within_size, frame_end_encodable, clears_non_decreasing, target_within_rows, frame_snapshot_consistent, is_current_phase, no_input_awaiting | open | record_frame | — | tui.rs:1089 | tui.rs:1125 (drain), 1147 (first screen), 1184 (settle) -> 1086-1097 |
| 53 | `phase` | open | `input` | key_not_resize, is_current_phase, input_replays_draft, key_changes_line, line_fits_editor, ctrl_j_then_backspace, predicate_not_on_screen, input_facts_by_key | open | open_input | input:awaiting | tui.rs:1274 | tui.rs:912 -> 1319-1341 -> 1273-1281 |
| 54 | `phase` | awaiting_resize | `input` | key_is_resize, expects_phase_frame, resize_baseline, input_facts_by_key | open | open_input | input:awaiting | tui.rs:1274 | tui.rs:908 -> 1356-1372 -> 1273-1281 |
| 55 | `phase` | open | `settle` | settle_quiet, settle_start_in_place, quiet_after_last_feed, quiet_within_cap, is_current_phase, inputs_resolved, attach_registered, no_ctrl_j_open | settled | record_settle | — | tui.rs:1205 | tui.rs:915 -> 921-924 -> 1211-1213 -> 1197-1206 |
| 56 | `phase` | settled | `frame` | frame_size_is_phase_size, cursor_within_size, frame_end_encodable, clears_non_decreasing, target_within_rows, frame_snapshot_consistent, is_current_phase, phase_close_checked | settled | record_frame | — | tui.rs:1089 | tui.rs:1358 (the next size's drain) -> 1123-1126 -> 1086-1097 |
| 57 | `input` | awaiting | `frame` | frame_size_is_phase_size, cursor_within_size, frame_end_encodable, clears_non_decreasing, target_within_rows, frame_snapshot_consistent | awaiting | record_frame | — | tui.rs:1089 | tui.rs:1285 -> 1145-1147 -> 1086-1097 |
| 58 | `input` | awaiting | `outcome` | read_before_start, hit_predicate_holds, is_first_hit | 拒绝 | refuse | — | tui.rs:1289 | tui.rs:1284-1290, then 1302-1306 — the expected state was on screen from bytes read before the input: the driver stops |
| 59 | `input` | awaiting | `outcome` | visible_within_bound, read_at_or_after_start, hit_predicate_holds, is_first_hit | seen | record_hit | — | tui.rs:1289 | tui.rs:1343, 1375 -> 1284-1290 |
| 60 | `input` | awaiting | `outcome` | visible_after_bound, read_at_or_after_start, hit_predicate_holds, is_first_hit | late | record_late | — | tui.rs:1289 | tui.rs:1343, 1375 -> 1284-1290 |
| 61 | `input` | awaiting | `timeout` | timeout_after_bound, no_hit_seen | timed_out | record_timeout | — | tui.rs:1292 | tui.rs:1343, 1375 -> 1284-1293 |
| 62 | `input` | late | `settle` | settle_quiet, settle_start_in_place, quiet_after_last_feed, quiet_within_cap | settled | record_settle | — | tui.rs:1205 | tui.rs:1309 -> 1211-1213 -> 1197-1206 |
| 63 | `input` | timed_out | `settle` | settle_quiet, settle_start_in_place, quiet_after_last_feed, quiet_within_cap | settled | record_settle | — | tui.rs:1205 | tui.rs:1309 -> 1211-1213 -> 1197-1206 |
| 64 | `input` | settled | `check` | check_ok, check_agrees_with_last_frame | checked | confirm_if_single_line | — | tui.rs:1232 | tui.rs:1310 -> 1226-1233 |
| 65 | `input` | seen | `check` | check_ok, is_current_expectation, check_agrees_with_last_frame | checked | confirm_if_single_line | — | tui.rs:1232 | tui.rs:1322 (next key), 1359 (next resize), 925 (end of its phase) -> 1226-1233 |
| 66 | `input` | checked | `check` | check_ok, is_current_expectation, check_agrees_with_last_frame | checked | confirm_if_single_line | — | tui.rs:1232 | tui.rs:1322, 1359, 925 (the chain check after its own) -> 1226-1233 |

| 原子组 | 生产者 | 范围 | 循环 | 成员（按序） | 调用路径 | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| `relay_round` | proxy | connection | 是 | 0. relay_end[cause∈stop,both_shut,client_gone] (loop_breaks, ends at relay_end; proxy.rs:991-996 -> 961)<br>1. relay_end[cause∈stop,poll_error] (opt, ends at relay_end; proxy.rs:991-993 (the stop), 1026-1029 (poll error) -> 961)<br>2. client_eof/client_read/client_close[via∈—,read_error] (opt; proxy.rs:1039-1061)<br>3. request/request_head/command/invalid (opt, repeat; proxy.rs:1053 -> 583-697)<br>4. client_close[via∈hangup] (opt; proxy.rs:1066-1068)<br>5. client_write/client_close[via∈—,write_error] (opt; proxy.rs:1072-1081)<br>6. response/body/event/body_end/invalid/stray⟨framing_not_close⟩ (opt, repeat; proxy.rs:1076 -> 1142-1170 -> 713-869)<br>7. host_eof/relay_end[cause∈—,host_read_error] (opt, ends at relay_end; proxy.rs:1084-1094 -> 961)<br>8. host_write/relay_end[cause∈—,host_write_error] (opt, ends at relay_end; proxy.rs:1098-1113 -> 961)<br>9. relay_end[cause∈host_error] (opt, ends at relay_end; proxy.rs:1114-1116 -> 961)<br>10. host_shut (host_shut_due; proxy.rs:1117-1123)<br>11. body_end⟨framing_is_close⟩ (close_end_due; proxy.rs:1124-1131)<br>12. client_shut (client_shut_due; proxy.rs:1132-1136) | proxy.rs:990-1137 (Relay::relay, one pass of the loop) -> 961 (Relay::run) | One pass of the relay loop between two polls: the loop-top breaks, the client's read and its parse, the hang-up, one client write and the forwarded lines it decodes, the host's read, one host write, the shuts that are due; a break (a terminal kind) ends the relay with its relay_end. Rounds that write nothing are invisible: a round is the longest run of the connection's lines in member order. |
| `length_end` | proxy | connection |  | 0. body⟨body_completes_length⟩ (must; proxy.rs:819)<br>1. event (opt, repeat; proxy.rs:831)<br>2. body_end (must; proxy.rs:1157-1167 -> 865) | proxy.rs:1153-1167 -> 788-849 -> 853-869 | The bytes that complete a length-framed body: their body line, the events they complete, then the body_end in the same forwarded call (R-750). |
| `bodiless_end` | proxy | connection |  | 0. response⟨response_is_bodiless⟩ (must; proxy.rs:770)<br>1. body_end (must; proxy.rs:780-782 -> 1157-1167 -> 865) | proxy.rs:770-782 -> 1157-1167 -> 853-869 | A bodiless head ends at its head: its body_end right after it. |
| `close_end` | proxy | connection |  | 0. body_end⟨framing_is_close⟩ (must; proxy.rs:1130 -> 865)<br>1. client_shut (must; proxy.rs:1132-1135) | proxy.rs:1124-1136 | The close-framed end and the shut that passes the host's end of file on, one block (R-751). |
| `connect_failed` | proxy | connection |  | 0. connect_failed (must; proxy.rs:944)<br>1. relay_end[cause∈connect_failed] (must, bound; proxy.rs:945) | proxy.rs:941-946 | A failed connect ends its relay at once (the connect_failed row refuses the evidence). |
| `proxy_end` | proxy | log |  | 0. swap_back (must; proxy.rs:328)<br>1. exit (must, bound; proxy.rs:337) | proxy.rs:326-337 | The relays are joined: the names exchanged back, then the exit line; no other line between. |
| `driver_start` | driver | log |  | 0. begin (must; tui.rs:780)<br>1. plan (must, bound; tui.rs:786)<br>2. proxy (must, bound; tui.rs:957)<br>3. release (must, bound; tui.rs:841)<br>4. phase (must, bound; tui.rs:842 -> 860)<br>5. attach (must, bound; tui.rs:843 -> 1030)<br>6. child (must, bound; tui.rs:1037) | tui.rs:739-746 -> 770-791, 825-843 -> 928-965, 857-865, 992-1040 | Driver::new, the proxy started, the release, the first phase and the spawn: no chunk is read before the first screen's wait (the file waits at tui.rs:836-840, 950-965 poll files, not the reader). |
| `chunk` | driver | log |  | 0. out (must; tui.rs:1084)<br>1. frame (opt, repeat, bound; tui.rs:1089)<br>2. outcome (hit_in_chunk, bound; tui.rs:1147-1171 -> 879, 1289) | tui.rs:1075-1098 -> 1145-1171 -> 876-880, 1284-1290 | One chunk applied: its out line, a frame line per frame end, then the outcome when a frame of it is the awaited point's first hit (wait returns there). |
| `attach_end` | driver | log |  | 0. settle⟨settle_of_attach⟩ (must; tui.rs:886 -> 1205)<br>1. tui (must, bound; tui.rs:845 -> 1063)<br>2. registered (must, bound; tui.rs:852) | tui.rs:886-895 -> 845-852 -> 1046-1068 | The first screen's quiet settle, the TUI published, the registration read (tui.rs:846-851 polls a file). |
| `settle_check` | driver | log |  | 0. settle⟨settle_not_of_attach⟩ (must; tui.rs:924, 1309 -> 1205)<br>1. check (must; tui.rs:925, 1310 -> 1232) | tui.rs:921-926, 1301-1311 -> 1197-1206, 1226-1233 | A phase's or a late or unseen input's quiet settle, then the chain check at once. |
| `chain` | driver | log |  | 0. check (must; tui.rs:1322, 1359 -> 1232)<br>1. phase (opt, bound; tui.rs:1367 -> 860)<br>2. input (must, bound; tui.rs:1340, 1371 -> 1274) | tui.rs:1319-1341, 1356-1372 | A key's or a resize's chain check, the resize's phase, the input line (tui.rs:1243-1254 polls the hold files only). |
| `finish` | driver | log |  | 0. stop (opt; tui.rs:756)<br>1. hangup (must; tui.rs:1406)<br>2. tui_exit (opt, bound; tui.rs:1409)<br>3. proxy_exit (opt, bound; tui.rs:1419)<br>4. exit (must, bound; tui.rs:765) | tui.rs:747-766 -> 1388-1421 | The end: the stop (on an error), the hangup, the TUI and the proxy reaped, the exit line; no other line between (R-758). |

| 多行写入路径 | 写入点 | 原子组 | 分隔（轮询、读循环或线程） |
| --- | --- | --- | --- |
| proxy: begin, then the accepts | proxy.rs:270, 297 | — | the accept poll (proxy.rs:285-291) between the writes |
| proxy: an accept and its relay's first line | proxy.rs:297, 949 | — | another thread: the relay (proxy.rs:306-307, 938-949); other connections' lines interleave |
| proxy: the stop, the joins, the names back | proxy.rs:314, 328 | — | the relays' last lines while they are joined (proxy.rs:317-325) |
| proxy: the names back and the exit | proxy.rs:328, 337 | `proxy_end` | — |
| proxy: a failed connect | proxy.rs:944, 945 | `connect_failed` | — |
| proxy: the connect and a relay not run | proxy.rs:949, 961 | — | relay_end_cause_consistent (nonblocking: its previous line is the connect, proxy.rs:950-953); else the loop's polls (proxy.rs:1026) |
| proxy: one pass of the relay loop, its breaks and the relay's end | proxy.rs:1044, 1048, 607, 622, 645, 651, 686, 693, 968, 1073, 770, 731, 819, 831, 800, 840, 865, 1150, 1089, 1105, 1122, 1135, 961 | `relay_round` | — |
| proxy: a body completing its length, its events, its end | proxy.rs:819, 831, 865 | `length_end` | — |
| proxy: a bodiless head and its end | proxy.rs:770, 865 | `bodiless_end` | — |
| proxy: the close-framed end and the shut | proxy.rs:865, 1135 | `close_end` | — |
| driver: start to the spawn | tui.rs:780, 786, 957, 841, 860, 1030, 1037 | `driver_start` | — |
| driver: the spawn and the first chunk | tui.rs:1037, 1084 | — | the first screen's read loop (tui.rs:1102-1110) |
| driver: a chunk, its frames, its outcome | tui.rs:1084, 1089, 879, 1289 | `chunk` | — |
| driver: an outcome and its settle | tui.rs:879, 1289, 1292, 1205 | — | the settle's read loop (tui.rs:1175-1193) |
| driver: the attach's settle, the TUI published, registered | tui.rs:1205, 1063, 852 | `attach_end` | — |
| driver: registered and the first chain check | tui.rs:852, 1232 | — | the drain's reads (tui.rs:1123-1126) |
| driver: a settle and its check | tui.rs:1205, 1232 | `settle_check` | — |
| driver: a chain check, the resize's phase, the input | tui.rs:1232, 860, 1274 | `chain` | — |
| driver: an input and its first chunk | tui.rs:1274, 1084 | — | the wait's read loop (tui.rs:1145-1147) |
| driver: a phase's closing check and the next size | tui.rs:1232, 1232 | — | the resize's drain (tui.rs:1356-1358 -> 1123-1126) |
| driver: the last closing check, the end | tui.rs:1232, 1406 | — | follows_phase_close (the hangup's previous line is the closing check, tui.rs:902-917, 764); then the group finish |
| driver: the stop or the hangup to the exit | tui.rs:756, 1406, 1409, 1419, 765 | `finish` | — |

| 守卫 | 跨日志 | 调用的编码器 | 契约 |
| --- | --- | --- | --- |
| `restored` |  |  | The swap_back line says the socket names were exchanged back (`restored` true). |
| `all_relays_ended` |  |  | Every connection of the log is in `ended`: the relays are joined before the names are exchanged back (proxy.rs:313-327). |
| `exit_status_zero` |  |  | The exit line's status is 0: the producer found its evidence complete. |
| `read_advances` |  |  | The client_read offset is above the connection's R. |
| `read_within_buffer` |  |  | The client_read offset minus R is at most READ_BUF (proxy.rs:984, 1040). |
| `read_with_room` |  |  | R minus W is below PENDING_MAX before this read or end of file: the client is read only while fewer bytes wait for the host (proxy.rs:998-1000, 1039). |
| `client_not_gone` |  |  | The client is not known gone: no client_close with `via` read_error or write_error, and no client_close with `via` hangup together with a client_eof (proxy.rs:1039, 1069-1072: a gone client is neither read nor written). |
| `upload_open` |  |  | The connection's upload region is `open`: no read after the client's end of file (proxy.rs:1039). |
| `write_within_read` |  |  | The host_write offset is above the connection's W and at most R. |
| `in_feed` |  |  | The connection's previous line is a client_read or a feed line: a read's bytes are parsed right after its client_read line, before anything else of the connection (proxy.rs:1048-1054). |
| `previous_request_complete` |  |  | The connection's last request, if any, is `uploading`: a request's head and a command's body are parsed before the next request line (proxy.rs:583-600). |
| `request_line_completed_by_read` |  |  | R_prev < at + line_bytes <= R, with `at` the end of the previous request's interval (0 for the first): the line's CRLF arrived in this read (proxy.rs:598-611). |
| `request_line_minimal` |  | enc_request_line | line_bytes >= enc_request_line(method, path, query, query_repeated): the line's shortest encoding the proxy's parser reads these facts from (proxy.rs:598-611). |
| `query_as_host_reads` |  |  | No query key repeats (Q5), `limit` and `after` when present are the host's integers (R-308) and a descriptor page's limit (default 100) is within 1..=500. |
| `relay_live` |  |  | The request's or region's connection is `relaying`: connected and its relay not ended. |
| `close_via_consistent` |  |  | A client_close with `via` hangup or write_error has the download not `shut` (no HUP is taken for a close after the proxy's own shut, proxy.rs:1066; nothing is written after the host's end of file was passed on, 1072-1079); with `via` read_error the upload is `open` and R - W < PENDING_MAX (a read was attempted, proxy.rs:1039, 1057). |
| `upload_delivered_whole` |  |  | At the relay's end R equals W and the end of the last request's interval, and no request is in `line` or `awaiting_body`: every accepted byte is in a complete request written to the host (proxy.rs:955-959, 703-707; R-406). |
| `relay_end_cause_consistent` |  |  | The relay_end `cause` agrees with the connection: nonblocking: its previous line is the connect; stop: the proxy's stop line precedes it; both_shut: the upload and the download are `shut`; client_gone: the client is closed (by any `via`: a write after a hang-up fails silently, proxy.rs:965-971, 1077-1080) and W equals R; host_read_error: the download is `open`; host_write_error and host_error: W is below R; poll_error: no condition here (the round places it, proxy.rs:953-961, 991-996, 1029, 1093, 1112, 1115). |
| `cut_tail_closes` |  |  | relay_end `tail` equals the body offset minus the last event's `end` (0 without an event) of the connection's `sse` response still `open`, and is null when none is: an event deleted at the end of a cut stream shows in the tail (parts.rs:222-254). |
| `pending_matches` |  |  | relay_end `pending` equals the connection's requests with a parsed head whose response has no body_end (the exchanges still queued, proxy.rs:665-669, 1160-1166, 1126-1131). |
| `eof_pending_consistent` |  |  | host_eof `pending` (the download bytes read and not yet written) is below PENDING_MAX: the host is read only below it and the read that returned 0 added nothing (proxy.rs:1006, 1085-1090; Q2). |
| `down_pending_accounts` |  |  | client_write `n` is at least 1 and, after the host's end of file, its `pending` equals the download's pending before it minus n (no host byte is read after it, proxy.rs:1085, 1073-1075); before it n + pending < PENDING_MAX + READ_BUF (Q2). |
| `in_forward` |  |  | The connection's previous line is a client_write or a forward line after it, and a response, body or stray line's `write` is that client_write's seq: forwarded decodes exactly the bytes of the write right before it (proxy.rs:1072-1076, 1142-1170; Q1). |
| `write_covers_increments` |  | enc_response_head | The bytes the forward lines of one client write account for are at most its `n`: each body line's increment, each response head at enc_response_head unless it is the write's first forward line (one byte then: its head may have begun in an earlier write), each stray line's bytes (Q1; chunk framing and interim heads only add). |
| `routes_to_command` |  |  | Selector: the request is `POST /v1/commands`. |
| `routes_elsewhere` |  |  | Selector: the request is not `POST /v1/commands`. |
| `head_completed_by_read` |  |  | R_prev < at + head_bytes <= R: the head's last byte arrived in this read (proxy.rs:613-645). |
| `head_minimal` |  | enc_request_head | length >= head_bytes >= enc_request_head(line_bytes, length - head_bytes, range): the head carries its line, a content-length for a body and the range it logged (proxy.rs:613-645). |
| `body_page_has_range` |  |  | A body page (GET /v1/artifacts/<id>) has its `Range` as [first, last]. |
| `command_completed_by_read` |  |  | R_prev < at + length <= R: the body's last byte arrived in this read and the command line is written in its parse (proxy.rs:583-595). |
| `command_minimal` |  | enc_command | name and command_id are not empty and min(length - head_bytes, KEEP_BODY) >= enc_command(name, command_id): the kept body holds the whole JSON object (proxy.rs:586-595, 676-691). |
| `command_id_one_name` |  |  | A command_id already logged by this proxy carries the same name (R-304). |
| `response_has_body` |  |  | Selector: framing is chunked or close, or length with `length` above 0. |
| `response_is_bodiless` |  |  | Selector: framing is empty, or length with `length` 0: the response ends at its head (proxy.rs:780-782). |
| `final_status` |  |  | The status is not 100..=199 other than 101: an interim head is skipped, never logged (proxy.rs:742-746). |
| `framing_consistent` |  |  | framing is empty exactly when the status is 204 or 304 or the request is HEAD, and `length` is non-null exactly when framing is length (proxy.rs:748-759). |
| `head_of_line` |  |  | The request has no response yet and every earlier request of its connection has a response in `ended`: a response head goes to the front of the pending queue only (proxy.rs:1142-1170; R-601). |
| `client_open` |  |  | The connection's client region is `open`: nothing is written to the client after its full close (a write then fails, proxy.rs:1064-1082; R-600). |
| `download_open` |  |  | The connection's download region is not `shut`: nothing reaches the client after the host's end of file was passed on (proxy.rs:1124-1136). |
| `body_advances` |  |  | The body offset is above the response's body bytes so far. |
| `body_within_length` |  |  | A length-framed response's body offset is at most its `length` (proxy.rs:790-795). |
| `event_stream` |  |  | The response is `sse`, status 200, on a GET /v1/events request. |
| `event_follows_body` |  |  | The connection's previous line is a body or event line of this response: events follow the body line of the bytes that completed them (proxy.rs:815-837). |
| `event_completed_by_increment` |  |  | The event's `end` is above the response's body offset before its last body line and at most its body offset: the bytes of that line completed it. |
| `event_contiguous` |  |  | The event's `start` equals the previous event's `end` (0 for the first) plus its `skipped`: comments and blank lines are the only bytes between events (parts.rs:222-254). |
| `event_minimal` |  | enc_sse_event | end - start >= enc_sse_event(id, data_bytes) (parts.rs:222-254). |
| `event_id_advances` |  |  | The id is a canonical decimal (digits, no leading zero; the host writes seq.to_string(), crates/hoh-app/src/host/http.rs:2123) of at most I63 above the stream's previous event and its request's `after`. |
| `event_json` |  |  | The event's data is JSON (`json` true, at least one data byte) and, when text_bytes > 0, text_bytes + 23 <= data_bytes (the shortest object holding payload.text: {"payload":{"text":""}}; the host's events are JSON, crates/hoh-app/src/host/http.rs:1912-1922). |
| `end_as_framed` |  |  | A forwarded body_end matches the framing: length: the body offset equals `length`, the client is `open` and the download not `shut` (proxy.rs:1160-1165); chunked: the client is `open` and the download not `shut` (the zero chunk and the trailer end, proxy.rs:438-446); close: no condition here (the round's close end places it, proxy.rs:1124-1131). |
| `json_facts_from_body` |  | enc_json_facts | Items and watermark are null unless the response is `json` and min(offset, KEEP_BODY) >= enc_json_facts(items, watermark) (proxy.rs:853-869). |
| `sse_tail_closes` |  |  | For an `sse` response `tail` equals the body offset minus the last event's `end` (0 without an event, 0 for a bodiless one): comments, blank lines and an unfinished event; for another media `tail` is null (R-754). |
| `no_json_facts` |  |  | Items and watermark are null: a bodiless response forwarded no byte (R-754). |
| `open_only_if_unfinished` |  |  | A response still `open` at the terminator is not length-framed with its body offset at `length` (a complete body always gets its body_end, proxy.rs:1160-1166). |
| `upload_delivered` |  |  | A host_write after the request's head reached the end of its interval (its upload completion is set). |
| `body_completes_length` |  |  | Selector: the body line brings a length-framed response's body offset to its `length` (proxy.rs:790-795). |
| `framing_is_close` |  |  | Selector: the line is the body_end of a close-framed response (proxy.rs:1124-1131). |
| `framing_not_close` |  |  | Selector: the line is not the body_end of a close-framed response (forwarded, proxy.rs:1157-1167). |
| `loop_breaks` |  |  | At the round's start the loop breaks: the upload and the download are `shut`, or the client is known gone (client_not_gone fails) and W equals R (proxy.rs:991-996). |
| `host_shut_due` |  |  | The upload is in `eof` and W equals R (the client's end of file passed on in the same pass, proxy.rs:1117-1123). |
| `client_shut_due` |  |  | The client is not known gone, the download is in `eof` and not `shut`, and the download's pending (host_eof `pending`, then each later client_write's) is 0 (proxy.rs:1124, Q2). |
| `close_end_due` |  |  | client_shut_due holds and the connection's oldest response not ended is close-framed (proxy.rs:1124-1131). |
| `same_clock_as_proxy` | 是 |  | The driver's boot_id and time_ns equal the proxy log's begin. |
| `plan_in_whole_units` |  |  | bound_ns and settle_ns are positive multiples of MS and first_screen_ns a positive multiple of SECOND (tui.rs:742-743, 844). |
| `proxy_named` | 是 |  | The proxy line's (pid, start_time) equals the proxy log's begin identity. |
| `proxy_begun_before` | 是 |  | The driver's plan line <= the proxy log's begin <= this line: the proxy is started after Driver::new (tui.rs:739-746, 829) and writes begin before its ready file (proxy.rs:270-282), which the driver reads before this line (tui.rs:950-965). |
| `size_at_least_minimum` |  |  | The phase's size is at least MIN_COLS x MIN_ROWS (screen.rs:63-68). |
| `no_connection_before_attach` | 是 |  | No proxy accept is stamped before this line. |
| `read_not_after_parse` |  |  | The out line's read_ns is at most its mono_ns. |
| `offset_advances` |  |  | The out line's offset is above the previous out line's (0 for the first). |
| `chunk_within_buffer` |  |  | The out line's offset minus the previous out line's is at most CHUNK_MAX. |
| `reads_in_order` |  |  | The out line's read_ns is at least the previous out line's: one reader stamps its reads in order and the channel keeps them (tui.rs:545-569). |
| `read_after_attach` |  |  | The out line's read_ns is at least the attach line's stamp: nothing writes to the terminal before the TUI is spawned after it (tui.rs:1028-1033). |
| `wait_not_expired` |  |  | When the first screen or an input is awaited (no outcome or timeout yet), the line before this out is stamped before that wait's deadline (attach + first_screen_ns; input + bound_ns): a chunk is received only by a call made before the deadline (tui.rs:1102-1110). |
| `previous_phase_closed` |  |  | The current phase is `settled` and the line right after its settle is a check of the current expectation (end_phase, tui.rs:921-926). |
| `size_differs_from_previous` |  |  | The phase's size differs from the previous phase's size: only a resize to the current size is refused (tui.rs:343-345). |
| `draft_is_empty` |  |  | The replayed draft is the empty draft (one empty line): a size other than the last ends with an empty draft (tui.rs:380-382). |
| `follows_phase_close` |  |  | The previous line is a check of the current expectation and the line before it is the current phase's quiet settle: the plan ended (tui.rs:902-917, 764). |
| `master_closed` |  |  | The hangup's `master_closed` is true: the driver held the master's last reference (tui.rs:1394-1406). |
| `exit_xor_signal` |  |  | Exactly one of `exit` and `signal` is non-null (Rust ExitStatus: code xor signal, tui.rs:1427-1441; R-604). |
| `signal_valid` |  |  | A non-null `signal` is within 1..=64. |
| `not_killed` |  |  | The TUI was not killed: it ended within its bound after the hangup (tui.rs:1427-1441). |
| `proxy_exit_clean` |  |  | The proxy exited 0, no signal, not killed. |
| `proxy_log_within_run` | 是 |  | The proxy log's exit line is stamped at or before this line. |
| `proxy_stopped_after_tui_exit` | 是 |  | The proxy log's stop line is stamped at or after the run's tui_exit line: the driver signals the proxy after reaping the TUI (tui.rs:1409-1418; R-604). |
| `pids_distinct` |  |  | The driver's, the TUI child's (its child line) and the proxy's pids are pairwise distinct: the three processes live at once (tui.rs:943-948, 1033, 1407-1419). |
| `hit_predicate_holds` |  |  | The waiting point's predicate holds at the hit frame: the frame ended `show_cup`, and Editor(line): editor == ("> " + line) without trailing blanks and cursor == (rows - 2, min(2 + len(line), cols - 1)); TopRow(row, text, line): `target` == text and the editor condition for line; Frame(size, line, after_clear): (after_clear is null or clears > after_clear), size and rows are the size's, top_ok and status_ok, and the editor condition for line; the attach waits for Frame(first size, "", null), a resize for Frame(its size, the draft line, its after_clear), a page key for TopRow, another key for Editor (screen.rs:337-385, tui.rs:262-272, 868-876, 1360-1366; R-602). |
| `is_first_hit` |  |  | No frame of the same wait before the hit frame satisfies the waiting point's predicate: the wait returns at the first frame end where it holds (tui.rs:1145-1149). |
| `visible_within_first_screen_bound` |  |  | The hit frame is stamped at most first_screen_ns after the attach line (tui.rs:876-886: a late first screen stops the driver). |
| `settle_quiet` |  |  | The settle's outcome is `quiet` (cap and eof stop the driver, tui.rs:1209-1222). |
| `settle_start_in_place` |  |  | start_ns is at or after the last line before the settle that is neither an out nor a frame, and at most the settle's stamp; for the attach's or an input's settle every out after that line is stamped at or after start_ns (only a phase's settle follows a drain, tui.rs:921-924, 1175, 1301-1310). |
| `quiet_after_last_feed` |  |  | With Q = max(start_ns, every out and frame line after that last other line stamped at or after start_ns), the settle is stamped at least settle_ns after Q: the next window opens after the feed wrote its frames (tui.rs:1176-1193; R-603, R-755). |
| `quiet_within_cap` |  |  | Q + settle_ns <= start_ns + SETTLE_CAP_NS, Q as in quiet_after_last_feed: the last window opened within the cap (tui.rs:1176-1181; R-755). |
| `published_is_child` |  |  | The tui line's pid is the child line's pid (R-503). |
| `unit_is_scope` |  |  | The tui line's unit ends with `.scope` (tui.rs:1056). |
| `registered_is_published` |  |  | The registered line's (unit, pid, start_time) equals the tui line's (R-509). |
| `check_ok` |  |  | The check's `ok` is true (a failed check stops the driver: O2, tui.rs:1236-1242). |
| `check_agrees_with_last_frame` |  |  | The check's `ok` equals the current expectation's predicate (see hit_predicate_holds) at the run's last frame line, false without a frame: the driver evaluates it at the screen's last frame end (tui.rs:1226-1231, screen.rs:337-341). |
| `is_current_expectation` |  |  | The checked line is the current expectation: the run's last input, else the attach. |
| `key_not_resize` |  |  | Selector: the input's key is not `resize`. |
| `key_is_resize` |  |  | Selector: the input's key is `resize`. |
| `is_current_phase` |  |  | The phase is the run's last phase line. |
| `input_replays_draft` |  |  | expected and single_line are the replayed draft's after the key: char: "> " + line + one printable ASCII character; backspace: the line without its last character, else the previous line when the line is empty and the draft has more lines; ctrl_j: a new empty line; enter: the empty draft; page_up/page_down: `row <n>: <text>` with the draft unchanged; single_line is whether the draft then has one line (tui.rs:262-272, 452-479, 1323-1341). |
| `key_changes_line` |  |  | A key other than a page key expects an editor line (`expected` without "> ") other than the replayed draft's line, and a page key's (row, text) differs from the phase's previous page key's (validate_plan, tui.rs:356-369). |
| `line_fits_editor` |  |  | The expected editor line is at most cols - 3 characters (tui.rs:346, 357-360). |
| `ctrl_j_then_backspace` |  |  | When the phase's previous input is a ctrl_j this key is backspace (tui.rs:370-375). |
| `predicate_not_on_screen` |  |  | The key's predicate (Editor(expected line), or TopRow(row, text, the replayed draft line) evaluated with the input's `pre_text` as that frame's row) does not hold at the run's last frame line: the driver stops instead of sending (tui.rs:1323-1331). |
| `input_facts_by_key` |  |  | One snapshot (R-757): `after_clear` is non-null exactly for a resize; `pre_text` is non-null exactly for a page key whose row is below the last frame's rows, has no trailing blank and at most cols characters, and agrees with that frame's facts of the same row: the editor row (rows - 2) equals its `editor`, a row its `target` names equals that `target`, row 0 holds the TOP tokens exactly when top_ok, the last row the STATUS tokens exactly when status_ok (tui.rs:1323-1331, screen.rs:257-264, 355-380). |
| `expects_phase_frame` |  |  | The resize's expected is `frame <the phase's size>` and its single_line is true (the draft is empty at a resize; screen.rs:387-392). |
| `resize_baseline` |  | enc_screen_floor | The resize's after_clear is at least the clears of the run's last frame line, and at most that plus the CSI_CLEAR sequences the bytes parsed after that frame's floor can hold (the count of every CSI 2J parsed before the TIOCSWINSZ, tui.rs:1360-1366; screen.rs:233). |
| `frame_size_is_phase_size` |  |  | The frame's size is its owner's phase's size: the screen takes the new size before any frame of the resize (tui.rs:1372-1374). |
| `cursor_within_size` |  |  | The cursor row is at most rows - 1 and its column at most cols - 1 at a show_cup end, cols at a hide end (a CUP clamps, vt100-0.18.1 grid.rs:177-185, 911-921; screen.rs:82-87). |
| `frame_end_encodable` |  | enc_screen_floor, enc_frame_end | enc_screen_floor(the previous frame's floor, its clears, end, clears, the previous out line's offset) <= the chunk's offset: the frame ends of the stream so far need their CSI sequences and clears in the bytes parsed (screen.rs:178-247; R-756). |
| `frame_snapshot_consistent` |  |  | One snapshot (R-757): rows equals the size's row count (screen.rs:257-264), `editor` and a non-null `target` have no trailing blank and at most cols characters, and a `target` naming the editor row (rows - 2) equals `editor`, row 0 holds the TOP tokens exactly when top_ok, the last row the STATUS tokens exactly when status_ok (screen.rs:130-134, 288-292, 355-380). |
| `target_within_rows` |  |  | The frame's `target` is non-null exactly when a page predicate is in force (the awaited input's, else the current expectation's) and its row is below the frame's rows (screen.rs:362: `rows.get(row)`). |
| `clears_non_decreasing` |  |  | The frame's clears is at least the run's previous frame's (screen.rs:233, 268-270). |
| `no_input_awaiting` |  |  | No input of the run is `awaiting`: frames are the awaiting input's, else the phase's (tui.rs:1086-1088). |
| `inputs_resolved` |  |  | Every input of the phase is `seen` or `checked`: no outcome pending and every late or timed-out input settled and checked (R-603). |
| `attach_registered` |  |  | The attach is `registered` or `checked`. |
| `no_ctrl_j_open` |  |  | The phase's last input is not a ctrl_j: its rejoining backspace belongs to the same phase (tui.rs:370-375). |
| `phase_close_checked` |  |  | The line right after the phase's settle is a check of the expectation current then. |
| `settle_of_attach` |  |  | Selector: the settle's `of` is the attach. |
| `settle_not_of_attach` |  |  | Selector: the settle's `of` is an input or a phase. |
| `hit_in_chunk` |  |  | The awaited first screen or input has its first hit at a frame of the current chunk: wait returns right after the chunk that held it (tui.rs:1145-1171). |
| `read_before_start` |  |  | Selector: the hit chunk's read_ns is before the input line (premature, tui.rs:1150-1155). |
| `read_at_or_after_start` |  |  | Selector: the hit chunk's read_ns is at or after the input line (the complement of read_before_start). |
| `visible_within_bound` |  |  | Selector: the hit frame is stamped at most plan.bound_ns after the input line. |
| `visible_after_bound` |  |  | Selector: the hit frame is stamped more than plan.bound_ns after the input line. |
| `timeout_after_bound` |  |  | The timeout is stamped at least plan.bound_ns after the input line (wait returns at its deadline, tui.rs:1101-1110, 1145-1171). |
| `no_hit_seen` |  |  | No frame of the input's wait satisfies its predicate: a hit is reported, never a timeout (tui.rs:1145-1171). |

| 效果 | 契约 |
| --- | --- |
| `refuse` | OBSERVATION_INVALID naming the line's seq, machine, state, kind and the row's note. |
| `begin_proxy` | Record the proxy's identity (pid, start_time) and clock (boot_id, time_ns). |
| `open_connection` | Open the connection (R = W = R_prev = 0, no request) and its upload, download and client regions, keyed by the accept seq. |
| `connect` | Record the connection as connected. |
| `advance_read` | R_prev := R; R := offset. |
| `advance_write` | W := offset; every request of the connection whose interval end <= W and that has no upload completion yet gets this line's mono_ns as its upload completion. |
| `open_request` | Open a request (its line, start = mono_ns, at = the end of the previous request's interval, line_bytes, method, path, query) keyed by the request seq, last in the connection's order; when the client is `closed` or the download `shut` its P4 end is set to its start (it can get no response). |
| `set_interval` | Record head_bytes, length and range: the request owns [at, at + length) and joins the pending queue. |
| `record_command` | Record the command's (name, command_id). |
| `open_response` | Open the response (head = mono_ns, status, media, framing, length, body bytes 0, no event) keyed by the response seq; the request's response is it. |
| `advance_body` | The response's offset before the line := its body bytes; its body bytes := offset. |
| `record_event` | Record the event (its request, id, start, end, text_bytes) as the stream's last. |
| `end_response` | Record the body's end (mono_ns), items, watermark and tail; the request's P4 end is this line unless it already has one (a P4 end once set never moves); the response leaves the queue. |
| `record_client_eof` | Record the client's end of file. |
| `record_host_shut` | Record the end of file passed on to the host. |
| `record_host_eof` | Record the host's end of file and the download's pending bytes then (Q2). |
| `record_client_write` | Record the client write (its seq, n) as the one being forwarded and the download's pending bytes after it (Q1, Q2). |
| `record_client_shut` | Record the host's end of file passed on to the client: a P4 end (host_close) for every request of the connection without one. |
| `record_client_close` | Record the client's full close and its `via`: a P4 end (client_close) for every request of the connection without one. |
| `end_relay` | Record the relay's end and cause: a P4 end (relay_end, or proxy_stop after the stop) for every request of the connection without one. |
| `stop_proxy` | Record the stop's seq and instant. |
| `swap_back` | Record the names exchanged back. |
| `exit_proxy` | Close the proxy log; the model's requests and events are read from the instances. |
| `begin_run` | Record the driver's identity and clock. |
| `record_plan` | Record bound_ns, settle_ns and first_screen_ns. |
| `record_proxy` | Record the proxy's identity as the driver started it. |
| `release` | Record the release. |
| `open_first_phase` | Open the first phase (its size) as the current phase; the draft is empty. |
| `open_later_phase` | Open a later phase (its size) as the current phase; samples are keyed by the phase's seq, so a size measured again is another phase. |
| `open_attach` | Open the attach (start = mono_ns, deadline = start + first_screen_ns, no first hit) as the current expectation and the awaited point; the run reads chunks from here. |
| `record_child` | Record the spawned child's pid. |
| `record_chunk` | Record the chunk (read_ns, offset, its bytes) as the last out line. |
| `record_frame` | Record the frame (its facts, its index over the round, its chunk) as the run's last frame; when the first screen or an input is awaited without a first hit and its predicate holds at this frame, this frame is its first hit. |
| `record_first_screen` | Record the first screen (the hit frame, its chunk's read); the attach is no longer awaited. |
| `record_attach_settle` | Record the attach's stable time: the last out or frame line before the settle. |
| `publish` | Record the published TUI (unit, pid, start_time). |
| `register` | Record the registered TUI: the run's renderer. |
| `open_input` | Open the input (start = mono_ns, deadline = start + bound_ns, key, expected, single_line, its predicate with the replayed draft line and after_clear, no first hit) as sent, the awaited point and the current expectation; the draft becomes the replayed draft; a page key becomes the phase's last page key. |
| `record_hit` | Record the hit (frame, visible time, chunk read): the input is a pending sample of its phase. |
| `record_late` | Record the late hit: the input is sent, not a sample. |
| `record_timeout` | Record the timeout: the input is sent, not a sample. |
| `record_settle` | Record the settle (start_ns, its quiet instant). |
| `confirm_if_single_line` | When the checked line is the attach or a single_line input, every pending sample is confirmed (O2; a multi-line draft's check confirms nothing). |
| `hang_up` | Record the hangup: no chunk is read after it. |
| `record_tui_exit` | Record the TUI's exit instant. |
| `record_proxy_exit` | Record the proxy's reaping. |
| `exit_run` | Close the driver log; sent ids and confirmed samples are read from the instances. |

| 编码器 | 产物 | 阶段 B 交叉检查 |
| --- | --- | --- |
| `enc_request_line` | the request line (proxy.rs:498-524, 559-575, 598-611) | proxy.rs:583-611 Requests::feed：generated request lines (methods, raw paths with invalid UTF-8 bytes, queries whose decoded keys and values hold + & = % CR LF and non-ASCII) fed whole: the logged line_bytes equals the model for the model's shortest encoding and is never below it for any other |
| `enc_request_head` | the request head (proxy.rs:527-540, 613-645) | proxy.rs:613-645 Requests::feed：generated heads with and without a body and a Range: the logged head_bytes equals the model for the shortest head and is never below it |
| `enc_command` | the command body JSON (proxy.rs:586-595, 676-691) | proxy.rs:676-691 Requests::command：generated kind and command_id strings with quotes, backslashes, controls and non-ASCII through serde_json::to_vec: the bytes equal the model and the parse logs the same strings |
| `enc_response_head` | the final response head (proxy.rs:723-770) | proxy.rs:713-786 Response::feed：generated final heads (statuses, media, framings): the shortest one the parser completes has the model's length |
| `enc_sse_event` | one SSE event (parts.rs:222-254) | parts.rs:222-254 SseParser::feed：generated events (empty and non-empty ids, data): the shortest frame the parser yields has the model's length |
| `enc_json_facts` | the JSON page facts (proxy.rs:853-869) | proxy.rs:853-869 Response::end：generated items counts and watermarks: the shortest JSON the end reads them from has the model's length |
| `enc_frame_end` | a frame end's CSI sequences (screen.rs:178-247) | screen.rs:204-247 Screen::feed：generated byte streams of Show, Hide, CUP, 2J and text, cut into chunks: every frame end lies at or after the floor enc_screen_floor computes from the frames before it |
| `enc_screen_floor` | the screen stream's least offset at a frame end (screen.rs:204-247) | screen.rs:204-247 Screen::feed：the same streams: the shortest stream with a given sequence of ends and clears reaches each floor exactly |

| 物理上界 | 值 | 依据 |
| --- | --- | --- |
| `READ_BUF` | 65536 | proxy.rs:984: one client or host read fills at most `buf` (1 << 16) |
| `PENDING_MAX` | 262144 | proxy.rs:79, 998, 1006: a side is read only while fewer bytes than this wait |
| `KEEP_BODY` | 8388608 | proxy.rs:77, 586-590, 821-825: a command or JSON body is parsed from its first KEEP_BODY bytes |
| `CHUNK_MAX` | 65536 | tui.rs:547, 563-566: one master read fills at most `buf` (1 << 16) |
| `SETTLE_CAP_NS` | 5000000000 | tui.rs:1213 (settle(5 * SECOND)), 1176-1181: a settle ends as a cap past 5 s |
| `MIN_COLS` | 80 | screen.rs:44, 63-68: a size narrower than this is refused |
| `MIN_ROWS` | 12 | screen.rs:45, 63-68: a size lower than this is refused |
| `MS` | 1000000 | tui.rs:74, 742-743: bound and settle are whole milliseconds |
| `SECOND` | 1000000000 | tui.rs:75, 844: the first screen's bound is whole seconds |
| `PROMPT` | 2 | screen.rs:37: the editor row starts with "> " |
| `CSI_SHOW` | 6 | screen.rs:179, 222-224: ESC [ ? 2 5 h, the shown cursor a show_cup end needs |
| `CSI_HIDE` | 6 | screen.rs:180, 225-228: ESC [ ? 2 5 l, a hide end |
| `CSI_CUP` | 3 | screen.rs:182, 229-232: ESC [ H at its shortest (digits and `;` only), the show_cup end |
| `CSI_CLEAR` | 4 | screen.rs:181, 233: ESC [ 2 J, one clear counted |

| 生产者 | 新种类 | `of` | 契约 |
| --- | --- | --- | --- |
| proxy | `client_write` | accept | One successful client write (n > 0) of the download's pending bytes, before forwarded decodes them (Q1, Q2). |

| 生产者 | 种类 | 新字段 | 类型 | 契约 | 读取者 |
| --- | --- | --- | --- | --- | --- |
| proxy | `request` | `line_bytes` | int（1..） | Bytes from the request's start through its request line's CRLF (`end + 2` at proxy.rs:601). | request_line_completed_by_read, request_line_minimal, open_request |
| proxy | `request_head` | `head_bytes` | int（1..） | The head's bytes (`len` at proxy.rs:617); `length` stays the head and the declared body. | head_completed_by_read, head_minimal, set_interval |
| proxy | `client_close` | `via` | enum（hangup, read_error, write_error） | The call site that saw the close: hangup (proxy.rs:1067), read_error (1058) or write_error (1079). | close_via_consistent, record_client_close, group:relay_round |
| proxy | `client_write` | `n` | int（1..） | The bytes the write handed over (writable's Ok(n), proxy.rs:1073-1074, Q1). | down_pending_accounts, record_client_write |
| proxy | `client_write` | `pending` | int | down.pending's length after the write drained n (Q2). | down_pending_accounts, record_client_write |
| proxy | `response` | `framing` | enum（empty, length, chunked, close） | The body framing chosen at proxy.rs:748-759. | response_has_body, response_is_bodiless, framing_consistent, write_covers_increments, open_response, group:bodiless_end |
| proxy | `response` | `length` | int 或 null | The Content-Length of a length framing, else null. | response_has_body, response_is_bodiless, framing_consistent, write_covers_increments, open_response, group:bodiless_end |
| proxy | `response` | `write` | int | The seq of the client_write whose bytes completed this head (Q1). | in_forward |
| proxy | `body` | `write` | int | The seq of the client_write whose bytes this increment decodes (Q1). | in_forward |
| proxy | `stray` | `write` | int | The seq of the client_write that carried the stray bytes (Q1). | in_forward |
| proxy | `event` | `start` | int | The decoded body offset of the event's first field line (Q1). | event_contiguous, event_minimal |
| proxy | `event` | `end` | int | The decoded body offset just after the blank line that completed it (Q1). | event_completed_by_increment, event_minimal, record_event |
| proxy | `event` | `skipped` | int | The bytes of comment and blank lines the parser skipped between the previous event's end (the body's start for the first) and this event's start (Q1, heartbeats). | event_contiguous |
| proxy | `body_end` | `tail` | int 或 null | For an `sse` response the decoded bytes after the last event's end (comments, blank lines, an unfinished event; 0 for a bodiless one), else null (Q1, R-754). | sse_tail_closes |
| proxy | `host_eof` | `pending` | int | down.pending's length when the host's read returned 0 (Q2). | eof_pending_consistent, record_host_eof |
| proxy | `relay_end` | `cause` | enum（connect_failed, nonblocking, stop, both_shut, client_gone, poll_error, host_read_error, host_write_error, host_error） | Why the relay ended (Q2): connect_failed (proxy.rs:945), nonblocking (953: relay not run), stop (991), both_shut (991), client_gone (994), poll_error (1029), host_read_error (1093), host_write_error (1112), host_error (1115). | relay_end_cause_consistent, group:relay_round, group:connect_failed |
| proxy | `relay_end` | `pending` | int | The exchanges still queued at the end: requests with a parsed head whose response did not end (`pending.len()`, Q3). | pending_matches |
| proxy | `relay_end` | `tail` | int 或 null | For an `sse` response still open at the relay's end the decoded bytes after its last event's end, else null (Q1: a cut stream). | cut_tail_closes |
| driver | `plan` | `first_screen_ns` | int（1..） | The first screen's bound: first-screen-s * SECOND (tui.rs:844, Q4). | plan_in_whole_units, visible_within_first_screen_bound, open_attach |
| driver | `input` | `pre_text` | str 或 null | For a page key the text of its row at the screen's last frame before the input (null without a frame, when the row is off that frame, or for another key; tui.rs:1326). | predicate_not_on_screen, input_facts_by_key, open_input |
| driver | `input` | `after_clear` | int 或 null | For a resize the CSI 2J count at the TIOCSWINSZ (tui.rs:1365, Q7), else null. | resize_baseline, input_facts_by_key, open_input |
| driver | `frame` | `rows` | int（1..） | The frame's row count (screen.rs:369, Q7). | hit_predicate_holds, is_first_hit, check_agrees_with_last_frame, predicate_not_on_screen, target_within_rows, frame_snapshot_consistent, input_facts_by_key, no_hit_seen, record_frame |
| driver | `frame` | `clears` | int | The CSI 2J parsed through this frame end (screen.rs:233, Q7). | hit_predicate_holds, is_first_hit, check_agrees_with_last_frame, predicate_not_on_screen, clears_non_decreasing, resize_baseline, frame_end_encodable, no_hit_seen, record_frame |
| driver | `frame` | `top_ok` | bool | Row 0 holds every TOP_TOKENS text (screen.rs:371-375, Q7). | hit_predicate_holds, is_first_hit, check_agrees_with_last_frame, predicate_not_on_screen, frame_snapshot_consistent, input_facts_by_key, no_hit_seen, record_frame |
| driver | `frame` | `status_ok` | bool | The last row holds every STATUS_TOKENS text (screen.rs:376-379, Q7). | hit_predicate_holds, is_first_hit, check_agrees_with_last_frame, predicate_not_on_screen, frame_snapshot_consistent, input_facts_by_key, no_hit_seen, record_frame |
| driver | `frame` | `target` | str 或 null | The text of the row a page predicate in force names (the awaited input's TopRow, else the current expectation's), null when the row is off the screen or no page predicate is in force (screen.rs:362, Q7). | hit_predicate_holds, is_first_hit, check_agrees_with_last_frame, target_within_rows, frame_snapshot_consistent, input_facts_by_key, no_hit_seen, record_frame |
| driver | `settle` | `start_ns` | int | The settle's start (`end - limit` at tui.rs:1176, R-713). | settle_start_in_place, quiet_after_last_feed, quiet_within_cap |
| driver | `outcome` | ~~`status`~~（删除） | — | R-611/Q4: derived from the hit chunk's read_ns, the hit frame's stamp and the bound; never written | — |

| 生产者改动（阶段 B） | 种类 | 新增字段 | 改动 |
| --- | --- | --- | --- |
| proxy.rs:607 | `request` | line_bytes | add `line_bytes` (end + 2) to the request line. |
| proxy.rs:645 | `request_head` | head_bytes | add `head_bytes` (len) to the request_head line. |
| proxy.rs:968 | `client_close` | via | Relay::closed takes the call site (1058 read_error, 1067 hangup, 1079 write_error) and logs it. |
| proxy.rs:1073 | `client_write` | n, pending | new write point: after writable returns Ok(n) with n > 0 and the drain, log client_write with n and down.pending.len(), keep its seq for forwarded (no relay behaviour change, Q1). |
| proxy.rs:770 | `response` | framing, length, write | compute the framing before the line and log it with the Content-Length of a length framing and the seq of the client_write being forwarded. |
| proxy.rs:819 | `body` | write | log the seq of the client_write being forwarded. |
| proxy.rs:1150 | `stray` | write | log the seq of the client_write being forwarded. |
| proxy.rs:831 | `event` | start, end, skipped | parts.rs SseParser::feed (222-254) counts decoded offsets: a frame's first field line, its end after the blank line, and the comment and blank lines skipped before it; the event line logs them. |
| proxy.rs:865 | `body_end` | tail | for an `sse` response log the decoded bytes after the last event's end (0 when bodiless), else null. |
| proxy.rs:1089 | `host_eof` | pending | log down.pending.len() (Q2). |
| proxy.rs:945 | `relay_end` | cause, pending, tail | log cause connect_failed, pending 0 and tail null. |
| proxy.rs:961 | `relay_end` | cause, pending, tail | Relay::relay returns its exit cause (nonblocking when it did not run); log it with pending.len() and the in-flight `sse` response's parser tail (Relay::run holds `response`). |
| tui.rs:786 | `plan` | first_screen_ns | Driver::new takes first-screen-s and logs first_screen_ns. |
| tui.rs:1274 | `input` | pre_text, after_clear | input_line logs a page key's row text at the last frame and a resize's after_clear. |
| tui.rs:1089 | `frame` | rows, clears, top_ok, status_ok, target | feed logs the frame's row count, clears, the TOP/STATUS token checks and the page predicate's row text (the awaited predicate kept on the Driver beside `awaiting`). |
| tui.rs:879 | `outcome` | — | drop `status` (R-611). |
| tui.rs:1289 | `outcome` | — | drop `status` (R-611). |
| tui.rs:1205 | `settle` | start_ns | settle returns its start; settle_logged logs it. |
| tui.rs:1108 | （行为） | — | behaviour (Q3): next() tells the reader's end (End, Disconnected, ended_at; also 1115-1117) from the deadline; outcome() (1284-1293) writes `timeout` only when the deadline passed and an early end stops the driver with its own cause (stop line), never a timeout before the bound. |

| 写入点 | 种类 | 该处可能的（机器, 状态） → 行 | 上下文 |
| --- | --- | --- | --- |
| proxy.rs:270 | `begin` | proxy:init → #0 | run: after the bind and exchange, first line |
| proxy.rs:297 | `accept` | proxy:listening → #1 | the accept loop until the stop flag |
| proxy.rs:314 | `stop` | proxy:listening → #2 | after the accept loop |
| proxy.rs:328 | `swap_back` | proxy:stopping → #3 | after the relays are joined or timed out |
| proxy.rs:337 | `exit` | proxy:restored → #4 | last line |
| proxy.rs:607 | `request` | connection:relaying → #10 | Requests::feed on a client_read, a request line's CRLF found |
| proxy.rs:622 | `invalid` | connection:relaying → #12, request:line → #22 | an unparsed request head: of its request line when parsed, else of the connection |
| proxy.rs:645 | `request_head` | request:line → #19 #20 | a complete head |
| proxy.rs:651 | `invalid` | request:awaiting_body → #22, request:uploading → #22 | a Range that is not bytes=first-last, right after its head |
| proxy.rs:686 | `command` | request:awaiting_body → #21 | a command body read to its end |
| proxy.rs:693 | `invalid` | request:awaiting_body → #22 | a command body without kind and command_id |
| proxy.rs:731 | `invalid` | request:awaiting_body → #22, request:uploading → #22 | an unparsed response head (its request at the head of the line) |
| proxy.rs:770 | `response` | request:awaiting_body → #23 #24, request:uploading → #25 #26 | a final response head forwarded whole, for the pending queue's front |
| proxy.rs:800 | `invalid` | response:open → #31 | chunk framing |
| proxy.rs:819 | `body` | response:open → #27 | decoded body bytes forwarded |
| proxy.rs:831 | `event` | response:open → #28 | an SSE event completed by them |
| proxy.rs:840 | `invalid` | response:open → #31 | an SSE stream that does not decode |
| proxy.rs:865 | `body_end` | response:open → #29, response:bodiless → #30 | Response::end from forwarded (framed end) or the close-framed end at the host's EOF |
| proxy.rs:944 | `connect_failed` | connection:accepted → #6 | connect failed or the stop |
| proxy.rs:945 | `relay_end` | connection:accepted → NO_ROW | right after connect_failed |
| proxy.rs:949 | `connect` | connection:accepted → #5 | connected |
| proxy.rs:961 | `relay_end` | connection:relaying → #13 | the relay loop ended |
| proxy.rs:968 | `client_close` | client:open → #18 | hang-up, failed read or failed write, once |
| proxy.rs:1044 | `client_eof` | upload:open → #14 | a read of 0 |
| proxy.rs:1048 | `client_read` | connection:relaying → #7 | bytes read from the client |
| proxy.rs:1089 | `host_eof` | download:open → #16 | a read of 0 from the host |
| proxy.rs:1105 | `host_write` | connection:relaying → #8 | bytes written to the host |
| proxy.rs:1122 | `host_shut` | upload:eof → #15 | the client's EOF passed on |
| proxy.rs:1135 | `client_shut` | download:eof → #17 | the host's EOF passed on |
| proxy.rs:1150 | `stray` | connection:relaying → #11 | host bytes with no request pending |
| tui.rs:756 | `stop` | run:planned → #44, run:proxy_ready → #44, run:released → #44, run:first_phase → #44, run:attached → #44 | body returned an error: any state after plan |
| tui.rs:765 | `exit` | run:proxy_reaped → #43, run:hung_up → NO_ROW | last line (also after a stop: refused there; hung_up: no child was started) |
| tui.rs:780 | `begin` | run:init → #32 | Driver::new |
| tui.rs:786 | `plan` | run:begun → #33 | Driver::new |
| tui.rs:841 | `release` | run:proxy_ready → #35 | body, after D/release |
| tui.rs:852 | `registered` | attach:published → #49 | body, after D/tui-registered.json |
| tui.rs:860 | `phase` | run:released → #36, run:attached → #39 | the first size (842), a resize (1367) |
| tui.rs:879 | `outcome` | attach:spawned → #46 | first_screen: a seen first screen only |
| tui.rs:957 | `proxy` | run:planned → #34 | start_proxy after the ready file |
| tui.rs:1030 | `attach` | run:first_phase → #37 | start_tui, before the spawn |
| tui.rs:1037 | `child` | attach:spawning → #45 | start_tui, after the spawn |
| tui.rs:1063 | `tui` | attach:stable → #48 | publish_tui |
| tui.rs:1084 | `out` | run:attached → #38 | feed from drain, wait or settle |
| tui.rs:1089 | `frame` | phase:open → #52, phase:settled → #56, input:awaiting → #57 | feed: of the awaiting input, else the current phase |
| tui.rs:1205 | `settle` | attach:first_screen → #47, phase:open → #55, input:late → #62, input:timed_out → #63 | settle_logged: the attach (886), a phase end (924), a late or unseen input (1309) |
| tui.rs:1232 | `check` | attach:registered → #50, attach:checked → #51, input:seen → #65, input:settled → #64, input:checked → #66 | check_chain: key (1322), resize (1359), end_phase (925), after (1310) |
| tui.rs:1274 | `input` | phase:open → #53, phase:awaiting_resize → #54 | input_line: key, resize |
| tui.rs:1289 | `outcome` | input:awaiting → #58 #59 #60 | outcome: seen, late or premature |
| tui.rs:1292 | `timeout` | input:awaiting → #61 | outcome: unseen |
| tui.rs:1406 | `hangup` | run:planned → NO_ROW, run:proxy_ready → NO_ROW, run:released → NO_ROW, run:first_phase → NO_ROW, run:attached → #40 | finish: on every path (after a stop: refused there) |
| tui.rs:1409 | `tui_exit` | run:hung_up → #41 | finish, when the TUI was spawned |
| tui.rs:1419 | `proxy_exit` | run:hung_up → NO_ROW, run:tui_reaped → #42 | finish, when the proxy was started (hung_up: no TUI spawned, after a stop only) |
| proxy.rs:1073 | `client_write` | connection:relaying → #9 | phase B: after a client write of n > 0 bytes, before forwarded decodes them (Q1, Q2) |

引用未声明写入点的行：无。

| 写入点 | 无行的（机器, 状态） | 说明 |
| --- | --- | --- |
| proxy.rs:945 | connection:accepted | only right after connect_failed, which refuses the connection |
| tui.rs:1406 | run:planned | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed |
| tui.rs:1406 | run:proxy_ready | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed |
| tui.rs:1406 | run:released | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed |
| tui.rs:1406 | run:first_phase | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed |
| tui.rs:1419 | run:hung_up | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed (no TUI was spawned; when start_proxy failed after the spawn the line's `of` is null, tui.rs:943-957) |
| tui.rs:765 | run:hung_up | only after a stop line, which refuses the run at its own seq: the teardown lines are never placed (no proxy and no TUI: the project or the PTY failed before them, tui.rs:827-828, 1407-1420) |

| 写入点 | 拒绝的守卫 | 说明 |
| --- | --- | --- |
| proxy.rs:961 | upload_delivered_whole, relay_end_cause_consistent | an upload not delivered whole at the relay's end (the stop, a host error, a client gone with bytes unwritten): the proxy counts it truncated and exits 1 (proxy.rs:955-959, 333-336), refused here at its seq |
| proxy.rs:328 | all_relays_ended | a relay not joined within the stop bound: the proxy exits 1 (proxy.rs:318-325, 333-336), refused here |
| tui.rs:1232 | check_ok | O2: a failed check stops the driver |
| tui.rs:1205 | settle_quiet | a cap or eof settle stops the driver |
| tui.rs:1292 | timeout_after_bound | at AT a timeout before the deadline when the TUI ended (tui.rs:1108): no normal measured run reaches it (the settle that follows ends in eof and stops the driver); phase B writes the early end as its own stop cause (PRODUCER_CHANGES tui.rs:1108, Q3) |
| proxy.rs:831, 607 | event_stream, event_json, query_as_host_reads | stricter than the proxy, which logs what it forwards: the host serves no other (R-308, Q5, http.rs:1912-1922) |
| tui.rs:1419, proxy.rs:337, tui.rs:765 | proxy_exit_clean, exit_status_zero | a non-zero exit is the producer's own statement that its evidence is incomplete |
| tui.rs:1409 | not_killed, signal_valid, master_closed | a TUI killed after its bound or a master not closed: the run did not end by the normal hangup (Q5); the normal hangup's exit code (129 observed) is accepted |
<!-- tui_machines:end -->

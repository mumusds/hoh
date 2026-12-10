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
`derive.REQUIRED['TEST-064-01']['release']` 仍为 `None`，各子句结果只列在子例记录 `m4/scale/record.json` 的 `clauses` 中，
经 `collect.read_subcases` 并入 m4-measurements.json 的 `subcases.scale`，不进入 `derive`，不改变任何阶段的状态（lead 裁定
Q7、Q11）；S4 再把它们接成 release 行。

| 子句 | 判定函数 | 判定 | 规格来源 |
| --- | --- | --- | --- |
| (1) fixture | `fixture_clause(phase, record, facts)` | fixture_verify 耗时 ≤ min(600, 阶段上限)；manifest 的 sha256 等于 `m4_reference.fixture`（`fullmatch`）；两次列目录都没有清单外的文件（含 `-wal`/`-shm`/`-journal`）、缺项或大小不符；复制的 project/ 文件哈希等于清单；readback 除 `journal_mode_immutable` 外等于 manifest；规模只由 readback 自身计出（100 Run、每 Run 恰好第 1–10 轮已关闭、≥1,000,000 事件且 max_seq ≥1,000,000、≥10,000 个 16 KiB 已登记且被引用的对象、无缺失或不符的对象文件）；两个克隆的 integrity_check 都是 `[['ok']]`。缺记录为 `FIXTURE_MISSING`（FAIL，不是 SKIPPED） | AC-064-01 Given/Then；CR-042；ADR-042 决定 3 |
| (2) backfill | `backfill_clause(phase, clones, fixture_readback, control)` | 阶段耗时 ≤ min(600, 上限)，两个克隆的 span 与各自 integrity_s 之和不超过阶段耗时（Q12：integrity_s 计入阶段总数并逐克隆列出）；两个克隆首次 ready ≤30 s 并各自列出；kill 点 0 < indexed_through < H 且 indexed_through < target、target ≥ H（在 H 处或 0 处杀都不算）；kill→reconcile 与 kill→ready 各 ≤30 s；续建不重置（g_r = g_kill、T_r ≥ P_last、ready_r 为 false、P_seen 等于触发点），并且读到 index_ready=true 的时刻 `index_ready_mono` 等于 t0_mono + index_ready_s（容差 1e-6 s）且晚于 kill 后的 ready（否则 `BACKFILL_CLOCK_RESET`）；H 之后新增事件中控制 Run 的事件单列，其余只能是 reconcile 与 runner.diagnostic，且 diagnostic 数等于 readback 的 attempt.tracking 数（Q10，不用字面数）；控制 Run 只在 normal 克隆、且与探针记录的 id 完全相同；两个克隆在同一 H 的索引完整、摘要相等；ui_task_heads 行数等于 tasks_by_role_state 之和、两克隆 heads 摘要相等，状态直方图只列出不比较（Q10） | AC-064-01 Then；CR-028 l.317；ADR-042 §9；lead 裁定 D-R23-2、D-R23-6 |
| (3) 重建期间的控制 | `rebuild_control_clause(sequence, persisted, children)` | 以应答顺序判定（不用时钟）：StartRun 之前与 CancelRun 之后各有一次 getRun 200 且 `index_status` 为 rebuilding（否则 `REBUILD_WINDOW_MISSED`，FAIL，不重试，Q14）；StartRun 恰好一次 202；Pause 与 Cancel 依次在窗口内，最后一次尝试 202，之前至多一次 409 STALE_REVISION，重试的 revision 必须是其后 getRun 读到的（G2）；Cancel 只在暂停落定之后发出：被接受的 Pause 与第一次 Cancel 之间有 getRun，最后一次读到 PAUSED 或 revision 超过第一次读，且 Cancel 的 expected_revision 等于最后一次读到的（否则 `CONTROL_CANCEL_UNSETTLED`）；窗口内三条分页路由（run timeline、project timeline、inputs）都是 503 DB_BUSY `index_rebuilding`；停机后读回控制 Run 的状态为 CANCEL_REQUESTED 或 CANCELLED，Pause 与 Cancel 的 command_id 已持久化；控制 Run 的 tasks、attempts、sessions、leases 行数都是整数 0（否则 `CONTROL_DISPATCHED`）；子进程观察有效（`watched`、至少一次轮询，否则 `OBSERVATION_INVALID`），观察到的每个 host 子进程都是 cancel 工作区记录的五个 git 只读命令之一（argv 逐项匹配，diff 的基准是 40 或 64 位小写十六进制 id）且已结束，否则 `CONTROL_CHILD`；PASS 列出这些子进程（G1） | AC-064-01 Then；CR-044 CR044-104；CR-028 l.317「控制ACK持久」；lead 裁定 Q1 A、G1、G2 |
| (4) 分页 | `paging_clause(chains, reference, errors, inputs, truncated)` | 每条链从第一页走到 next_cursor 为 null，链内 H 不变；每页 ≤ limit 项、正文 ≤256 KiB；seq 严格递增，且整条链等于停机后 events 表在该链 H 下的权威 seq 列表（Q9）；末页重放结果相同；Run/iteration/attempt × limit 100/500 六种组合都出现；两条路由的错误码（project limit 0/501 → 400 QUERY_INVALID，run limit 0/501 → 404 BAD_REQUEST，未知 Run 的 timeline 与 inputs → 404 RUN_NOT_FOUND）；每个 fixture Run 的 inputs 第一页为空、无 cursor、watermark 等于所请求的 H | AC-064-01 When/Then；contracts/openapi.json TimelinePage、InputStatePageRef；lead 裁定 Q4、Q5、Q6、Q9 |
| (4) EXPLAIN | `explain_clause(plans, register)` | 黄金登记文件 `timeline-register.json` 中每条 timeline 语句（TimelineRun、TimelineIteration、TimelineAttempt）的计划包含它登记的全部 SEARCH 行，登记的索引都出现在其中，且没有任何 SCAN 行 | AC-064-01「EXPLAIN用指定索引，无全库加载」；lead 裁定 Q8 |
| (5) 查询 p95 | `query_p95_clause(samples, ready, timer, host, truncated)` | 每个 (filter, limit) ≥100 个样本（Q3），全部 200，全部在显示索引 ready 的 getRun 结束之后开始；时钟为 `outer_http`（Q13：编排进程在请求写出前与正文读完后各读一次 CLOCK_MONOTONIC），计时进程不是 host；p95（`judge.p95`，最近秩）≤500 ms | AC-064-01 When/Then「查询p95≤500ms」；CR-028 l.300；lead 裁定 Q3、Q13 |

三个读法（lead 裁定）：Q4，过滤器取 AC 原文列举的 Run、iteration、attempt（不加 project 与 openapi 的其他参数）；Q5，410
CURSOR_EXPIRED 只在 debug 覆盖（`test_064_01_inputs_generation_410` 等），release 没有不改索引版本就能触发它的路径；Q6，多页
inputs 只在 debug 覆盖，release 覆盖 100 个 fixture Run 的空 inputs 页（fixture 没有 input）。

**驱动。** `scale_probe.py`（`Probe`）只在 release 入口的 normal 克隆上运行（Q2；kill 克隆与测试都不传探针），在 `backfill._subcase`
的三处被调用：首次 ready 之后、索引仍在重建时（控制 Run 与分页 503；Pause 之后每 `POLL_S` 读一次 getRun，直到 PAUSED 或 revision 前进，至多 `SETTLE_S`，Cancel 用最后读到的 revision，G2；从 StartRun 起每 `CHILD_POLL_S` 读一次 host unit 的 ControlGroup 及其子 cgroup 的 `cgroup.procs`，记录每个进程的 pid、启动时刻与 argv，host 停止前再读一次并确认每个都已结束，G1）；读到 index_ready=true 且客户端结束已判定之后（ready 的
getRun、各过滤器与 limit 的链、错误码、inputs）；停机且 T03 的 invariants 与索引摘要读完之后（经 helper 读控制 Run 的持久行、
黄金语句的 EXPLAIN QUERY PLAN、各链在其 H 下的权威 seq）。它只记录事实，失败记入子例记录，从不抛进克隆：克隆记录仍是 T03 的。
iteration 过滤器的目标用索引的键 `<run>/iteration/<n>`（n 为该 Run 此前 `iteration.completed` 的个数加 1，键长不超过 MAX_ID 160）；iteration 的权威划分取索引自己的规则：第 N 轮是该 Run 第 N−1 个与第 N 个 `iteration.completed` 之间（不含前者、含后者）的事件；attempt
是该 Run 中 `$.attempt_id` 等于它、且在该 Run 下登记过的 attempt 的事件。

**上限（Q15）。** 每部分 `PROBE_S` = 30 s，且不超过阶段截止时刻减去其后还要运行的部分的预留：`KILL_CLONE_RESERVE_S` = 175 s
（C5 attempt 11 的 kill 克隆从 t0 到读回结束 163.2 s，加余量），停机之前的两部分另减 `NORMAL_READBACK_RESERVE_S` = 150 s
（normal 克隆停机到读回结束 141.9 s，加余量）；单个请求 `REQUEST_S` = 10 s，暂停落定 `SETTLE_S` = 10 s，轮询 `POLL_S` = 0.05 s、子进程 `CHILD_POLL_S` = 0.001 s，都受该部分截止时刻约束。到达上限记 `truncated`，
子句 (4)(5) 因此为 FAIL（`PROBE_TRUNCATED`），不以更少的样本 PASS。

**读回中的控制 Run。** `candidate_readback.invariants` 与 `index_digest` 增加 `control_runs`（探针记录的精确 id）：这些 Run
自己的行从状态计数与带 run_id 列的索引表中剔除，逐表计数列在 `control`/`control_rows` 中；只有快照之后新增且属于控制 Run
的 outbox 行及其收据离开比较。attempts、effects 与对象从不剔除，控制 Run 的 Attempt 仍是 `FIXTURE_NOT_QUIESCENT`；不传控制 Run
时每条语句与每个结果都与 S1 之前相同。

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
团队文件的小项目的首次 backfill 期间，经产品 host 的 HTTP 依次发出 StartRun、PauseRun、（暂停落定后）CancelRun：三个都是
202，Pause 与 Cancel 已持久化，没有 Attempt、session、lease 或 task，窗口内 host 的子进程只有 cancel 工作区记录的五个 git
只读命令（经 git trace2 取得 argv）且都已结束。`m4_backfill_release_service_path`（组件）的 normal fixture 由 fixture host
的生产命令路径加入一个 Run（无规格，BLOCKED 后取消），service.py 在 normal 克隆上运行同一个 `Probe`，只核对与重建窗口长短
无关的事实（各部分无异常且未截断、StartRun 202、ready getRun、run 过滤器的链、两条路由的错误码、inputs 首页、子进程观察来自
cgroup）；子句本身只在 release 规模判定。该组件的 fixture 留有上一代已就绪的索引，重建期间 getRun 已显示 ready、分页为 200，看不到 release 首次 backfill 的重建窗口，所以窗口相关的事实只由 debug 门禁与 release 记录覆盖。单独迭代实测该组件测试约 129 s。

**已知风险。** release 上子进程只能由本进程轮询 `cgroup.procs` 与 `/proc/<pid>/cmdline` 读到；一个只以僵尸状态被看到的 git
子进程没有 argv，会被判 `CONTROL_CHILD`（FAIL）。debug 门禁用 trace2 不受此限，release 的 host unit 不设 trace2（private.py
不在 S1 范围内），由首次正式运行的记录确认。

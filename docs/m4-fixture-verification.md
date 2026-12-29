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

## ENOSPC 克隆与轮次（S2-D 第 1、2 部分，S2D-R1、R2、R3、R4、R9）

第二份回环镜像由 `scripts/dev/test-infra.sh --m4-clone` 创建，不属于 `--m4-only`，因此 CI 的 `--m4-only` 不会造它。镜像为稀疏 ext4，挂载选项 `loop,nosuid,nodev`，属主是运行脚本的用户，记在 `.hoh-dev/test-infra.json` 的 `m4.enospc_clone`。不带 `--m4-clone` 的运行（`--m4-only` 与完整运行）保留已有的这一项；64 MiB 的 `m4.enospc` 不变，恢复测试继续用它。镜像和挂载点必须用绝对路径，逐项与 64 MiB 设施的两条路径比较，不能相同或交叉共用（退出 64）。路径中的冒号按原字符处理。镜像、挂载点和 lost+found 任一为符号链接时拒绝操作。改动任何东西之前先核对现状：已有镜像须恰为记录的大小，已有挂载须是由该镜像支撑的 ext4 且带 `nosuid,nodev`，否则退出 69、只说一行、什么都不改。挂载后把挂载点与 `lost+found` 都交给该用户，因为轮次要读得到它是空的。记录里的 `cleanup` 命令按 shell 规则加引号。设施缺失是轮次的失败，从不记为跳过。

`ENOSPC_CLONE_MIB=2048` 是上界，不是测量值。加数写在 `scripts/dev/test-infra.sh` 的注释里：state.db 784461824、对象 173365637、其余项目文件 143，合一个项目 957827604；索引增长未测，按另一份 state.db 784461824 封顶；WAL 峰值 `2 * 1000 * 4096 = 8192000`（默认 `wal_autocheckpoint` 1000 页，检查点进行时还可以再积一轮）；预置日志 `4 * 8388608 + 8388607 = 41943039`；`min_free` 33554432；余量 67108864。合计 1893087763 字节，约 1805 MiB，向上取 2048 MiB。未列入合计、由向上取整覆盖的有：21,006 个对象按 4 KiB 块对齐（约 +34 MiB）与 ext4 自身的开销（131072 个 256 字节 inode 共 32 MiB，另有日志）。每次带 `--m4-clone` 的运行都要求镜像所在文件系统的剩余字节不少于这份稀疏镜像尚未占用的字节再加 1 GiB。

`fixture/` 与 `sqlite-helper/` 是 `fixture_verify` 的身份集（`IDENTITY_DIRS`）：其中每个受跟踪的字节都要与预制的百万事件 fixture 的清单一致，改一处就让每次正式运行以 `FIXTURE_PROVENANCE` 失败。`tests/bundle/test_m4measure_identity.py` 固定这份清单，所以这种改动先在 bundle 里失败。要改它就得重新预制 fixture，由 lead 决定。`on_disk` 因此保持原样，只接受项目盘；轮次对自己的挂载点另作证明，不经过它。

**每次运行前由 lead 重置专用镜像。** 首次用 `bash scripts/dev/test-infra.sh --m4-only --m4-clone` 准备并登记。留存上一轮所需的证据后，每次运行前执行 `bash scripts/dev/test-infra.sh --m4-clone-reset`。此操作会清空已登记的 2048 MiB 镜像。重置只使用 `m4.enospc_clone` 登记的路径，同时对照环境和登记中的 64 MiB 设施，保留该设施不变。登记无效、镜像缺失或大小不符、已有挂载与登记不符或卸载失败都退出 69，不更改设施或登记。

- 仍挂载时，核对通过后先卸载。遇到 EBUSY，等使用者退出后再重试。
- 格式化或重新挂载失败，或虚拟机重启后挂载丢失，保留镜像和登记，重跑同一条 `--m4-clone-reset` 命令。预检通过且已无挂载时跳过卸载，从格式化继续。
- 每次格式化前都再次核对挂载点和镜像。只有 `mountpoint` 返回 32 且 `losetup -j` 成功并返回空结果时才继续。仍有挂载、loop 占用或查询失败都退出 69，不格式化也不更新登记。若刚卸载的 loop 尚未释放，等释放后重跑。
- 格式化后依次重新挂载、交给当前用户、更新登记。若在交接属主或写登记时失败，重跑重置命令会重新核验、卸载并格式化。准备命令 `--m4-clone` 则复用已核对的挂载。

`backfill.release_phase` 在发布摘要前只调用一次 `enospc_round.run`。输入与结果都须恰好按 `backfill-normal`、`backfill-kill` 的顺序各出现一次，二者均 PASS 且各自 `resources_ended=true`。发布记录、取消后的重写、未执行、拒绝和超时路径均不触发轮次。阶段从启动时计时，派发和读入也占用预算。轮次的绝对截止时间比阶段早 20 s，轮次内预留 40 s 收尾，至少需要 60 s 工作时间。预算不足记 `NOT_EXECUTED/ROUND_BUDGET`。进入轮次时已无剩余时间就只更新阶段摘要，不尝试写轮次记录。挂载验证、复制、helper、HTTP、停机、读回与记录都受截止时间约束。达到时限后每秒重发一次告警，让客户端停机超时后 host 仍有机会停止。退出时解除两次定时器，防止告警打断第一次解除。超过时限才完成的停机也失败。轮次开始前保存原信号掩码。正常停止和异常收尾期间都阻塞 INT、TERM、HUP。设置屏蔽时收到中断，先记下中断并重新屏蔽，继续收尾。写记录后恢复原掩码，先到的中断优先传播。

`enospc.hold` 以 `O_DIRECTORY|O_NOFOLLOW` 打开挂载目录，收尾前一直持有。核对 mountinfo 的精确挂载点、根 `/`、ext4、主次设备号与目录的 `st_dev`、当前用户属主、loop 设备的 backing file 与登记镜像的设备号和 inode、镜像大小。另一设施未登记时可继续，已登记则必须能读回并确认两者不同。宿主文件系统必须能容纳镜像尚未分配的字节，另留 10 GiB。以上条件不成立记 `FACILITY_MISSING`。镜像根目录只能有空的 `lost+found`，通过持有的描述符无跟随地打开并核对设备。缺失、链接、非空或上轮残留都以 `FACILITY_DIRTY` 拒绝。

每个写入步骤和删除填充文件前都重新核对挂载身份，发生变化记 `FACILITY_LOST`。只在刚创建的 `round-<exec id>` 下写入，按设备号与 inode 核对目录。打开填充文件前先登记名字，排他创建后才记录身份，身份未证实时禁止删除。无缓冲的 `os.write` 按实际写入量累计，短写也计入镜像大小加 1 MiB 的上限。写入、同步或关闭报错时记录 errno，只有 ENOSPC 表示满盘，EDQUOT 记 `FILL_QUOTA`。实际剩余未降至目标时记 `LOW_SPACE_NOT_REACHED`。填充文件名消失才算清理成功。成功、失败和中断均保留克隆目录。

轮次复制 `fixture_verify` 已造好的 `backfill-normal` 项目（一份项目，不是整个 fixture 根），`clone_project.rebind`，在 host 首次启动之前种下日志（`host.log.1` 到 `host.log.4` 各恰好 8 MiB，`host.log` 为 8 MiB 减 1 字节，各带自己的标记），再经第二个 `private.Backfill`（`<exec id>-enospc`，登记在 release 组，由 guardian 的收尾结束；决定 1：不直接 `__host`）启动候选。轮转由候选 host 自己的 `RotatingLog` 完成。账本记录 client、host 和填充文件的最终读回，client 可以启动 host。证明 host 已结束需要单元已停止，且原 PID 的启动时间已变化，或读取得到 ENOENT、ESRCH。其他身份读取错误记未知，禁止读库，轮次失败。最终有任一项未证明结束就记 `ROUND_STOP`。

预制夹具的 Run 已结束。对它提交 `SendInput`，host 在检查修订号和剩余空间之前就会以 409 `ILLEGAL_TRANSITION` 拒绝。因此夹具的 Run 只供 `attach` 启动服务。host 就绪后，轮次向 `POST /v1/commands` 提交两次 `StartRun`（BUILD，交互式，无 run_id，初始修订号 0）。两次创建均须在填充前取得 202，所有 202 的正文都须确认本次命令标识、状态为 `ACCEPTED`，并返回对应的 Run 标识和递增的修订号（创建时须返回互异的新 Run 标识，修订号可为任意非负整数），否则记录响应并停止轮次。轮次按下表操作。

| 磁盘状态 | Run | 顺序与预期 |
|---|---|---|
| 低空间 | 第一个 | 32 KiB `SendInput` 得到 503 `STORAGE_LOW_SPACE`，随后 `PauseRun`、`CancelRun` 各得到 202 且持久化 |
| 满盘 | 第二个 | 32 KiB `SendInput` 得到 503 `STORAGE_LOW_SPACE`，原 host 仍健康 |
| 删除两个填充文件后 | 第二个 | `SendInput`、`CancelRun` 各得到 202 |

暂停和取消请求被接受后，host 还会自行推进 Run 的状态和修订号。每次向已有 Run 提交命令前先 `GET /v1/runs/{run_id}`，核对身份并用返回的修订号作 `expected_revision`。只对 409 `STALE_REVISION` 再读、再发，每次换命令标识和幂等键，最多重试三次。其他响应以及第四次请求的响应直接交给对应步骤判定。记录中 `starts` 保存创建响应，`reads` 保存各次读取的状态和修订号，`answers` 逐次保存命令、修订号及响应，包含所有冲突。

轮转比较保留原有文件的相对路径和 SHA-256。新 Run 可新增文件，满盘时与停机后分别在 `added.full` 和 `added.stopped` 按 attempts、objects 列出相对路径。原文件丢失或摘要变化均失败。私有管理器使用空 HOME 和系统工具路径。host 停止后，`agent_activity` 记录只读核对结果，包括两个 Run 的标识、关联到进程或会话的尝试，以及启动前水位之后的 `attempt.tracking`、`adapter.agent_start`、`adapter.turn`、`adapter.turn_failed`、`session.native` 事件计数。缺少任一 Run 或出现上述尝试或事件均失败。

轮次通过 `collect.bound_json` 写一次 `m4/enospc/record.json`，保留 host 启动与就绪、逐次响应、判定与资源读回。轮次把各项判定使用的输入保存在 `m4/enospc/inputs.json`，记录中列出其摘要。作为 backfill 的组件，满盘轮次沿用 component 模式。合并时核对正式阶段指向阶段摘要的引用，以及摘要指向本轮记录的引用。阶段摘要 `m4/backfill/phase.json` 的 `enospc_round` 字段给出名称、状态、原因和记录摘要。记录写入失败时清理本线程的临时文件，在该字段保留已观察事实并记 `RECORD_WRITE`。告警写入再失败也记录原因。S4 要求轮次记录完整且各项通过，缺项或失败使 backfill 失败。

判定函数先用同一个校验器核对事实：固定字段的键集合精确相等，先查缺键和多余键再读值，类型精确（整数不是布尔值，数值有限且非负），必需的集合非空；否则是 `OBSERVATION_INVALID` 并指出字段，不抛异常，也不会 PASS。日志轮转按 `crates/hoh-app/src/host/log.rs`：种下的五个文件摘要互异；之后恰有 `host.log` 与 `host.log.1` 到 `.4`；`host.log.1` 的开头是种下的 `host.log`、种下的当前段大于 0 且小于 8 MiB，轮转出的段恰为 8 MiB。`host.log` 是非空新文件，`.2` 到 `.4` 的大小与摘要分别等于上移前的种子。必须观察到满盘且 healthz 为 200。低空间、满盘和恢复请求出现迟到或错误时只记录原始事实，禁止按响应状态码判通过。低空间与满盘的 503 都必须是产品自己的 `STORAGE_LOW_SPACE`（`http.rs`，CR-028 §5）。证明 host 已结束后，helper 只读查询 `commands`、`input_queue`、`events`，逐一查找所有未受理的 `SendInput` 标识（含重试前的请求），核对低空间下的暂停和取消、恢复后的输入和取消均有命令行，且恢复输入在 `input_queue` 中有对应行；`state` 为 `REJECTED` 时，原因只能是 `run_ended` 或 `commander_wake_closed`（轮次随后取消该 Run，产品会这样拒绝尚未处理的输入），并逐个比对已登记对象与 `artifacts` 行。没有走到的观察列在 `not_observed`：没有失败但清单非空时，轮次是 `INCOMPLETE` / `NOT_OBSERVED`，不是 PASS。

backfill 记录增加 `steps_s`，不改变各步在做什么。克隆记录的 `steps_s` 是同一串时间标记切出的连续、互不重叠的区间：`rebind`（不含其 integrity）、`integrity`（`project_row.integrity_s`）、`outbox`、`first_ready`、`index`（ready 之后；kill 克隆为 kill 之前与重启就绪之后两段之和）、`kill_restart`、`client`（索引完成之后对客户端的等待）、`probe_ready`、`stop`、`readback`，其余归 `other`；总和等于 `steps_wall_s`。没跑或没跑完的步为 null。与这些步并行的客户端结束时间另记在 `concurrent_s`。阶段记录列出 `install`（`private.Backfill.start`）、`integrity` 与 `readback`：后两项只对各步齐全的克隆求和，克隆名列在 `steps_clones`。没有 `copy` 键：复制属于 `fixture_verify`。`derive.REQUIRED`、判定阈值、`PHASES` 与阶段时限都不改。

## 判定函数（M4-T10 S0，`judge.py`）

`scripts/product/m4measure/judge.py` 为 T05/T07/T10 之后的 release 子例提供纯判定函数：只读调用方已核验
（`collect.checked_file`）并解析的记录，不访问文件、进程或时钟。`terminal_p95`、`rss_bounds`、`coalesce_windows` 返回
`derive.result()`。`p95_rank` 与 `p95` 返回整数。`measured_row` 返回 release 行（引用不合法，或 PASS 没有摘要时，把该行改成
FAIL）。`descriptors` 返回样本描述列表。缺失、格式不符或样本不足一律 FAIL 并带原因，不会以更少的样本 PASS。AC 原文写明的阈值
（输入 100 ms、事件 500 ms、每尺寸 1000 样本、150 MiB、256 MiB、50 ms、16 KiB）是模块常量，不是参数，驱动不能调低。RSS 覆盖用的
数字不是 AC 原文，是由 CR-028 §5.1 测量表「活动60s、idle10s，100ms采样」推导的，下表每一处都标「推导」。
`derive.REQUIRED` 保留 TEST-012-01（M4-T05）的八种块与 TEST-015-03（M4-T07 S5b）的 `paste_rss`，S4 为 TEST-015-05、
TEST-064-01、TEST-064-02 登记了下表的 release 行，不再有 `NOT_DELIVERED` 的占位行。`measured_row` 生成的通用结果
不能代替 T05 与 T10 的专用判定。

| TEST | debug 条数 | release 子例与行名（按输出顺序） |
| --- | ---: | --- |
| TEST-015-05 | 0 | tui-block 的 input、event、keys、windows、start_identity |
| TEST-064-01 | 10 | fixture 的 fixture、old_binary，scale 的 backfill、rebuild_control、query_p95、paging、explain，enospc 的 range、disk、rotation、reference，tui-block 的 virtual、slow |
| TEST-064-02 | 2 | tui-block 的 input、rss、markers、anchors、cache |

`t10_rows.py` 列出每一行依赖的记录和子句。判定发生在所属阶段。合并时核对本次执行标记、文件和摘要、子句集合、失败列表及所需子句的结果。
缺记录、缺文件、重复、错轮、失败或未执行都不能通过。环境拒绝仍由 `admission.merge` 处理。debug 按完整 libtest 名称逐行检查，合并时不重判其原始观察。
组件自测不能作为验收。

| 函数 | 判定 | 规格来源 |
| --- | --- | --- |
| `p95_rank(n)`、`p95(values)` | 升序第 ceil(0.95×N) 项（从 1 计），全部样本参与，冷启动与慢样本都保留。返回整数，不是 `derive.result()` | CR-028 §5.1 末段；ADR-042 决定 2；与 `derive.py` 的 `sse_fast` 同一定义 |
| `terminal_p95(kind, samples, renderer, sent, timer)` | 调用方传入该 kind 每个尺寸已发送的 id（`sent`）和外层计时器的 (pid, start_time)（`timer`）。80×24 与 180×40 各 ≥1000 个不重复样本，**input 与 event 都按尺寸分别计**（AC-015-05 Given「80×24与180×40各≥1000样本」；event 不并成一笔总数，最严读法，只会多判 FAIL）。已见集合不等于已发集合为 `SAMPLE_LOST`（丢掉最慢样本，或多出一个未知 id）；发送数与已见数的 1000 下限都保留。`input` p95 ≤100 ms，`event` p95 ≤500 ms。可见时刻须来自外层终端（`clock=outer_pty`），计时进程不能是 renderer；每个样本的 timer 必须等于调用方传入的外层计时器，否则 `CLOCK_SOURCE`。未传入 `sent` 或 `timer` 为 `OBSERVATION_INVALID`。其余原因：`SAMPLE_COUNT`、`DUPLICATE_SAMPLE`、`RENDERER_CLOCK`、`CLOCK_ORDER`、`LATENCY_INVALID`、`LATENCY`、`KIND_UNKNOWN`、`SAMPLE_INVALID` | AC-015-05 Given/Then、AC-064-02；ADR-042 §9；lead 裁定 2026-12-09（R-103、R-104、R-106） |
| `rss_bounds(ticks)` | 只收 `/proc/<pid>/status` 的 VmRSS（`memory.current` 为 `RSS_SOURCE`）；每个 tick 同时有 host 与 TUI（否则 `RSS_SAMPLE_MISSING`）；格式不符为 `SAMPLE_INVALID`，读数异常为 `OBSERVATION_INVALID`。idle 每个 tick host+TUI ≤150 MiB（`RSS_IDLE`），active 每个 tick host、TUI 各 ≤256 MiB（`RSS_ACTIVE`）。覆盖按阶段判定，三条都是推导，不再用 tick 数下限（旧推导 idle 100、active 600 不是门槛）：跨度 ≥ 阶段时长 − 采样间隔（推导：idle 9.9 s、active 59.9 s）；相邻间隔均 ≤ 2×采样间隔（推导：200 ms；大于两个间隔的缺口观测不到其间的 RSS 峰值）；平均间隔 ≤ 1.05×采样间隔（推导：1.05×100 ms，即 count−1 ≥ span / (1.05×interval)，整数式 (count−1)×21×interval ≥ span×20）。任一条失败为 `RSS_COVERAGE`，并标明失败部分是 span、gap 还是 rate。host 重启的新 (pid, start_time) 按角色列出 | AC-064-02 的 150/256 MiB；覆盖数字推导自 CR-028 §5.1 测量表「活动60s、idle10s，100ms采样」（lead 裁定 2026-12-09，R-101、R-102） |
| `paste_rss(ticks, seen)` | TEST-015-03 的 release 子例。`ticks` 是 `rss_poll.py` 的原始行，`seen` 是外层终端 `m4_measure paste` 的记录。粘贴首字节到 settle 窗口结束之间 TUI VmRSS 的最大值减去 idle 窗口的最大值 ≤16 MiB（16384 KiB，精确到 1 KiB），否则 `PASTE_RSS`。idle ≥3 s、settle ≥2 s 且次序正确（`PASTE_WINDOW`）；起始标记与 64 MiB 正文写到最后一个字节（`PASTE_SHORT`）；整个采样过程每个 tick 都是同一 (pid, start_time)（`PASTE_IDENTITY`）；从 idle 窗口前一个 tick 到 settle 窗口后一个 tick，覆盖规则同 `rss_bounds`（推导：相邻间隔 ≤200 ms，平均 ≤105 ms；`RSS_COVERAGE`）；两次采样之间的峰值由内核记着（S5B-N1）：`paste.rs` 在 idle 窗口结束后、粘贴前读一次该 TUI 的 VmHWM，在 settle 窗口结束后、结束标记前再读一次（`observed.json` 的 `hwm`，各带 pid、start_time 与读取时刻，不重置计数），后一次减去 idle 窗口的 VmRSS 最大值同样 ≤16 MiB，否则 `PASTE_HWM`；两次相等则粘贴没有超过启动时的峰值，不判超限；后一次更小（`fell`）、身份不符、读取时刻不在上述位置都为 FAIL；结束标记之后显示 `UI_INPUT_TOO_LARGE` 且旧草稿不变，再按一个普通键后草稿多出该键（`PASTE_ANSWER`；终端先进先出，所以此时 64 MiB 已全部被读走）。`collect.paste_rows` 在收集与派生时都从证据文件重判，组件运行不能成为门禁行 | AC-015-03；CR-028 §4、§5.1；ADR-042 §9「粘贴 RSS 增量」 |
| `coalesce_windows(windows, facts)` | 窗口有序、不重叠；每个 ≤50 ms（`WINDOW_TIME`）且 ≤16 KiB（`WINDOW_BYTES`）；没有窗口为 `WINDOWS_MISSING`，窗口记录不合法为 `WINDOW_INVALID`。tool/decision/acceptance 各 ≥1 且窗口合计等于已提交数（`KEY_EVENT_COUNT`）；每个键恰好出现一次（`KEY_LOST`、`KEY_DUPLICATE`、`KEY_UNEXPECTED`）。`submits_sent` 为空为 `SUBMITS_MISSING`（S3 负载至少提交一次，「无重复提交」必须被观测到，不能空过）；否则每次提交恰好提交一次（`SUBMIT_LOST`、`DUPLICATE_SUBMIT`、`SUBMIT_UNEXPECTED`） | AC-015-05；CR-028 §5.1 测量表；空提交为 lead 裁定 2026-12-09（R-105） |
| `measured_row(test_id, subscenario, path, decision, files)`、`descriptors(row)` | 不是 `derive.result()`：`measured_row` 是 `collect.release_data` 的 release 行形状加 `samples`（每个原始样本文件的证据目录相对路径、sha256、行数），`descriptors` 是 m4-measurements.json 的 `samples` 项。无摘要的 PASS 为 FAIL `SAMPLE_DIGEST_MISSING`。sha256 用 `fullmatch`（64 位十六进制后再跟换行是 `SAMPLE_REF_INVALID`；`collect.NAME` 的 `$` 不在本切片，记入待办）。引用不合法时，原 FAIL 原因放在 `failed_reason`，不覆盖决策里已有的 `cause` | ADR-042 决定 5；lead 裁定 2026-12-09（R-107、R-108） |

稳态以索引完成后的 idle 窗口为准。外层计时器读取输入起点，负载进程读取事件起点。
`start_identity` 核对读数进程、boot_id 与时间命名空间，避免把 renderer 的读数当作外层时钟。

## release 规模子句（M4-T10 S1，`scale_judge.py`、`scale_probe.py`）

TEST-064-01 AC-064-01 的 release 规模子句 (1)–(5) 各有一个纯判定函数（`scripts/product/m4measure/scale_judge.py`）与它要的事实。
判定函数只收调用方从保留的原始文件与记录读出的事实，不读被判记录的 `status`，不访问文件、进程或时钟；缺失或格式不符一律 FAIL
（`OBSERVATION_INVALID` 或该子句自己的原因），不会以更少的事实 PASS。AC 的数字是模块常量，不是参数。S1 不登记义务：
阶段内的子例记录 `m4/scale/record.json` 并入 m4-measurements.json 的 `subcases.scale`。
TEST-064-01 从它取 fixture、rebuild_control、query_p95、paging 和 explain，paging 还要求 decoded。
old_binary 取自 fixture 记录。disk 取低空间判定，rotation 还要求观察到 host 的日志写入失败。
回填行只取下面的最终判定。阶段先留存记录，再以实际判定决定结果。

**回填的两个观察时点（S4-E2）。** `backfill.release_phase` 返回前，`scale_probe.finish` 调用 `release_clauses`，
从已有的阶段、fixture 与克隆记录判定子句 (1)(2)，把源文件摘要列入 `sources`。此时阶段总耗时尚未写出，
所以保留 `clauses.backfill` 当时的 `NOT_RUN / SOURCE_MISSING`，不回写这份记录。

`phases.run_phase` 与 `phases.not_executed` 统一经 `_publish_phase` 写阶段记录。每次写完 `m4/phases/backfill.json`
立即调用 `scale_probe.finish_backfill`，包括跳过、拒绝、未登记、超时、残留和未执行。子句 (2) 只有一个裁决：发布前按将写的
阶段记录判一次，落盘后按盘上的字节再判一次，取两次中较差的。裁决不是 PASS 时，先把阶段记录改写为 FAIL（`RELEASE_CLAUSE`），
再把子句单独写入 `m4/scale/backfill-clause.json`，其摘要指名改写后的阶段记录（ADR-042，2026-12-28 修订）。超时时先发布超时记录，再补入停止信息。首次发布的原始字节和判定分别保存在
`m4/scale/backfill-timeout-phase.json` 和 `m4/scale/backfill-timeout-clause.json`，后者绑定前者的摘要。
第二次判定的 `backfill-clause.json` 绑定包含停止信息的最终阶段记录，两份判定均拒绝覆盖；
只有发布期间到来的取消使阶段记录再写一次时，同一裁决改为指名新的记录。
其中 `run` 绑定本次执行，`clause` 是判定结果，`sources` 按相对路径列出所读文件的 SHA-256。
来源齐全时包含 `.m4-run.json`、阶段记录、阶段内的 scale 记录（控制 Run）、`m4/fixture.json`、其指向的
`m4/fixture/manifest.json`（readback）和两份克隆记录。判定来源缺失仍为 `NOT_RUN / SOURCE_MISSING` 并列出路径，
运行身份或已有摘要不符为 `FAIL / OBSERVATION_INVALID`。写入失败或目标已存在时报告警告并使阶段失败，
目标已存在的保留先前记录。

| 子句 | 判定函数 | 判定 | 规格来源 |
| --- | --- | --- | --- |
| (1) fixture | `fixture_clause(phase, record, facts)` | fixture_verify 耗时 ≤ min(600, 阶段上限)；manifest 的 sha256 等于 `m4_reference.fixture`（`fullmatch`）；两次列目录都没有清单外的文件（含 `-wal`/`-shm`/`-journal`）、缺项或大小不符；复制的 project/ 文件哈希等于清单；readback 除 `journal_mode_immutable` 外等于 manifest；规模只由 readback 自身计出（100 Run、每 Run 恰好第 1–10 轮已关闭、≥1,000,000 事件且 max_seq ≥1,000,000、≥10,000 个 16 KiB 已登记且被引用的对象、无缺失或不符的对象文件）；两个克隆的 integrity_check 都是 `[['ok']]`。缺记录为 `FIXTURE_MISSING`（FAIL，不是 SKIPPED） | AC-064-01 Given/Then；CR-042；ADR-042 决定 3 |
| (2) backfill | `backfill_clause(phase, clones, fixture_readback, control)` | 阶段耗时 ≤ min(600, 上限)，两个克隆的 span 与各自 integrity_s 之和不超过阶段耗时（Q12：integrity_s 计入阶段总数并逐克隆列出）；两个克隆首次 ready ≤30 s 并各自列出；kill 点 0 < indexed_through < H 且 indexed_through < target、target ≥ H（在 H 处或 0 处杀都不算）；kill→reconcile 与 kill→ready 各 ≤30 s；续建不重置（g_r = g_kill、T_r ≥ P_last、ready_r 为 false、P_seen 等于触发点），并且读到 index_ready=true 的时刻 `index_ready_mono` 等于 t0_mono + index_ready_s（容差 1e-6 s）且晚于 kill 后的 ready（否则 `BACKFILL_CLOCK_RESET`）；H 之后新增事件中控制 Run 的事件单列，其余只能是 reconcile 与 runner.diagnostic，且 diagnostic 数等于 readback 的 attempt.tracking 数（Q10，不用字面数）；控制 Run 只在 normal 克隆、且与探针记录的 id 完全相同；两个克隆在同一 H 的索引完整、摘要相等；ui_task_heads 行数等于 tasks_by_role_state 之和、两克隆 heads 摘要相等，状态直方图只列出不比较（Q10） | AC-064-01 Then；CR-028 l.317；ADR-042 §9；lead 裁定 D-R23-2、D-R23-6 |
| (3) 重建期间的控制 | `rebuild_control_clause(sequence, persisted, children)` | 以应答顺序判定（不用时钟）：任何一次应答在该部分上限之后才完成（`late`）为 `PROBE_TRUNCATED`；StartRun 之前与 CancelRun 之后各有一次 getRun 200 且 `index_status` 为 rebuilding（否则 `REBUILD_WINDOW_MISSED`，FAIL，不重试，Q14）；StartRun 恰好一次 202；StartRun、Pause、Cancel 依次发出（第一次 Pause 在 StartRun 之后，第一次 Cancel 在被接受的 Pause 之后），最后一次尝试 202，之前至多一次 409 STALE_REVISION，重试的 revision 必须是其后 getRun 读到的（G2）；Cancel 只在暂停落定之后发出：被接受的 Pause 与第一次 Cancel 之间有 getRun，最后一次读到 PAUSED 或 revision 超过第一次读，且 Cancel 的 expected_revision 等于最后一次读到的（否则 `CONTROL_CANCEL_UNSETTLED`）；窗口内三条分页路由（run timeline、project timeline、inputs）都是 503 DB_BUSY `index_rebuilding`；停机后读回控制 Run 的状态为 CANCELLED，且至少有一条 cancel 工作区记录（否则 `CONTROL_NOT_CANCELLED`，与 debug 门禁的 `cancelled` 同一要求，T10S1-R-302：REQ-043 只在 Run 的进程组仍有存活进程时保持 CANCEL_REQUESTED，而控制 Run 没有 Attempt，CANCEL_REQUESTED 说明取消没有跑到结尾；没有记录时子进程那一半无从判定），Pause 与 Cancel 的 command_id 已持久化；控制 Run 是新建的（停机后 runs 行数等于 manifest 的 Run 数加 1，fixture Run 的 id 与 manifest 的 Run 数一样多，且它的 id 不是 fixture Run 的，否则 `CONTROL_RUN_NOT_NEW`）；控制 Run 的 tasks、attempts、sessions、leases 行数都是整数 0（否则 `CONTROL_DISPATCHED`）；窗口内 host 的进程按下文「子进程（裁定 G1）」判定（`children_clause`：`OBSERVATION_INVALID` 或 `CONTROL_CHILD`），PASS 列出窗口内的 git（pid、argv、退出码）、窗口之前启动而只列不判的 git、轮询看到的进程、轮询次数与最大间隔、pid_max，以及规则 6 的限度原文 | AC-064-01 Then；CR-044 CR044-104；CR-028 l.317「控制ACK持久」；lead 裁定 Q1 A、G1、G2；DC-T10S1-CHILDREN |
| (4) 分页 | `paging_clause(chains, reference, errors, inputs, truncated, runs)` | 每条链从第一页走到 next_cursor 为 null，链内 H 不变；每页 ≤ limit 项、正文 ≤256 KiB；seq 严格递增，且整条链等于停机后 events 表在该链 H 下的权威 seq 列表（Q9）；末页重放结果相同；Run/iteration/attempt × limit 100/500 六种组合都出现；两条路由的错误码（project limit 0/501 → 400 QUERY_INVALID，run limit 0/501 → 404 BAD_REQUEST，未知 Run 的 timeline 与 inputs → 404 RUN_NOT_FOUND）；`runs`（manifest readback 的 fixture Run）中每个 Run 恰好一页 inputs，第一页为空、无 cursor、watermark 等于所请求的 H | AC-064-01 When/Then；contracts/openapi.json TimelinePage、InputStatePageRef；lead 裁定 Q4、Q5、Q6、Q9 |
| (4) EXPLAIN | `explain_clause(plans, register)` | 黄金登记文件 `timeline-register.json` 恰好登记一次 timeline 请求会执行的全部 19 条语句（`EXPLAIN_REQUIRED`：timeline.rs 的 TimelineRun、TimelineIteration、TimelineAttempt、Watermark、RunExists、ServingGeneration、IterationRun、LegacyIterationRun、AttemptRun、IterationRange，按 Attempt 过滤时另有送达文本的 DeliveredInputs、DeliveredPayload、AttemptTurn、AttemptSessionBefore、AttemptSessionAfter、AttemptSessionBound，ui.rs 的 TailKind、TailResumed、TailReconcile；黄金文件少一条即 `EXPLAIN_MISSING`）；每条的计划包含它登记的全部 SEARCH 行，登记的索引都出现在其中（`EXPLAIN_INDEX`），除整行恰为 `SCAN CONSTANT ROW` 外禁止任何以 `SCAN ` 开头的行（`EXPLAIN_SCAN`），也没有 TEMP B-TREE（`EXPLAIN_TEMP_BTREE`） | AC-064-01「EXPLAIN用指定索引，无全库加载」；lead 裁定 Q8 |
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

**上限（Q15）。** 每部分 `PROBE_S` = 30 s，且不超过阶段截止时刻减去其后还要运行的部分的预留：`KILL_CLONE_RESERVE_S` = 110 s
（第 4 轮组件测量的整个 kill 克隆，含完整性检查与读回，93.5 s，加余量），停机之前的两部分另减 `NORMAL_READBACK_RESERVE_S` = 20 s
（同一轮 normal 克隆的读回 8.2 s，加余量；其后的满盘轮次另有自己的起始条件，不计入这两项）；HTTP 交换的每一次读（连接、写出、每段正文）的超时是 `REQUEST_S` = 10 s 与该部分剩余时间中较小者，部分截止时刻一过即停止读正文；暂停落定 `SETTLE_S` = 10 s，轮询 `POLL_S` = 0.05 s，轮询器的第一次轮询至多等 `POLLER_READY_S` = 5 s，都受该部分截止时刻约束；轮询器在 SIGTERM 后至多 `POLLER_STOP_S` = 5 s 内结束，否则由克隆的 ledger 杀掉（记为观察无效）。到达上限记 `truncated`，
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

S2-A 只交付采样进程、纯判定函数与轮记录 `m4/<轮>/record.json`（S2-C 起为 `m4/tui-block/record.json`）的形状，不关闭任何 AC，integration 的五个阶段都不增加秒数（`measure`
与 `debug_integration` 各 0 s；只有 bundle 多 84 个测试，单独运行约 3 s）。release TUI 驱动（S2-B）、百万库克隆上的 `tui` 轮与 100 MiB 块（S2-C）、事件与合并
窗口（S3-A）当时都未写，下文的事实形状是它们要交来的（脱离的在 S3-A P3 改为 R4 的，见「锁忙时的脱离」）。S4 将本轮判定用于三个 TEST 的 release 行。
TEST-015-05 的 input 同时要求事件覆盖尺寸变化且关键事件齐全，TEST-064-02 的 input 还要求起点身份。
TEST-064-01 的 virtual 同时要求缓存、标记和锚点通过。脱离（detach）属于 M4-T10 的 `done_when`，影响 measure 的退出码，没有单独 TEST 行。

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
| `anchor_clause(facts)` | 事实 `{round_trips: [{view, before, after}], edits: [{before, after, events_drawn}]}`。锚点是 `{block, grapheme_offset, text, row}`：CR-028 §1 与 docs/07 §8 的滚动锚点（块 id 与块内字素偏移，`block_action.rs` 的 `Anchor`），加上该偏移处的文本；外层屏幕的行号只作诊断，从不参与比较（S2A-R-103：重排只改行号，同块里重复的文本只改偏移）：可以缺省或为 null，给出时必须是非负整数（S2A-R-303）。每次往返回到同一（块、偏移、文本），否则 `ANCHOR_LOST`；每次编辑前后锚点不变（`events_drawn = 0` 的编辑也一样），事件同时提交时也一样，否则 `ANCHOR_MOVED`。块 id 为 null 或空、偏移缺失或为负、行号给出却不是非负整数的锚点为 `OBSERVATION_INVALID`。必须被观测到：两个视图各至少一次往返，至少一次编辑的前后两帧之间屏幕上画出了新事件（`events_drawn ≥ 1`；只转发而未画出的不算，S2C1-R-103），否则 `ANCHOR_UNOBSERVED`。不判：块 id 与偏移是否为产品内部的真值（由驱动从屏幕与块文本恢复） | AC-064-02 Then「锚点稳定」；AC-015-05 When「并发提交事件并编辑/滚动/resize」；CR-028 l.94「滚动锚点是 `(block_id, grapheme_offset)`，不使用会随流式追加改变的绝对屏幕行号」；计划 P5；lead 裁定 S2A-R-103（严格读法 2 不成立） |
| `pace_clause(facts)` | `tui_path.pace_facts` 的事实 `{sizes: [{size, before_mono_ns, after_mono_ns, max_gap_ns, …}], invalid}`。负载是否盖住定时输入，只由代理自己的行证明，驱动与编排者的信号不作证（S2C1-R-100、R-101）。代理先写出、后记行，所以一次转发只知道落在 (`since`, `by`]：`by` 是它所在的 `body` 行，`since` 是同一响应的前一条 `body` 行（第一条则是请求行）；两端与间隔都按不利的一端算，间隔是上界，约多一个周期，不会偏小；所以空闲之后一次写完的事件，下界是空闲之前的那一行，由它算起的间隔超过 250 ms 就是 `LOAD_GAP`；事件分几次写出时，下界是它自己前一部分的行，同样成立。判的是两次完整转发最多相隔多久，不是输入之前有几次（E7，S2C1-R-200、R-201、R-300）。两个终端尺寸（80x24、180x40）都判，一个也不略过：某个尺寸没有定时输入，或不能证明在它第一个定时输入的开始之时或之前、最后一个的答复之时或之后转发过事件，为 `LOAD_NOT_COVERING`；这两个事件之间，相邻两次转发相隔的上界超过 250 ms（恰好 250 ms 通过；`MAX_LOAD_GAP_NS`，固定，不调高）为 `LOAD_GAP`，停顿之后补上多少事件都一样。运行无效、未知或重复的尺寸、不合格的字段（时刻不在 0 到 2^63 − 1 之间、有两端却没有输入、输入的跨度比两端之间还长）为 `OBSERVATION_INVALID`。PASS 带每个尺寸的最长间隔的上界。不判：每秒事件数是否为 40，输入是否按时刻表发出（`late_ns` 只报告） | AC-015-05 When「并发提交事件并编辑/滚动/resize」；计划 3.4；lead 裁定 E1 |
| `cache_clause(facts)` | 计数代理的事实：`requests`（`kind` 为 descriptors、body、run、events、command 或 other，`start_mono_ns`、`headers_mono_ns`、`end_mono_ns`（正文读完；null 为一直没结束）、`bytes`，descriptors 另有 `limit`、`items`，body 另有 `range: [first, last]`）、`attach {start_mono_ns, stable_mono_ns, head_seq}`、`sse_frames [{seq, body_bytes}]`。翻页与搜索请求（descriptors、body 和路径以 /search 结尾的 other）从请求开始到正文读完都在途，任何时刻至多 2 个（同一时刻一个开始、一个结束算重叠，没结束的一直在途），否则 `CACHE_IN_FLIGHT`；body 页的范围必须有界且 ≤256 KiB、字节数 ≤256 KiB，否则 `CACHE_PAGE_BYTES`；descriptors 页 limit 在 1–500、items ≤ limit，否则 `CACHE_PAGE_LIMIT`；没有任何 body 页为 `CACHE_UNOBSERVED`。`head_seq` 是附着时 getRun 的水位，必须是 ≥0 的整数，每帧 `seq` 必须是 ≥1 的整数（events 的 AUTOINCREMENT），否则 `OBSERVATION_INVALID`（S2A-R-105）；缺 `sse_frames` 也是 `OBSERVATION_INVALID`。附着规则（Q6）见下。不判：`other` 类请求的字节数、`headers_mono_ns`、水位 H 之后的重连补发（事实里只有 seq 与 body_bytes，没有帧时刻或订阅区间），以及 `head_seq` 是否等于 getRun 原始响应的水位（由代理从原始响应取） | AC-064-02 Then「在途页≤2，初始不回放百万正文」；CR-028 l.96「新客户端最多缓存 1000 个块描述、4 MiB 正文、2 个在途页面请求；每页正文最多 256 KiB」「分页 limit 沿用缺省 100、合法 1–500」；lead 裁定 Q5 (i)、Q6、S2A-R-104、R-105；计划 P3 |
| `detach_clause(samples, locks, parts, clocks, readers)` | S3-A R4。`samples` 每个 `{id, tui {pid, start_time}（这次样本新启动的 TUI）, choice（Enter 所在的菜单项）, poll（锁轮询发话的那一次）, enter_mono_ns、entered_mono_ns（Enter 写出之前、之后）, exit_mono_ns（TUI 自己的结束被看到）, restore_mono_ns（ESC[?1049l 与其后最后一个字节）, exit, signal, commands [{name, command_id}], before、after {start_mono_ns, end_mono_ns, watermark}（轮到它之前、它结束之后各读一次 Run 的水位）}`；`locks` 是锁轮询的原始日志 `{host, file, rows}`，`parts` 是块各部分的 seq。`clocks` 与 `readers` 先经 `clock_check`，它的 FAIL 原样返回。形状不符或水位倒退为 `SAMPLE_INVALID`；id 或 TUI 与前面某个样本相同为 `DETACH_SAMPLE_DUPLICATE`；退出与恢复各自都须晚于 Enter，每次读水位的结束不早于开始，否则 `CLOCK_ORDER`；锁轮询须在 Enter 之前为这个 TUI 开始发话，且那一次轮询之前锁已在同一段连续的正轮询（下面 (a) 的口径）里被看到至少 3 ms，否则 `OBSERVATION_INVALID`。菜单项须是「脱离」（`DETACH_CHOICE`），以 0 自行退出、没有信号（`DETACH_EXIT`），没有任何命令（`DETACH_COMMAND`），结束（退出与恢复中较晚者）− Enter ≤1 s，含 1 s（`DETACH_LATENCY`）：这四条对每一个样本都判，忙不忙都一样。样本数恰好 8（`DETACH_SAMPLE_COUNT`）。至少 5 个有忙证明，否则 `OBSERVATION_INVALID`。忙证明是两条：(a) 一段连续的正轮询，相邻两次从前一次开始到后一次结束不超过 1 ms，既有一次在 Enter 写出之前结束，又有一次在写出之后开始；(b) Enter 之前与结束之后都有块的部分提交。锁行只认 host 自己的、已授予的、POSIX 排他锁，在 `state.db-shm` 上且盖住第 120 字节。`observed` 给出每个样本的时长、退出、恢复、从 Enter 到结束的所有持有段与超过 1 ms 的轮询间隔、部分数。只判 release 参考样本：普通 debug 不按 1 s 判 | M4-T10 `done_when`「参考测量含writer忙时脱离≤1s，普通debug不以1s抖动判失败」；CR-028 §5.1 测量表「writer busy期间脱离」；DC-S3A R4（代替 lead 裁定 Q11 的五个样本、锁持有到结束与未答的 SendInput，理由见 ADR-042）；S2A-R-106、R-107；DC-T10S2A-CLOCKS |
| `start_identity(kind, samples, readers, clocks)` | 每个样本的 `start_reader {pid, start_time}` 是读 `start_mono_ns` 的进程。input：就是外层计时器本身（`readers['timer']`，两端在同一时钟上），否则 `START_READER`。event：负载 agent（`readers['agent']`），否则 `START_READER`。renderer（`readers['renderer']`）永远不是起点读者（`RENDERER_CLOCK`）。计时器（驱动）、renderer 与 agent（给出时；event 必须给出）是三个进程，任两个 `(pid, start_time)` 相同即 `ROLE_IDENTITY`（S2A-R-101）。这些角色检查之后，两种 kind 都经 `clock_check(clocks, readers)`，它的 FAIL 原样返回（DC-T10S2A-CLOCKS D3：声明了 agent 就要求 `agent` 的时钟，event 总是声明了 agent；agent 的时钟等于驱动的，同 `derive.evaluate` 的 `CLOCK_IDENTITY`；input 也要有驱动、代理与锁轮询的时钟）。没有样本为 `OBSERVATION_INVALID`。不判：各角色的身份是否就是驱动记录里那几个进程（由调用方从各自的进程记录取来），`start_time` 必须是整数（现有 Rust `identity()` 给出的是文本，S2-B/C 按 `scale_probe.py` 的做法换成整数） | lead 裁定 R-106 的起点读者转交、S2A-R-101；DC-T10S2A-CLOCKS；AC-015-05「非renderer独立计时」；ADR-042 决定 2；计划 P8 |
| `clock_check(clocks, readers)`、`required_clock_sources(readers)` | 见上文「本轮的时钟来源」。`readers` 声明的角色决定必需来源。每个必需来源都要带与驱动相同的时钟。非必需来源可以带与驱动相同的时钟，也可以缺省或为 null。PASS 的 `sources` 按名称排序，列出所有带时钟的来源。错误名单 `absent`、`null`、`invalid`、`differs` 任一非空即 `CLOCK_IDENTITY`。`readers` 不合格为 `OBSERVATION_INVALID`。不判：各来源的时钟身份是否就是对应进程实际读到的（由调用方从各自的事实文件取来） | lead 裁定 R-106 的来源清单；DC-T10S2A-CLOCKS D1、D2；S2A-R-300 |
| `record_problems(record)` | `m4/tui-block/record.json` 中 `record` 的形状，见下；记录中任何位置的 NaN 或无穷都是问题（S2A-R-109）。子句由轮次判定一次，合并时另核对 `derive.bound_replay` 的绑定 | 计划 §8；与 S1 的 `m4/scale/record.json` 同一做法（S1 裁定 Q7） |

**Q5：release 与 debug 的分工。** AC-064-02 的「描述≤1000/正文≤4MiB/在途页≤2」在 release 里只有在途页、每页大小与 limit
能从 TUI 外面观察到：由 TUI 与 host 之间的字节透明计数代理记录（Q5 (i)，`cache_clause`；代理只会让事件延迟偏大，PASS 仍可靠）。
TUI 内部保留的描述数（≤1000）与正文字节（≤4 MiB）从外面看不到，由同一检查的 debug PTY 测试在实际翻页时读取两种存储的峰值并
判定（Q5 (ii)，CR-028 l.329「功能/故障子例按该节在同一检查的 debug libtest 执行」）；release 的 RSS（idle 合计 ≤150 MiB、活动各 ≤256 MiB）只作
佐证（Q5 (iii)），不替代这两个数。两个半边缺一不通过；审查者可以质疑这一分工。

**Q6：「初始不回放百万正文」（lead 裁定 S2A-R-104 的说法）。** 附着预算是从附着到第一次稳定屏幕这段时间
（`attach.start_mono_ns` 到 `attach.stable_mono_ns`，两端都含，按请求开始时刻归入）内的**累计读取**：至多一次 getRun；
descriptors 页每页 ≤500 项，合计读取 ≤1000 个描述；body 页每页 ≤256 KiB，合计读取 ≤4 MiB 正文字节；任何时刻翻页、搜索与读取 Run 输入页（`/inputs`）合计至多 2 个请求在途。
这段时间里逐出之后再读的页同样计入（第一屏不需要逐出）。超出为 `ATTACH_READS`（写明 run、descriptors 或 body_bytes）。TUI
实际**保留**的描述数与正文字节（逐出后的峰值）不是这条规则，而是 debug 半边（Q5 (ii)）。事件流上 seq ≤ 附着时 getRun 的水位
`head_seq` 且带正文（`body_bytes > 0`）的帧是在回放旧正文，一帧即 `INITIAL_REPLAY`；水位之后的实时事件可以带正文，水位之前
不带正文的帧不算正文回放。本条只判初始附着：水位之后的重连补发（例如 101、102、101）不在这些事实里。附着究竟显示什么（getRun H、有界的描述页与按需正文）由 DC-T10-TRANSCRIPT 决定；今天 main 上的附着从 seq 0 回放，
在百万库上会被本规则判 FAIL（S2 计划 §5，T10S2-A-01）。

**`m4/tui-block/record.json`。** 由 `collect.subrecord(evidence, 'tui-block', record, raw)` 写出（外层是 `{subcase: 'tui-block', at, run,
record, files}`，`files` 为原始样本文件的证据目录相对路径与 sha256），`collect.read_subcases` 读回时逐个核对。`record` 恰好有
这些键（`record_problems` 为空列表即符合）：

| 键 | 内容 |
| --- | --- |
| `gate`、`mode` | 布尔与匹配的 `gate`/`component`（`collect.check_mode`） |
| `clauses` | 恰好 `input`、`event`、`keys`、`windows`、`start_identity`、`rss`、`markers`、`anchors`、`cache`、`slow`，各为一个决定：`PASS` 不带 reason，`FAIL` 或 `NOT_RUN` 带非空 reason；没有观察到的子句为 `NOT_RUN` |
| `detach` | 一个决定（`done_when`，不成为 TEST 行）：八次脱离的判定（S3-A R4，见「锁忙时的脱离」） |
| `identities` | 恰好 `timer`、`renderer`、`host`、`agent`，各为 `{pid, start_time}` 或 null（会话没走到那一步时；`agent` 为 null 表示没有指名单独一个负载 agent：或者没有，或者像 `tui-block` 那样有两个进程，它们各自的身份与时钟在 `session.json` 的 `load_runs` 里）：记录也声明本轮的角色（DC-T10S2A-CLOCKS D3） |
| `clocks` | 名称到 `{boot_id, time_ns}` 或 null，必须有 `driver`；对记录的 identities 求 `required_clock_sources`（计时器即驱动，`identities.agent` 决定是否要 `agent`），每个必需来源都要有键：缺键是形状问题（`clocks: missing key <名称>`），显式 null 在形状上允许（由判定函数判 FAIL） |
| `seconds` | 步骤名到非负秒数：浮点数须有限；任意大小的整数都是有限的，只查非负（S2A-R-302：`10**309` 给出问题列表或空列表，从不抛异常） |
| `failures` | 字符串列表（本轮自己的失败）。非空时本轮所有 release 行失败，保留原始子句供诊断 |

**采样限度。** 采样进程每 100 ms 只读一次，两次之间的 RSS 峰值看不到（judge 的 gap 规则把缺口限在两个间隔内，峰值观测
仍以 100 ms 为粒度，CR-028 的采样率本身如此）。`rss_phase_ticks` 不判「后台索引完成后的稳态」：S2-C 的 idle 窗口须在克隆的
索引已完成之后开始，由该轮的记录给出。`/proc/locks` 能
看到 SQLite 的写锁，已由 S3-A P3 证实（见「锁忙时的脱离」）。

## release TUI 驱动与计数代理（M4-T10 S2-B，`m4_measure tui`、`m4_measure proxy`、`tui_path.py`）

S2-B 的驱动和代理由 S2-C 轮次调用。S4 从绑定的轮次记录读取各子句的判定。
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

**两份观察日志（DC-T10S2B-OBS r4 P1）。** 代理与驱动各有一份 JSONL 日志（`D/proxy.jsonl`、`D/driver.jsonl`；r6 起都在各自退出
前才写出，判定读的是重放写的同一份，见下文 r6 两节），每行一个原始观察：`seq` 从 0 连续，`mono_ns` 为 CLOCK_MONOTONIC 且不减（代理在同一把锁里取时并写行，驱动单线程写），`kind` 与该
种类自己的字段，属于更早一行时有 `of`（那一行的 seq）。字节进度是累计偏移；任何行都不存时长、结束时刻、总数、计数或摘要；
第一行是 `begin`（身份与时钟），最后一行是 `exit`（只有退出状态）。种类与字段在 `tui_path.GRAMMAR` 中声明（类型、范围或语法、
可否为 null、`of` 可指的种类），以下即其全部：

| 生产者 | 种类（字段） |
| --- | --- |
| 代理（24 种，51 个字段，含 r6 阶段 A 的 B4 字段，见下） | `begin`（pid、start_time、boot_id、time_ns、capture_cap、cap_option、capture：`on` 或 `off`，B7，见 r6 阶段 C）；`accept`（peer：连接另一端的 pid，SO_PEERCRED，读不出则 null）；`connect`、`connect_failed`（why）；`client_read`（offset：已从客户端接受的字节）、`host_write`（offset：其中已写给 host 的字节）；`request`（method、path、query：解码后每键一值、query_repeated：解码后重复的键）、`request_head`（length：头部与声明正文的字节、range：`bytes=a-b` 为 `[a, b]` 或 null）、`command`（name、command_id，`POST /v1/commands` 的正文读完时）；`response`（status、media：json/sse/other，响应头完整转发时）、`body`（offset：已写给客户端的正文字节，去分块，trailer 不算）、`event`（id、data_bytes、data_sha256、json、text_bytes，以及数据自己说的 event_seq、run、attempt、event、native、marker：公开文字开头的负载标记 `[k, emit]`，没有则 null，boundary（R5 关键字段的摘要，其他事件为 null）；完成它的字节转发时）、`body_end`（items：JSON 页的 `items` 数、watermark：getRun 的水位，正文最后一个字节及 trailer 转发时）；`invalid`（why，连接、请求或响应的事实不可读）；`stray`（side、bytes）；`client_eof`、`client_close`（客户端完全关闭，代理看到挂断时）、`host_shut`（客户端的 EOF 传给 host）、`host_eof`、`client_shut`（host 的 EOF 传给客户端）、`relay_end`；`stop`；`swap_back`（restored）；`exit`（status） |
| 驱动（26 种，56 个字段） | `begin`（pid、start_time、boot_id、time_ns、capture_cap、cap_option、capture）；`plan`（bound_ns、settle_ns）；`proxy`（pid、start_time）；`release`；`phase`（size）；`attach`；`child`（pid）；`tui`（unit、pid、start_time）；`registered`（unit、pid、start_time）；`input`（key、expected、single_line，写入之前）；`out`（read_ns：读时刻、offset：已解析的输出字节，解析之后）；`frame`（end：show_cup/hide、size、cursor、editor、event_seq：状态栏字段 `事件 N · #S` 的 S，字段不完整则 null，该块输出里的每个帧结束）；`outcome`（status：seen/late/premature）；`timeout`；`settle`（outcome：quiet/cap/eof；stable_mono_ns：quiet 的稳定时刻，否则 null）；`check`（ok）；`sight`（what：marker/anchor、view：workspace/focus、via：search/page/round_trip/edit、name：first/middle/last 或 null、row、text、block、grapheme_offset、event_seq：该帧状态行 `事件 N · #seq` 中的 seq，场景 `t10-block` 在 `of` 指的帧上看到的大块位置，见 S2-C C1）；`enter`（choice：光标所在的菜单项，poll：锁轮询发话的那一次；写入之前）、`entered`（写入之后）、`restore`（子进程写出 ESC[?1049l 的那块解析之后）、`left`（exit、signal、start_time：子进程自己的结束，早于挂断），只有场景 `t10-detach` 写（S3-A R4）；`hangup`（master_closed）；`tui_exit`、`proxy_exit`（exit、signal、killed）；`stop`（why：signal、`predicate: …`、`observation_invalid: …`、`error: …`）；`exit`（status） |

运行身份、登记的 TUI 与 Enter/退出/恢复时刻都是驱动日志的行（锁的轮询是另一个进程自己的日志）；`D/ready.json`、`D/tui.json` 只供编排的读回，判定不读。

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
Backspace 之后的核对中被发现。安静（settle，O4）的结果是 `settle` 行（quiet、cap、eof，R-311）；稳定时刻（B1、修订 5 C7.3，
R-1500）是 quiet 的 `settle` 行自己的 `stable_mono_ns`：安静窗口之前最后一个 `out` 行的戳（最后一块解析完的时刻），由驱动写下、
由重放算出同一个值，推导只从这个字段取附着的稳定时刻。第一屏所在块的 `frame` 行在同一块的 `out` 行之后取戳，所以稳定时刻可以
比第一屏的可见时刻早几十微秒；两次取戳之间开始的请求不在附着窗口内。第一帧之后、输入之后或尺寸末尾的 cap 与 eof 都使驱动以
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

**推导（P2）与模型（P3）。** `tui_path.derive(proxy_raw, driver_raw)` 给出模型的各个字段，自己不封存任何东西（r6 阶段 C 起两份重放日志只取自绑定的
`replay.json`，封存的模型只由 `read_run` 建，见下）。它先由
`load` 只核对通用不变量：日志是非空列表，每行是对象，`kind` 已声明，键恰是 `seq`、`mono_ns`、`kind`、可有的 `of` 与该种类的
字段，`seq` 等于行号，`mono_ns` 不减，`of` 指更早的、声明允许的种类的行，每个字段合其声明，`begin` 恰在第一行、`exit` 恰在
最后一行。然后由 R4 的表（`tui_rules.R4`，见 r6 阶段 C）核对两份日志的生命期行，每份日志再按整轮的日志顺序只走一遍（`_Proxy`、
`_Driver`），把重放段的每行放进模型：

- 代理：连接（`accept` 之后的 `connect`，读写偏移递增且写不超过读，`client_eof` 之后不再读，关闭的连接上没有请求）；请求
  （开始为其 `request` 行；头部、命令；`limit`、`after` 按 host 的语法与路由范围，重复的键为无效，Q5、R-308）；响应（头、
  `media`、正文偏移递增，`body_end`）；SSE 事件在其响应的正文字节之内（事件流、非 204、`id` 是高于流的 `after` 的序号、data
  不超过正文字节）；P4 的结束（下）；上传完成为第一个不小于该请求末字节偏移的 `host_write`；
- 驱动：运行绑定（`begin`、`proxy`、`child`、`tui`、`registered`：R4 的 `driver.registered` 要求发布的 TUI 是生成的子进程（R-503），
  登记的是发布的（R-509））；阶段、输入（属于当前阶段，一次只等一个）、帧（属于在等的输入或阶段，跟在其输出块之后，`frame_index` 在整轮上
  计数，R-504）、结果与安静、核对与确认；收尾（`hangup`、`tui_exit`、`proxy_exit` 0、`exit` 0 紧跟代理的退出）属 R4。

放不下的行（顺序、归属、重复、矛盾、`stop`）即 `OBSERVATION_INVALID`，原因指出该行的 seq（`proxy line N (kind): …`、
`driver line N (kind): …`，R-500 至 R-502、R-504、R-505）；推导从不抛异常。跨日志的比较只在共享的 CLOCK_MONOTONIC 与 boot 上做，
每项注明使用它的判定：

| 比较 | 内容 | 使用它的判定 |
| --- | --- | --- |
| `run.boot` | 两份日志的 `begin` 同一 boot_id 与时间命名空间 | 全部（否则模型无效） |
| `run.proxy` | 驱动 `proxy` 行的身份是写代理日志的进程（代理的 `begin`） | 全部 |
| `run.window` | 代理日志在驱动的 `begin` 与 `proxy_exit` 之间，第一个连接不早于 `attach`（八个 TUI 共用一个代理的脱离运行里，别的 TUI 的连接可以更早） | 全部 |
| `run.identity` | 驱动、TUI、代理是三个进程 | 全部；`detach_verdict` 另要求八次运行的 TUI 两两不同，而驱动与代理是同一个（S3-A R4） |
| `attach.head_seq` | 附着窗口 [attach, 稳定时刻] 内开始的第一个 200 的 getRun 请求的 `body_end.watermark` | `cache_verdict`（INITIAL_REPLAY） |
| 命令与 Enter | 驱动日志的 Enter、退出与恢复；命令是代理日志里由这个 TUI 的连接（`accept.peer`）发出的每一条 | `detach_sample`、`detach_verdict` |

模型（`tui_path.Model`）是不可变的（frozen dataclass，元组），r6 阶段 C 起还是封存的（见下）：`driver`、`tui`（登记的 TUI）、`proxy`、`boot` 即运行绑定，是
样本值的一部分；`source`（绑定的报告、可执行文件与每个封存文件的 sha256）；`attach`（开始、第一帧及其读时刻、稳定时刻、child_pid、head_seq）、`requests`（`Request`：连接、seq、种类、
方法、路径、开始、响应头、状态、结束与 `ended_by`、正文字节、limit、items、watermark、range、命令、上传完成）、`events`、`sent`、
`samples`（`Sample`：尺寸、ID、开始、可见、读时刻、frame_index、键、期望）、`detach`；无效时只有 `invalid`。转换函数只接受模型
（`attach_window`、`cache_facts`、`cache_verdict`、`command_facts`、`detach_sample`、`detach_verdict(runs, block)`、`input_samples`、
`input_verdict`，R-507；bundle 钉住它们的签名），无效时每个都给 `OBSERVATION_INVALID`。`detach_verdict` 只接受各次运行的模型的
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
行或 绑定后的模型与转换函数的输出（VIEW、PVIEW、SYNTH 三段内嵌 python；VIEW 走测量自己的路径：`tui_bind.bind_run` 再 `tui_path.read_run`），
从不读存储的摘要；有效的真实日志还要通过
P5 的性质：语法生成的每个损坏都推导为 `OBSERVATION_INVALID`。r6 阶段 B 起，每次运行先重放两半的捕获，两份日志都取自
`replay.json`；`assert_driver_teardown` 断言每次写出了证据的驱动运行重放有效、重放日志等于 `driver.jsonl`。设
`HOH_M4T10_RECORD`（目录）时，每次驱动运行的两份日志与视图复制到其下。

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
| `t10s2b_driver_sigkill_leaves_the_host_socket_restored_and_no_process` | 向驱动发 SIGKILL：驱动没有写出任何证据（日志、调用记录、捕获都不存在），重放的驱动一半无效，代理日志以 `exit` 0 结束、名字换回，模型无效，之后全部结束（R-202） |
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
| `t10s3a_a_command_is_the_tuis_whose_connection_sent_it` | 真实代理的 `accept.peer`（S3-A R4）：同一份日志，对发出 SendInput 的进程，`detach_sample` 的命令就是它；对另一个 TUI 则没有 |
| `t10s2b_fix4_p4_a_command_nobody_can_await_ends_at_the_hosts_fin` | P4（R-500，第四轮 fin.py）：host 的 FIN 已传给客户端、客户端完全关闭、然后排空：请求结束于 `host_close`、早于排空，上传完成晚于它 |
| `t10s2b_fix4_cache_baselines_pass_and_an_sse_drop_replays` | 真实基线：getRun（水位 5）、正文页、只有水位之后的事件：`cache_verdict` PASS；SSE 断开后从 0 重连、再收到带文字的事件 1-3：`INITIAL_REPLAY` |

命令与缓存的真实基线用真实的代理日志（脚本化的 host 与真实的 `m4_measure proxy`），驱动日志由 SYNTH 按语法围绕它生成。真实的脱离见
「锁忙时的脱离」。

**bundle（`tests/bundle/test_m4measure_tui.py`）。** `T10S2BFix4Logs` 钉住两个生产者的种类、字段与 `of`（存储的摘要即多出的字段
或种类）、R-509 的单一投影与 `load` 的通用不变量；`T10S2BFix4Generator`（P5）：`tui_path.corruptions(raw, producer)` 只读
`BASE` 与 `GRAMMAR`，对日志的每一行生成删除、重复、与下一行互换、`mono_ns` 越过下一行、`of` 指向不允许的种类与之后的行、每个
声明字段的错误类型与每个越界值；完备性测试要求每个声明的种类与字段都有其损坏，并以改过的声明证明生成器只读声明；性质测试要求
有效日志的每个损坏都推导为 `OBSERVATION_INVALID`。`T10S2BFix4Derivation`：有效日志推导出的模型、模型不可变且绑定其运行、登记的
TUI 即生成的子进程（R-503）、P4 的三种关闭次序（R-500）、放不下的行指出 seq（第四轮 own.py 中仍可表达的情形，R-501、R-502）、
帧与输入在整轮上的顺序（p95.py，R-504）、计数到声明上限仍可推导（R-505）、跨日志比较。`T10S2BFix4Converters`：每个转换函数
只接受模型（签名钉住，R-507）、在有效模型上的精确输出、每尺寸 1000 个输入为 PASS 而丢一个为 `SAMPLE_LOST`、八次脱离的
`detach_verdict`、无效模型上都为 `OBSERVATION_INVALID`。修复 1 至 3 的摘要模式测试（`T10S2BTuiPathFacts`、`T10S2BFix1Facts`、
`T10S2BFix2Boundary`、`T10S2BFix3Schema`、`T10S2BFix3Converters`）随其记录一起消失；仍适用的性质在上面的类中重写，修复 1 的性质在 `T10S2BFix4Fix1Properties` 中按日志重写：放弃的页在途直到 P4 的结束（客户端完全关闭）、页从请求行起在途而不是从响应头起（Y8）、推导出的每个值决定缓存判定（Y1 回放、Y2 范围、Y5 条数、Y6 字节）、没有 `limit` 的描述页读路由默认值 100 而 host 拒绝的 limit 无效（R-112、R-308）、丢了请求行或连接失败的证据无效（R-104）、命令尝试按 id 归组且同一 id 名字须一致（R-304）、被切断的尝试没有响应时刻（Y4）。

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

**限度与未做。** 默认计划不含翻页（顶行的期望由 S2-C 的负载给出）；锁轮询、Enter 与恢复时刻属 S3-A
（见「锁忙时的脱离」）；按尺寸 ≥1000 个输入、百万库克隆与 100 MiB 块属 S2-C。请求正文只认
`Content-Length`。计划只用可打印 ASCII（R-113：宽字形与组合序列的判定不在本驱动的可靠范围内，不改 vt100）；编辑行只显示光标所在行，
所以多行草稿的输入只在回到单行时确认（Ctrl+J 必须紧跟 Backspace）。

**r6 阶段 A：代理在调用边界上的记录与重放（DC-T10S2B-OBS r6，修订 1 A1.1–A1.10、修订 2 B1–B9，lead 决定 S2B-FINAL-A；修订 3
C1–C3 为阶段 A 第 1 轮评审后的根因修正，取代 B3 的写出规则与 A1.1/B9 的日志比较；修订 4 C5 为第 2 轮评审（R-1300）后的根因修正：
每条发布的行逐字节等于生产者封存的来源）。**
r6 不再为代理建模：代理的每个数字都由代理自己的代码在记录下来的输入与时钟值上重新算出。本节只讲代理一半，驱动一半见下一节
（阶段 B），绑定、模型、转换函数、精简的 R4 与 B7 的扰动对照见 r6 阶段 C。r5 的状态机表
（`tui_machines.py`）及其编码器、原子组、新字段已全部删去（R6：重放即生产者控制流本身）。

- 边界（A1.1、B9）：`Relay::run` 从连接到 `relay_end`（`relay`、`forwarded`、`Requests`、`Response`、`Dechunk`、JSON 页计数、
  `parts::SseParser`）对一个 `Env` trait 泛型，trait 与它的三个实现在自己的模块文件 `proxy_env.rs`。`Live` 做每个调用并记录，
  `Replay` 按种类与参数核对记录后返回记录的结果，`Facts` 只收日志行（蜕变检查用）。调用种类：`line`（一行日志：全局锁下的同一个
  戳 (seq, mono_ns)）、`stop`（读停止标志，之前与之后各读一次时钟，B5 b）、`socket`、`connect`（及重试的 `sleep`）、
  `set_nonblocking`（失败即不进 relay，结果已记录）、`poll`（请求的事件，revents 或 errno）、`read`（侧、请求长度、结果
  n/eof/again/intr/err；n 字节追加到该连接该方向的捕获流，记录其流偏移）、`write`（侧、所给范围在流中的偏移与长度、结果：接受的
  n、would-block 或 errno；B2：不比内容摘要）、`shutdown`（侧、结果）；主线程的停止 store 带前时刻。每条调用记录是
  `{"g","c","ns","k",…}`：`g` 是全局锁下连续的全局序号，`ns` 是同一锁下读的 CLOCK_MONOTONIC，`c` 是连接（其 `accept` 行的 seq）。
- 捕获（A1.4、B2）：调用记录与两条读流（客户端到 host、host 到客户端）只追加在内存里，硬上限 1 GiB；到上限记
  `capture_overflow`（INVALID），转发照常；计时路径上不写任何文件。只有测试可用 `--capture-cap` 降低上限（高于 1 GiB 是启动时
  的用法错误，不写就绪文件；修订 3 C3，R-1206）；`begin` 行的 `capture_cap` 与 `cap_option`（选项是否用过，解析选项时记下的
  事实，不由数值推断）和 end 记录的 `cap`、`cap_option` 两处都记，重放要求两处相等（修订 6 C9.2 D 类，R-1600）；
  `tui_path.read_proxy` 以 `begin` 行的为准：上限须是生产值，`cap_option` 须为 false（为真即拒绝，等于 1 GiB 也拒绝），end 记录
  须与之相同。
- 停止顺序（B8，修订 3 C1，修订 4 C5.2）：停止、等 relay（STOP_BOUND）、换回套接字名（`swap_back`）、在内存中证明（拼接、遮蔽、
  干重放与扫描，连同两种状态的 `exit` 行及封存它的 end 记录）后写出、退出状态只算一次、calls 最后写且其 end 记录封存该状态的
  `exit` 行的确切字节、再把同一行追加到日志（只在 calls 写出时）、以同一状态退出；写出中被杀，套接字名已换回，盘上只有已遮蔽的
  字节。
  驱动等代理退出的上限改为 60 s，并把 `--capture D`、
  `--token-file <project>/.hoh/host.json` 交给代理（tui.rs 只改这两处）。
- 令牌（B3 的拒绝不变；写出规则由修订 3 C1 取代：证明确切的输出，否则不写内容）：代理在测量开始前从 `HostInfo.token` 的同一
  来源（`<project>/.hoh/host.json` 的 `token`，crates/hoh-client/src/client.rs）把被测 host 的令牌读进内存，只拿文件路径；不足
  16 字节或含非可打印 ASCII 即 `token_invalid`，不测量。RLIMIT_CORE 为 0；panic hook 只打印位置。
  - 已知集 K（C1.1）：host 的令牌，加上 relay 转发已解析的请求头（请求行到 CRLFCRLF）时收集的每个不同的非空 `X-HoH-Token`
    值（任意长度与字节，proxy.rs:745 经 `Env::head` 交给 `Store::head`），所以 K 与捕获上限（R-1203）和值是否可用
    （R-1252）无关；连接结束时被截断的头只收已结束的行（`Requests::cut`，proxy.rs:845）。正文里形如头的行不是头值，其中的
    令牌是别处命中（R-1204）。上限 64 个值、每个至多 8 KiB，超出即 `token_set_overflow`。
  - 遮蔽（C1.2）：各连接的流先按输出布局拼成最终缓冲区（R-1202），然后在每个最终缓冲区（两个捕获文件、日志、调用记录）里把
    K 中所有值的所有出现范围（含重叠）的并集换成同长度的 `*`（与值的顺序无关，等价于最长者优先，R-1251）；B3 的头行遮蔽
    （以 `x-hoh-token:` 开头的行，不分大小写，从冒号后到 CR/LF 或末尾）只在请求头之内。落在请求头内这些头值之中的出现是允许的，
    其余每次出现都是 `token_elsewhere` 命中。
  - 干重放（C1.3）：写第一个字节之前，代理在内存中以 `m4_measure replay` 自己的代码（`proxy_replay::dry`）重放遮蔽后的缓冲区，
    `Scan` 把 K 的每个值当作子串在生产者解码器产出的每个值里找（下表是闭合列表，代码里每处调用以 `C1.3 decoder` 注释标出）；
    再在它将发布的日志与 `replay.json` 的字节里找（`residual`）。

    | 解码器（`Decoder`） | 产出的值 | 调用处 |
    | --- | --- | --- |
    | `Query` | 百分号解码后的整个请求目标，及每个解码后的查询键与值 | proxy.rs:712（`Requests::feed`；`decode` proxy.rs:572、`target` proxy.rs:648） |
    | `Json` | 解析器读的 JSON 字符串（键与值）：命令正文、SSE 事件的 data、JSON 页 | proxy.rs:816（`Requests::command`）、proxy.rs:1027（`Response::body`）、proxy.rs:1063（`Response::end`）；`json_strings` proxy.rs:626 |
    | `Body` | 响应解码后（去分块）的正文，每个响应一条流（片间带最长值长度减一的尾巴，跨片的出现计一次） | proxy.rs:1007（`Response::body`；`Dechunk::feed` proxy.rs:477） |
    | `Sse` | SSE 事件的 `id` 与 `data` 字段值 | proxy.rs:1027（`Response::body`；`SseParser::feed` parts.rs:222） |
    | `Header` | 请求头值、响应头值 | proxy.rs:757（`Requests::feed`）、proxy.rs:902（`Response::feed`） |

  - 判定（C1.4）：下列任一非零或为真即 INVALID：头值之外的出现（原样 `token_elsewhere`，含 `residual`；解码后
    `token_decoded`）、额外头值不可用（`token_invalid`：短于 16 字节或非可打印 ASCII）、`token_set_overflow`、
    `capture_overflow`（干重放覆盖不了未捕获的字节）、含头名的不可解析头（`token_in_unparsed_head`）。此时只写
    `token-verdict.json`，不写捕获、调用记录、日志或 `replay.json`，也没有 `exit` 行，退出 1；B3 的“遮蔽后的文件照写以便诊断”
    撤回。干净时写遮蔽后的两个捕获文件、干重放发布的日志（`--log`）与 `replay.json`，最后写 calls。
  - `token-verdict.json`（`m4_measure.token_verdict/1`）：`valid`（false）、`reasons`（上面的原因名）、`counts`（`known`、
    `header_values`、`elsewhere`、`decoded`、`invalid`、`unparsed_heads`、`residual`、`protocol`：写出之前本会含令牌的文件数，
    修订 5 C7.4）、`set_overflow`、`capture`（`cap`、
    `cap_option`、`overflow`：溢出处的 `g` 或 null、`recorded`：是否记录了调用，B7 的 `off` 一臂为 false）、`hits`（每项 `reason`、`in`：缓冲区名或解码器名、`c`：连接、`offset`
    或 `of`、`length`），只有名字与数字，从不含字节。
- 日志字段（B4）：`begin` 加 `capture_cap`（与 `cap_option`，修订 6）；最终响应头 `response` 加 `framing`（length/chunked/close/none，HEAD、204、304 为
  none）与 `declared_len`（只来自头）；`body_end` 加 `wire_bytes`（它消耗的客户端写流字节，含中间 1xx 头与自己的头）与
  `decoded_bytes`；`relay_end` 加 Env 汇总的 `client_read`、`host_written`、`host_read`、`client_written`，以及
  `unfinished_response`（连接结束时未结束的响应已写字节：开着的 SSE、半个头、被截断的正文）与 `unfinished_request`。
  101 响应的 `framing` 为 none，它之后升级的流无法计量：`invalid` 行 `upgrade_unmetered`，此后连接的字节都属这个开着的响应
  （修订 3 C3，R-1207；TUI 客户端从不升级）。
- 写出（令牌判定干净时）：`proxy-c2h.bin`、`proxy-h2c.bin`（各连接的流按连接顺序首尾相接）、日志（`--log`，干重放发布的行）、
  `replay.json`（干重放的报告；其 journal 不含之后追加的 `exit` 行，所以它不是封存的日志，消费者按 R-1851 拒绝它：判定的总是
  `replay` 子命令写的报告）、`proxy-calls.jsonl`（最后写；主线程每条 `line` 记录带该行的
  确切字节 `t`（不含 `\n`，修订 4 C5.1）；最后一条是 end 记录：记录数、行数、上限、是否溢出、每个连接两条流的 `[base, len]`、
  两个文件的长度与 sha256、令牌计数 `known`、`header_values`、`elsewhere`、`invalid`、`unparsed_heads`、`set_overflow`、写出
  耗时、`exit`：`exit` 行的确切字节，修订 4 C5.2）；否则只有 `token-verdict.json`。
- 重放（`m4_measure replay --dir D [--log L] [--out F] [--seed N]`）：每个连接以自己的记录（按 `g`）在 `Replay` 上重跑
  `Relay::run`；它写的行带记录的 (seq, mono_ns)，所以每个 `of` 都复现。种类或参数不符、缺记录、记录未被消费即 DIVERGENCE，
  并指出记录的 `g`。实时日志按原始字节比较（修订 3 C2，取代先建表再比的合并）：只按 `\n` 切分，每行须恰以 `\n` 结束（无 `\r`、
  末行有换行，否则 `journal_framing`）；在建任何表之前先查物理顺序上的 seq 恰为 0..n-1（重复、缺口、换序即 `journal_seq`）；
  然后按每行的 `line` 记录：relay 的行须与重放在同一 seq 写的行逐字节相等（重放没写即 `unreplayed_line`，写了别的即
  `line_differs`）；relay 之外的行只能是主线程的闭合种类列表 `proxy_replay::MAIN_KINDS`：`begin`（proxy.rs:277）、
  `accept`（proxy.rs:313）、`stop`（proxy.rs:329）、`swap_back`（proxy.rs:344）按其
  `line` 记录的种类与戳、无 `of`，`exit`（proxy.rs:363）只在最后且 seq 等于记录的行数，其余即 `foreign_line`（这些是廉价的
  提前拒绝，不是证明）；证明是修订 4 C5 的逐字节相等：生命期行须等于其 `line` 记录携带的字节 `t`（C5.1），`exit` 行须等于
  end 记录的 `exit`（C5.2），不等、记录没有 `t`、end 记录没有 `exit`、或日志最后一行不是它，即 `unrecorded_line`；重放写了或
  有记录而实时日志缺的行即 `missing_line`。只发布核对过的行，每行取自其封存来源的字节（relay 行取重放自己的行，生命期行取记录
  的 `t`，`exit` 行取 end 记录的 `exit`；C5.3），按实时顺序。干重放（代理写出前）时 `exit` 行尚未封存，日志里不应有它。
  蜕变检查（A1.3 b、B6）：每个连接的客户端读流与客户端写的已接受前缀，按记录的分块、整体、
  以及每块在种子给出的内部位置切开，各喂一遍代理自己的解析器，比较语义事实（每个交换的请求事实、状态、媒体、framing、
  declared_len、decoded_bytes、items、watermark、结束方式、invalid，每个 SSE 流的有序事件，stray 与未完请求字节），从不比较日志行；
  种子默认取 calls 文件 sha256 的前 8 字节，记在 `replay.json`。`D/replay.json`（`m4_measure.proxy_replay/1`）：`journal`（重放的，
  `tui_path` 代理事实的唯一来源）、`verdict`（valid、problems、divergences、journal_equal、journal_problems：前 20 条）、`metamorphic`（seed、differences）、
  `capture`（end 记录）；有效退出 0，INVALID 退出 1，文件照写。`--c2h F --h2c F --out O [--c2h-chunks …] [--h2c-chunks …]` 是
  已知答案模式（A1.3 a）。
- 检查：`proxy_checks.primitive_problems`（A1.2、B5 b：`g` 从 0 连续；每个线程的时钟不减；每条流的读偏移从 0 连续、n 为正且不超过
  请求长度、流长度等于 n 之和；文件按连接顺序无缝、长度与 sha256 等于 end 记录；停止标志只在主线程的 store 开始之后读为真，每次
  读的前时刻不晚于后时刻；每个线程上停止 store 与每次读的前时刻在该线程上一条记录的时钟值与自己的时钟值之间，即
  `previous_ns <= pre <= ns`，修订 3 C3，R-1205）；`proxy_checks.relation_problems`（B4：(i) 按长度成帧且以正文结束的响应 `decoded_bytes ==
  declared_len`，framing none 豁免；(ii) 每个连接 `client_written` = 已结束响应的 `wire_bytes` 之和 + `unfinished_response` + host
  侧 stray；(iii) `client_read` = 请求头 `length` 之和 + `unfinished_request`；(iv) 已结束响应最后一个 `body` 的 offset（无则 0）等于其
  `body_end.decoded_bytes`，修订 3 C2.5，R-1200，Rust 重放与 proxy_checks.py 各查一次，`tui_path` 的推导把请求的字节数绑定在
  这个事实上：`on_body_end` 不等即 OBSERVATION_INVALID）。`tui_path.read_proxy` 读 `replay.json`：目录里有拒绝标记、
  报告的 `sources` 与目录里的封存文件不符（修订 7 C12.2、C12.3，见下文的“INVALID 只由诊断构成”）、重放无效、原始不变量不成立或上限
  非生产值都令观测 OBSERVATION_INVALID（日志不等时列出前 5 条 `journal_problems`）；推导的代理一趟
  末尾核对 B4 关系。
- 测试：`crates/hoh-app/tests/m4measure_replay.rs`（真实代理在脚本化 host 前：捕获重放到逐字节相等的日志、A1.2 与 B4 在真实
  捕获上成立；五个已知答案测试（请求：流水线、头任意切开、命令、重复与转义的查询键、Range、未完请求行；响应：1xx 中间头、长度、
  HEAD、204、304、close；Dechunk：扩展、大写长度、尾部字段、坏长度；SSE：id、多行 data、CRLF、注释、非 JSON、UTF-8 正文字节；
  JSON 页计数：字符串里的括号、嵌套数组、负 watermark、非数组 items、非对象与非 JSON 正文）；B3 的七个测试（跨读切开的头、小写
  头名、连接结束时的 Partial 头、正文里的令牌 = `token_elsewhere`、短令牌拒绝、写出中被杀、溢出），每个都断言写出的文件里没有
  合成令牌的字节；捕获变异（字节、长度、偏移、时钟值、revents、停止标志结果、记录丢弃/重复/移动、截断，各自被具名不变量、
  重放分歧或日志不等拒绝，或按 `EQUIVALENT_ROWS` 声明的输出等价：两个种子下逐字段比较整个 `replay.json`，`capture` 也在内，
  只许声明并带理由的字段不同，修订 5 C7.6，R-1506；另外只有被编辑的那个文件在 `sources` 里的摘要不同，且须等于它现在的摘要））；`crates/hoh-app/tests/m4measure_sealed.rs`（每个发布的行来自封存的来源；
  两个扫掠：`proxy.jsonl` 每一行的每个字段，以及记录流里每条 `line`、`start`、`end` 记录的每个字段各种编辑（修订 6 C9.4，
  见下文的“闭合的模式”），后者的允许表只有 end 记录的 `write_out_ns` 与 `token.known`，以及各调用自己的 `ns`、`pre`）；
  `crates/hoh-app/tests/m4measure_tui.rs` 的代理测试与驱动组件测试都先重放捕获再从 `replay.json` 取代理事实（每个真实捕获都必须
  重放有效），屏障读代理进程的 relay 线程数或对端套接字，不读日志；`tests/bundle/test_m4measure_proxy_checks.py`（A1.2 与 B5 b
  的每种违反、B4 关系与 Codex 的两个反例：正文被截到 1 字节破 (i)，40 字节只写出 37 字节破 (ii)）；
  `tests/bundle/test_m4measure_proxy_structure.py`（A1.6、B9：在 persistence_scan 的词法器上，从 `Relay::run` 与 `connect` 出发
  按调用解析到达的每个函数里，所列调用种类只能是对接收者 `env` 的 Env 调用，或在带理由的 `file:fn:token` 白名单里；
  `proxy_env.rs` 中这些调用只在 `impl Env for Live` 里且每个方法都记录；HashMap、HashSet 按名禁止；agy 的 11 个代理变异与 3 个
  Env 模块变异各是具名命中，4 个驱动变异是 `test_m4measure_driver_structure.py` 的）。修订 3（fix 1）：`m4measure_replay.rs` 加每个发现的复现：C2 的 Codex 探针
  （已结束响应后多出的 body、partial 响应 stop 槽里的 body = `foreign_line`；重复 seq、换序 = `journal_seq`；CRLF、缺末尾换行
  = `journal_framing`；`unreplayed_line`、`missing_line`），C3 的上限选项与 101，C1 的八个令牌复现（两条流的拼接处、溢出后
  转发的头值、正文中形如头的行、百分号编码的查询值、JSON 转义的 command_id、被分块切开的 SSE id、长值内的短值、短的额外头值），
  每个都断言写出的文件里没有合成令牌的原样或解码器表中的任一形式，INVALID 时只有 `token-verdict.json`；干净的写出发布干重放。
  结构测试的新规则：recv 与 send 族按前缀、`read_vectored`；模块的 `use X as Y` 表让 Y 与 X 同样受监视；以值命名的受监视函数
  （`Instant::now` 被绑定或传递而不调用）是命中；接收者豁免只对 Env 类型的参数或字段（`Relay` 方法里的 `self.env`、`Relay` 参数
  的 `.env`、以 Env 约束的泛型为类型的参数 `env`），函数体重新绑定的根（`let`、闭包参数、`for`、match 模式）不豁免；`Live` 的
  记录方法在每条返回路径上记录（闭包外的每个 `return` 与 `?` 前、同块内有记录调用；尾部 `match` 的每个分支都有记录调用）。
  Codex 与 Grok 的探针是它的反例行，基线零命中。结构测试是词法绊线，不是证明；代理日志出自重放代码的证明是 C2 的逐字节相等。
  修订 4（fix 2）：`crates/hoh-app/tests/m4measure_sealed.rs`：R-1300 的具名行（Grok 的 `exit.status` 改 7、`begin.pid` 改
  -1、`restored` 改 true，Codex 的 `swap_back.restored` 原文替换）各是 `unrecorded_line`，消费者拒绝，封存的文件不变；真实进程的
  退出码等于发布与封存的状态（`complete` 退出 0、`upload_not_delivered` 退出 1；end 记录的 `exit` 等于日志最后一行，改成另一个
  状态即被拒绝）；通用扫掠（C5.5）：在测试自己的代理运行的真实捕获上，对 `proxy.jsonl` 的每一行、每个 JSON 字段（数字 ±1、
  布尔取反、字符串改一个字节、null 改 0、空数组与空对象加一个元素）只改日志，断言重放无效、且不发布改过的值（发布的每行都等于
  封存来源的原字节）；自由字段的允许表在测试里，为空。
- R5（A1.9）：观测有效当且仅当 A1.2 成立、每段重放消费全部记录且无分歧、实时日志等于重放日志、A1.3 的检查通过、R4 接受生命期。
  保证：转换函数报告的每个代理数字都是代理自己的代码在记录的输入与时钟值上的输出。受信并受测：Env 如实记录（结构测试与单元
  测试）、解析器（已知答案）。重放部分之内不留未查的控制流（它被重新执行）；之外只有生命期行（R4，见 r6 阶段 C）。
- 量（组件测试，debug 构建，2026-12-14）：最大的测试场景是背压测试（host 写 4 MiB 正文、客户端不读）：1 个连接，捕获
  h2c 327 680 字节、c2h 72 字节，191 条调用记录（`proxy-calls.jsonl` 16 153 字节），写出耗时 `write_out_ns` 9.7 ms；真实
  `hoh` 的驱动组件测试中最大的一轮（`dr3`）：6 个连接，c2h 1 045 字节、h2c 26 931 字节，638 条调用记录，写出 1.8 ms。
  这些数字是 fix 1 之前的写出测的，那时 `write_out_ns` 包括遮蔽与两个捕获文件、日志的写出。修订 3 之后 end 记录是干重放的输入，
  所以 `write_out_ns` 只覆盖取出缓冲区、拼接、遮蔽与证明（到 end 记录为止），不含干重放与任何文件写出。测量场景的量（百万事件库）属 S2-C。
- 限度：对分块不变、又与 B4 关系与每个已知答案都一致的解析器语义错误（例如 items 被截在 500）查不出（A1.3 的既定限度）；close
  成帧正文的结束由 relay 在 host EOF 时写，已知答案模式不含它（由真实捕获覆盖）；回放只复现代理的 relay 线程，主线程的接受循环与
  生命期属 R4；测量阶段内的重放与绑定是 `tui_bind.bind_run`（见 r6 阶段 C），`measure.py` 里的调用由 S2-C 加。
  令牌（修订 3 C1）：生产者不解码的形式不在范围内（例如 base64、压缩的正文、非命令请求正文的任何编码），TUI 客户端从不在头
  之外发送令牌；被截断的头最后一行（无 CR/LF）的值只在原位遮蔽，不进 K、不在别处找；解码器的值只在干重放（记录的分块）里
  扫描，蜕变检查的其他分块是同样的字节与解码器，不再扫描。结构测试（修订 3 C3）是词法绊线：宏、经别的名字到达的 trait 对象、
  别处构造的函数指针它看不见。
  退出状态（修订 4 C5.2）：在捕获、日志与 `replay.json`（先写成 `replay.tmp`）写出之后只算一次（它们的写出错误计入），封存进 calls
  的 end 记录，`replay.tmp` 随后改名为 `replay.json`（修订 7 C12.1），最后 `exit` 行追加到日志并作进程退出码。报告的 `sources` 已含带
  `exit` 行的日志的摘要，所以在追加之前被杀的运行留下的报告，消费者也不接受。写 calls、改名或追加 `exit` 行失败时证据不完整：进程以
  非 0 退出，失败记在 `proxy-invalid.json`，已写出的 `replay.json` 收回（修订 5 C7.5，R-1505，见 r6 阶段 B 的停止顺序），重放拒绝
  留下的文件。干重放在 `exit` 封存之前运行，其 seed 取自不带 `exit` 的 calls，与文件模式重放的 seed 不同；文件模式的
  `replay.json` 覆盖代理写的那份。无效的重放不发布任何行（修订 5 C7.5，R-1507，取代“仍发布核对过的行”），有效的重放只发布与
  封存来源逐字节相等的行。

**r6 阶段 B：驱动在调用边界上的记录与重放（DC-T10S2B-OBS r6，修订 1 A1.1 (b)、A1.2–A1.4、A1.6、A1.9、A1.10，修订 2 B1–B3、B5 a、
B6、B8、B9，修订 3 C1–C3，修订 4 C5）。**
与代理同一套记录、重放、证明与写出代码（`proxy_env.rs` 的 `Store`、`Cursor`、`Scan`、`write_out_as`，`proxy_replay.rs` 的
`read_calls`、`by_thread`、`compare`），驱动自己的部分是 `tui_env.rs`（Env）与 `tui_replay.rs`（重放、起始状态、蜕变检查）。

- 边界（A1.1 b、B9）：从 `release` 行到 `hangup` 行，主线程（tui.rs 的 `Section::run`：计划文件、阶段、启动 TUI、第一屏、发布与
  登记、`plan` 的每个输入与调整尺寸、安静、核对、出错路径的 `stop` 行、挂断）与 PTY 读线程（`reader`）只经 `Env` trait 做不确定
  的调用。`Live` 做调用并记录，`Replay` 按种类与参数核对记录后返回记录的结果；Screen、Draft、Key、Predicate 是同一份代码。
- 起始状态（B9，R-1004）：第一条记录 `start` 封存日志 seq（`j`）、计划文件的长度与 sha256、`bound_ns`、`settle_ns`、
  `first_screen_ns`、首个尺寸、接收端与 PTY 两端的归属（接收端无、master 有、slave 有）。计划在放行之前总写成
  `D/driver-plan.json`（默认计划也是），重放段只从这个文件读计划并核对摘要；每个谓词参数来自计划文件与重放的 Draft。重放核对
  `j` 等于它之前的生命期行数、两个时限等于封存的 `plan` 行（`start_state`），计划文件是该摘要的文件（`plan_digest`）。
- 记录（`driver-calls.jsonl`，每条有 `g`、`ns`、`k`；`c` 缺省 = 主线程在重放段外的生命期行，0 = 重放段的主线程，1 = 读线程）：

  | 线程 | 种类（参数与结果） |
  | --- | --- |
  | 主线程（0） | `start`（上述）；`clock`（读到的值即 `ns`）；`line`（jk、j：日志行）；`term`（信号标志 r）；`plan`（plan_len、plan_sha256、r）；`wait_file`（file、limit；r：ok 带文件的对象 v、signal、err）；`write_file`（file、v；r）；`reader_start`（r）；`spawn`（r、pid）；`tui`（pid；/proc 读回：unit、start_time）；`publish`（写 tui.json；r）；`recv`（pre、wait；r：chunk 或 end 带块号 i、timeout、disconnected）；`try_recv`（pre；r：同上，empty）；`write`（off：在 PTY 输入流中的偏移、len；r：n 带接受数、again、intr、err；B2：不存字节，重放由计划与代码重算）；`winsize`（size、at：此刻已解析的输出字节；r）；`stop_store`（pre）；`join`（r：ok、none、panic）；`close`（r：master 的最后一个描述符已关）；脱离另有 `arm`（who：为哪个 TUI 向锁轮询提问；r）、`edge`（wait；r：edge 带 who、poll，或 timeout、err）、`leave`（limit；r：ok 带 exit、signal、start_time，退出码 0–255 与信号 1–64 恰有一个非空，或 timeout、err） |
  | 读线程（1） | `stop`（pre、r）；`poll`（ev；r：就绪数或 err；rv：revents）；`read`（len；r：n 带 n、off，字节进捕获流；eof、again、intr、err）；`clock`（块的读时刻，或结束时刻）；`send`（pre、i、at、n 或 end；r） |

- 捕获（A1.4）：调用记录、PTY 输出字节与日志都只在内存里，硬上限 256 MiB；到上限记 `capture_overflow`（INVALID），运行照常；
  计时路径上不写文件。只有测试可用 `--capture-cap` 降低上限（更高是启动时的用法错误），`begin` 行的 `capture_cap`、`cap_option` 与
  end 记录的 `cap`、`cap_option` 都记下它并须相等，`tui_path.read_driver` 以 `begin` 行的为准核对（R-1600）。
- 停止顺序（B8）：`hangup`、`tui_exit`、代理停止与 `proxy_exit`（上限 60 s）、证明与写出、`exit` 行、以同一状态退出。写出的
  文件：`driver-pty.bin`、`driver.jsonl`（干重放发布的行，再追加 `exit` 行）、`driver-calls.jsonl`（最后写；end 记录封存捕获的长度
  与 sha256、上限、令牌计数、`write_out_ns`、`exit` 行的确切字节）。状态算出之后写 `driver-calls.jsonl`（含 end 记录）或追加
  `exit` 行失败时，证据不完整，进程总以非 0 退出（`proxy_env::unsealed`，修订 5 C7.5，R-1505；代理相同），失败记在
  `driver-invalid.json`（代理是 `proxy-invalid.json`；`m4_measure.write_out_invalid/1`：`status` 即退出码，`reasons` 与
  `diagnostics` 只有闭合词表里的词与计数），代理自己写出的 `replay.json` 收回；重放与消费者见到这个文件即拒绝（`refusal_marker`，
  修订 7 C12.3）。干重放无效时（修订 7 C11.2，R-1701）也走这条路：不写捕获、日志与报告，只有这个文件，原因是 `dry_replay_invalid` 与
  干重放自己的原因。驱动启动的代理带 `--no-report`，从不写 `replay.json`：驱动被 SIGKILL 时自己删不掉任何东西，而它的代理还会正常写出，
  所以唯一可靠的做法是根本不写（R-1750）；两个生产者启动时都先删去目录里先前的 `replay.json`。
- 令牌（B3、C1）：驱动在测量前从 `<project>/.hoh/host.json`（被测 host 的客户端读的同一文件，只拿路径）把令牌读进内存；不足
  16 字节或含非可打印 ASCII 即 `token_invalid`，不测量；计划文件是输出，含令牌（原字节、JSON 字符串、或键入后的草稿行）即
  `token_in_plan`，不测量，只留 `token-verdict.json`；字节与字符串在解析计划之前查，因为解析的拒绝信息会写出它拒绝的值。
  写出之前落盘的每个协议文件（驱动的 `driver-plan.json`、`ready.json`、`tui.json`、`hold-*.json`、`burst-*.json`，代理的 `proxy-ready.json`）
  只经 `proxy_env::Store::write_proved`（修订 5 C7.4，R-1503）：先在内存里生成，原字节与其中每个 JSON 字符串字面量解码后的值
  （键、重复的键也算）都对 host 令牌查过才写；命中即不写该文件，记 `token_in_protocol_file`（`in` 是文件名），运行照样收尾后以
  INVALID 结束，只有 `token-verdict.json`（代理在就绪之前就此结束，套接字名换回）。代理拒绝的协议文件使整轮 INVALID（修订 6 C9.5，
  R-1605）：驱动在代理结束之后、自己写出之前读代理的判定（`proxy_env::Store::adopt_refusal`，只取这类命中），于是也只写
  `token-verdict.json`（`producer: driver`，代理的判定收在 `proxy`），不写 `driver.jsonl`、调用记录与捕获。
  写第一个字节之前，以重放自己的代码（`tui_replay::dry`）在内存里重放遮蔽后的缓冲区，在每个输出缓冲区
  与每个解码器产出的值里找令牌；任一命中即 INVALID，只写 `token-verdict.json`（`producer: driver`；已有的代理判定收进 `proxy`；
  只有名字、计数、偏移、长度），不写捕获、调用记录与日志，退出非 0。RLIMIT_CORE 为 0，panic hook 只打印位置。

  | 驱动的解码器（`tui_env::Decoder`） | 产出的值 | 调用处 |
  | --- | --- | --- |
  | `Text` | PTY 输出里转义序列之外的可打印字节，整轮一条流（跨块、跨光标移动的出现都找得到） | tui.rs:1027（`Section::decoded`） |
  | `Rows` | 屏幕各行无分隔相接的文字，每个帧结束处与每块之后（折行的文字是完整的） | tui.rs:1030（`Section::decoded`） |
  | `Json` | 重放段等到的文件里每个 JSON 字符串（登记、挂起文件、负载文件） | tui.rs:893（`Section::wait_file`） |
  | `Journal` | 重放发布的每行日志里每个 JSON 字符串 | tui_replay.rs:332（`replay_buffers`） |

- 日志（A1.1、B1）：实时与重放从同一批调用写出同一份日志。时刻是代码自己的戳：输入的可见时刻是第一个满足谓词的 `frame` 行的
  `mono_ns`，`out.read_ns` 只作诊断，第一屏是它命中的 `frame`，稳定时刻是安静之前最后一次解析的戳，写在 `settle` 行的
  `stable_mono_ns`（C7.3）。行只由驱动自己的值产生，从不合并别处的对象（C7.2，R-1502）：每种行可带的字段与类型是闭合表
  `schema::LINES`（两半一张表，每种带写它的源文件行号），不含基本键（seq、mono_ns、kind、of）；重放发布的行字段须恰好是其种类的
  （否则 `line_fields`，两半相同）。编排者写的 `tui-registered.json` 只贡献 `registered` 行的 unit、pid、start_time 三个字段
  （`tui_env::registration`）：对象多一个键、少一个键或类型不符，驱动就写 `stop` 并以 1 退出，不写 `registered` 行。
- 驱动的文件（修订 6 C9.3，R-1602）：`tui_env::PROTOCOL` 是唯一一张表，驱动的每个写出处、等待处与它替代理指定的文件名都用它的
  常量、`hold_file` 或 `burst_file`：`driver-plan.json`、`driver-pty.bin`、`driver.jsonl`、`driver-calls.jsonl`、`ready.json`、`release`、
  `tui.json`、`tui-registered.json`、`turn.json`、`hold-<列>x<行>-<n>.json/.on/.off`、`burst-<列>x<行>.json/.on/.off`、`proxy-ready.json`、`proxy.stdout`、`proxy.stderr`、
  `token-verdict.json`、`driver-invalid.json`、代理的日志 `proxy.jsonl`，以及写出中被杀时留下的同名 `.tmp`（`release` 的是
  `release.tmp`，R-1751）。其中 `proxy-ready.json`、`proxy.stderr` 与 `proxy.jsonl` 是代理自己的文件，不经驱动单独启动的代理也把它们
  放在捕获旁（组件测试即如此），所以在表里供驱动的代码取名，但不使目录成为驱动的运行。两个模块可以各有同名的常量（`JOURNAL`），表与
  测试都用限定名（`proxy_env::JOURNAL`、`tui_env::JOURNAL`）。
- 重放（`m4_measure replay --dir D`；D 里有上表中除这三个以外的任何一个文件时就有驱动一半，`tui_env::protocol_file` 是唯一的识别处；有其一而缺
  `driver-plan.json`、`driver-calls.jsonl`、`driver-pty.bin`、`driver.jsonl` 中的任何一个即 INVALID `driver_incomplete`，两半都不
  发布任何内容，从不跳过驱动的重放，C7.5，R-1504；只有代理的目录若留有 `token-verdict.json`，它本就 INVALID
  （`refusal_marker`），也会报 `driver_incomplete`；代理的四个文件缺一即 `proxy_incomplete`，`replay.json` 照写）：读线程的代码在它的记录与捕获上重跑，它发出的块就是
  主线程接收的块；主线程的代码从起始状态重跑。种类或参数不符（写的偏移与长度、窗口尺寸与位置、接收的等待、文件名、时钟读的
  位置）、缺记录、记录未被消费即 DIVERGENCE 并指出记录的 `g`。`replay.json` 的 `driver`（`m4_measure.driver_replay/1`）有
  `verdict`（valid、problems、divergences、journal_equal、journal_problems）、`metamorphic`（seed、captured、consumed、resizes、
  frames、differences）、`capture`（end 记录的 R、D 类字段，修订 7 C12.4）与 `journal`；顶层的 `sources` 是读过的每个封存文件的名字与
  sha256（C12.2）；两半都有效才退出 0。任一半无效时 `replay.json` 只有判定、原因与诊断（C7.5，R-1507），两半都没有 `journal` 与
  `capture`，自己有效的那一半记 `other_half_invalid`；`tui_path.read_proxy` 与 `read_driver` 因而不给出任何一行。
- INVALID 只由诊断构成（修订 7 C11，R-1700、R-1701）：`schema.rs` 在字段表旁有一张闭合的 DIAGNOSTICS 表（`m4_measure schema` 的
  `diagnostics`）：INVALID 的 `replay.json`、`driver-invalid.json`、`proxy-invalid.json`、`token-verdict.json` 可以有的每个键及其
  类型：`valid` 只能是 false，`reason`、`reasons` 取自 35 个原因的枚举，其余是有上界的计数、布尔值或各键自己词表里的词（不在词表里的
  一律写成 `other`）。每个诊断是一个 `Diag`，只能由数和词表里的词构成，所以封存记录里的字符串进不了任何 INVALID 产物；这些产物都是
  由 `Diag` 新建的对象，从不由记录或有效的报告删改而来。重放（文件模式与干重放同一类型）返回 `proxy_replay::Replayed`：`Valid` 才有
  日志与报告，`Invalid` 只有诊断；`write_out_as` 先得到判定，然后只从 `Valid` 写捕获、日志与报告。
- 报告与目录的绑定（修订 7 C12，R-1702、R-1650、R-1750）：`replay` 解析参数后的第一个动作是删去目标报告（删不掉即非 0 退出），最后以
  临时文件改名写出，所以中途失败不会留下先前的报告；重放里的算术都是检查过的，溢出是 `sealed_record`，不是 panic。`sources` 由每个
  消费者重算：文件缺失、摘要不同、封存文件在目录里却未列出都是拒绝。拒绝标记只有一张表 `tui_env::REFUSALS`
  （`token-verdict.json`、`driver-invalid.json`、`proxy-invalid.json`；`tui_path.REFUSALS` 与它相同）：目录里有其一，重放与每个消费者都
  拒绝，不看其余内容。
- 命令行（修订 7 C13.1，R-1703）：`proxy`、`tui`、`replay` 各有一张选项表 `OPTIONS`，同一个严格的解析器（`tui::Opts::parse`）：
  未知的选项、重复的选项、缺值的选项（后面没有参数或又是选项）、不是界内十进制整数的数，都是用法错误，退出 2，目录里什么都不写；
  `cap_option` 取自解析器记下的“给过这个选项”，不看值。
- 日志的比较与发布（C2、C5）与代理相同：`journal_framing`、`journal_seq`，重放段的行逐字节等于重放在同一 seq 写的行（否则
  `line_differs`、`unreplayed_line`、`missing_line`），段外的行只能是闭合的生命期种类 `tui_replay::MAIN_KINDS`（否则
  `foreign_line`）：`begin`（tui.rs:1525）、`plan`（tui.rs:1531）、`proxy`（tui.rs:1713）、`tui_exit`（tui.rs:1729）、
  `proxy_exit`（tui.rs:1722）、`exit`（tui.rs:1578），以及只在放行之前就失败的运行里的 `stop`（tui.rs:1552）、`hangup`
  （tui.rs:1553）；每行须等于其记录携带的字节 `t`，`exit` 行须等于 end 记录的 `exit`，否则 `unrecorded_line`。只发布核对过的行，
  取自封存来源的字节。退出状态只算一次：封存的、日志里的与进程的退出码相同（0、1、信号 143）。
- 记录流与 end 记录的封闭（修订 5 C7.1，修订 6 C9，两半共用 `proxy_replay::read_calls`）：记录流在第一条 `end` 记录处结束，其后的
  任何记录（第二条 `end` 也是）是 DIVERGENCE `after_end`（R-1501）；`g` 按物理次序为 0..n-1。驱动的记录只来自上表的线程（`c` 缺省、0、
  1）：别的 `c` 是 `foreign_thread`（tui_replay.rs:270，R-1552），整份重放无效。
- 闭合的模式（修订 6 C9.1、C9.2）：`schema.rs` 是两个生产者封存的一切的唯一一张表：每种调用记录（`RECORDS`，按线程、种类、结果）、
  end 记录连同其 `token`、`conns` 与文件对象（`END`）、每种日志行（`LINES`），每个字段一行：JSON 类型、类别、依据（带生产者的
  `文件:行号` 与该行原文，`test_m4measure_schema.py` 逐条核对）。`m4_measure schema` 以 JSON 打印整张表。缺字段、多字段或类型不符即
  `sealed_record`（INVALID，不发布任何内容）；写出前的干重放用同一检查，所以生产者多写一个没有表行的字段时，自己的运行就是 INVALID。
  类别：R，重放自己算出并要求相等；D，另一处封存来源也有，两处须相等；V，遮蔽使它无法导出，只按生产者的不变量核对全部边界。
  没有既不属于这三类又被发布的字段；V 类只核对，不发布（修订 7 C12.4，R-1704）。重复的键（任何深度）与非法 JSON 一样拒绝
  （C13.2，R-1709）。end 记录：

  | 字段 | 类别 | 依据 |
  | --- | --- | --- |
  | `records`、`lines` | R | 它之前的记录数、`line` 记录数 |
  | `cap`、`cap_option` | D | `begin` 行的 `capture_cap`、`cap_option`；未用选项时等于生产值，用了也不高于它 |
  | `overflow` | V | null：溢出的运行不写内容 |
  | `conns`、文件的 `len`、`sha256` | R | 由 `read` 记录重新累计每条流的位置；文件本身的长度与摘要 |
  | `token.header_values`、`token.unparsed_heads` | R | 重跑的 relay 给出的请求头在已遮蔽的捕获流上再数一遍（`proxy_env::head_spans`，写出时用的同一函数：遮蔽保留头名与值的长度）；`unparsed_heads` 还须为 0 |
  | `token.known` | V | 1 ≤ known ≤ `KNOWN_MAX`，且 ≤ 1 + 长度不小于 16 字节的头值个数（host 令牌加上每个头值至多一个新值；值是什么已被遮蔽）；没有头值时只能是 1；驱动恒为 1 |
  | `token.elsewhere`、`token.invalid`、`token.set_overflow` | V | 0、0、false：其他值的运行不写内容 |
  | `write_out_ns` | V | 时长：在最后一条记录之后开始、在 `exit` 行取戳之前结束，所以不大于 `exit` 行的 `mono_ns` 减最后一条记录的 `ns` |
  | `exit` | D | 日志的最后一行，逐字节 |

  调用记录里，参数是 R（代码自己算的值），结果是 V（重跑的代码在这个结果上写出其后的每条记录与每一行；`errno` 在 1..=4095，
  只有 std 的套接字调用可为 -1），`ns` 与 `pre` 按线程与全局次序核对且不大于 2^62；读、写的计数不大于缓冲区；`poll` 的 revents 只能是
  问过的事件加 ERR、HUP、NVAL，就绪数等于有事件的描述符数，失败的 poll 没有事件；代理的两侧是已连接的 Unix 流，问过 IN 时 HUP 必带 IN
  （C13.3，R-1705）。`stop`、`hangup` 两种行在没有放行的驱动运行里是 D 类（`schema::UNRELEASED`，R-1708）。重放仍接受的编辑只有：界内的
  `write_out_ns`、界内的 `token.known`，各调用自己的 `ns`、`pre`（保持次序），以及驱动 `start` 记录的 `first_screen_ns`（第一屏在两个值之前
  都已看到）；它们都不发布，接受时整个 `replay.json` 在每个种子下逐字节不变，只有被编辑的记录文件在 `sources` 里的摘要例外：它必须变。
- 蜕变检查（A1.3 b、B6）：主线程消费的前缀（0 到挂断时已解析的字节，未消费的尾部除外）按每次调整尺寸的位置切段，按记录的分块、
  每段整体、每块在种子给出的内部位置切开各解析一遍，比较有序的帧结束（偏移、尺寸、全部单元格与光标的摘要），从不比较日志行。
- 检查：`driver_checks.primitive_problems`（A1.2：`g` 与日志 seq 连续，每个线程的时钟不减，读偏移从 0 连续、每次 n 为正且不超过请求
  长度，捕获的长度与 sha256 等于 end 记录，写偏移按接受数连续，poll 的就绪数与 revents 相符，每次读恰有一次等长的发送、读时刻是
  两者之间的那次时钟读；B5 a：第 k 块的接收不早于第 k 次发送开始，空或超时的接收不得在一次未接收的发送结束之后才开始；B5 b；
  C3：带前时刻的记录 `previous_ns <= pre <= ns`）。`tui_path.read_driver` 读 `replay.json` 的驱动日志，从不读 `driver.jsonl`；拒绝
  标记、`sources` 不符、重放无效、不变量不成立或上限非生产值都令观测 OBSERVATION_INVALID；整轮的模型只经绑定得到（见 r6 阶段 C）。
- 测试：`crates/hoh-app/tests/m4measure_driver.rs`（真实 PTY 上的脚本化 TUI，只作组件证据）：捕获重放到逐字节相等的日志；默认计划即
  计划文件；一块两帧时取命中帧的戳（B1）；生命期与 `exit` 的具名编辑是 `unrecorded_line`；真实退出码即封存的状态；放行前终止的运行
  只有封存的生命期行；通用扫掠（C5.5：两份真实日志的每一行、每个 JSON 字段各一次编辑，全部拒绝、不发布任何一行，自由字段的允许表
  为空；C7.2、C9.4：封存侧的扫掠，见下）；`end` 之后的记录
  （R-1501）、登记文件里与基本键同名的字段（R-1502）、settle 行的稳定时刻（R-1500）、缺失的驱动文件（R-1504）、表中每个文件单独出现（R-1602）、代理拒绝
  就绪文件时驱动只写判定（R-1605）、INVALID 重放不发布
  任何内容（R-1507）；原始日志的分帧、次序、外来、缺失的行；变异表（字节、长度、偏移、时钟、接收结果、revents、记录丢弃/重复/
  移动、捕获截断、计划编辑，各被具名检查拒绝，或按 `EQUIVALENT_ROWS` 声明的输出等价：两个种子下逐字段比较整个 `replay.json`，
  `capture` 也在内，只有被编辑文件的 `sources` 摘要例外，C7.6）；修订 7 的每个发现（R-1650、R-1700 至 R-1709、R-1750、R-1751）都有具名行，
  代理的在 `m4measure_sealed.rs`，消费者与两张表的在 `tests/bundle/test_m4measure_consume.py`；令牌的五种输出形式与等待的文件里经 JSON 转义的令牌、短令牌、
  计划含令牌（也在格式不合的计划里）、每个协议文件含令牌（R-1503，代理的就绪文件在 `m4measure_replay.rs`）、封存或 `exit` 行
  写不出时的退出码与记录（R-1505）、core 转储关闭、写出中被杀、溢出、降低的上限；最大场景的写出时间。
  example 的单元测试：`out` 与 `frame` 两次取戳之间的延迟（B1）、期限按 `frame` 的戳判定（B1）、计划文件的往返、Screen 帧与
  谓词的手写已知答案（A1.3 a：`t10s2b_r6b_known_answer_frames`、`t10s2b_r6b_known_answer_predicates`）。
  封存侧的扫掠（修订 6 C9.4，`m4measure_sweep/mod.rs`，两个生产者共用）从每个生产者的四份捕获出发：普通运行；显式
  `--capture-cap` 等于生产值的边界运行；没有连接的代理运行、放行前终止的驱动运行；失败的运行。编辑：每条 `line`、`start`、`end`
  记录的每个字段按值（布尔两个方向、整数 ±1、字符串一字节），每种记录形状与 end 记录的每个对象删一个字段、换成另外的每种类型、加一个
  未知字段，以及上表每个 V 类界的 -1/界/+1；第 2 轮报告的编辑是具名的行。等价须每个种子都有有效的结果，任一种子拒绝、异常退出或没有
  `replay.json` 都不是等价（R-1604）。两份 `*_records_are_the_schemas` 用测试自己的核对代码把四份捕获的键集与类型和表比较，真实运行到
  不了的失败路径由 `proxy_env.rs`、`tui_env.rs` 的单元测试驱动真实的 `Live` 覆盖。
  `tests/bundle/test_m4measure_protocol.py`（驱动代码不写出、不等待表外的文件名，重放只按这张表识别）、
  `tests/bundle/test_m4measure_schema.py`（表与写记录的源代码的键集两向一致、`LINES` 与 `GRAMMAR` 一致、依据的行与原文一致、
  `cap_option` 以 `begin` 行为准）、
  `tests/bundle/test_m4measure_driver_checks.py`（不变量的每种违反、`read_driver` 的每种拒绝）、
  `tests/bundle/test_m4measure_driver_sealed.py`（消费端：稳定时刻只取 settle 行的 `stable_mono_ns`，它须等于最后一条 `out` 的戳，
  Codex 的边界例；`LINES` 的驱动行与代码一致；另一半无效的报告不给出任何一行）、
  `tests/bundle/test_m4measure_driver_structure.py`（A1.6：从 `Section::new`、`Section::run`、`reader` 到达的函数里没有 Env 之外的
  所列调用，`tui_env.rs` 只在记录的 `Live` 方法里做这些调用；agy 的 4 个驱动变异与另外 11 个各是具名命中；生命期种类、解码器表的
  行号与代码一致）。
- R5（A1.9）对驱动的保证：转换函数读到的每个驱动数字都是驱动自己的代码在记录的输入与时钟值上的输出；受信并受测的是 Env 如实记录
  （结构测试、真实捕获）与解析器（已知答案、蜕变检查）。重放段之外只有生命期行。
- 量（组件测试，debug 构建，2026-12-15，四次运行）：最大的测试场景（一次按键后 4000 帧）：1.5–2.2 万条记录、5600–6600 行日志
  （接收与解析的交错每次不同）；`driver-pty.bin` 0.74 MB、`driver-calls.jsonl` 1.2–1.8 MB、`driver.jsonl` 0.65–0.75 MB；end 记录的
  `write_out_ns` 10–15 ms，它只到 end 记录生成为止（取出缓冲区、遮蔽、逐缓冲区的证明）；干重放与文件写出在 `proxy_exit` 到
  `exit` 行之间，2.7–2.8 s，其中没有任何被测量。
- 限度：粗粒度调用（启动 TUI、/proc 读回、等文件）只重放其记录的结果，不重新核对内核；PTY 输入的字节不捕获，重放只核对其偏移与
  长度；封存之后、绑定之前改写捕获并同时改写摘要、而帧的文字与光标不变（例如只改颜色）查不出，它也不改变任何输出（绑定之后的改写由
  A1.7 的摘要查出，见 r6 阶段 C）；对分块不变又与每个已知答案一致的解析器错误查不出；令牌经本表之外的编码（例如 base64）出现不在范围内；结构测试是词法绊线，不是证明。
  被 SIGKILL 的驱动不留证据。

**r6 阶段 C：绑定、模型、转换函数与扰动对照（DC-T10S2B-OBS r6 A1.7–A1.10、R4–R6，r5 M4–M6，修订 2 B7，修订 7 C11–C13）。**
只记录的测量工具，不关闭任何 AC；`measure.py` 没有改动，TUI 轮由 S2-C 加（Q13）。

- 绑定（A1.7，R-1851，修订 8 C15–C17；`tui_bind.py`、`tui_chain.py`、`derive.bound_replay`、`collect.subrecord`）。链条的每一环都在用到它的地方
  核对。链条上的文件是：`m4/builds.json` 与它指的二进制、`record.json`、`replay.json`、每个封存文件及其复制件；每个都必须是只有一个名字的普通文件，
  符号链接、第二个硬链接或别的种类在读第一个字节之前就被拒绝（C16）；打开后的描述符须仍是检查过的那个文件，名字数也相同，
  所以检查与打开之间新加的硬链接也被拒绝（R-3A-2101）。只有二进制可以有两个名字（修订 9 C21，R-2050）：`release.py:107` 记下的示例
  路径由 cargo 硬链接到同一目录的另一个名字，所以它自己须叫 `m4_measure`，同一目录里恰好另有一个名字是同一个文件，且形如
  `m4_measure-<16 位小写十六进制>`；第三个名字、另一个基名、别处的或别的形式的伙伴，在绑定时和读取时都拒绝。
  1. `m4/builds.json`（绑定到本次执行）给出被测 `m4_measure` 的路径与 sha256；那个路径上的文件必须是它，否则不运行（`executable`）。
  2. 只有这个二进制对 `D` 运行 `replay --dir D`，写出 `D/replay.json`。启动重放之前先删去 `D` 里先前的报告，所以其后在那里的只能是
     这一次写的；没有启动的重放什么都不采用，绑定只记下这一次的失败（修订 9 C24，R-2055）。执行的字节就是散列过的字节（C17，R-1903）：
     二进制的字节先复制进本进程的一个封存的内存文件（`memfd_create`，`F_SEAL_WRITE` 等四个封印，权限取自原文件），摘要从封存之后的内存文件
     计算，执行的是它的描述符（`/proc/self/fd/<n>`），从不再经过那个路径；原路径上的文件在散列之后被换掉或改写，都不影响这次重放。
  3. 报告与它 `sources` 列出的每个封存文件复制到 `m4/<name>/`，每份复制件的摘要须是报告写的那个；`D` 里有它没列出的封存文件即无效。
  4. 在复制件上判定：重放的判定、`sources` 与文件、报告自己的日志逐行等于封存的 `proxy.jsonl`、`driver.jsonl`（日志则逐字节比较），
     `capture` 的每个字段都与 end 记录的同名字段相同（R-1851；生产者发布的字段见 `schema.rs` 的 `published_end`，R-2056）、原始不变量、上限；
     `D` 里有拒绝标记即无效。然后 `collect.subrecord` 写 `m4/<name>/record.json`，内容恰是 `derive.replay_record`：报告的 sha256、执行的那些
     字节的 sha256、每个捕获的 sha256。
  5. `derive.bound_replay(evidence, name)` 是唯一的读取处，取任何事实之前把绑定重新核对一遍（C16）：`m4/<name>/` 里没有拒绝标记；链条上每个文件
     仍是只有一个名字的普通文件；记录属于本次执行，报告的摘要对解析的那些字节本身计算；`m4/builds.json` 现在写的摘要等于记录里的，也等于此刻
     从那个路径上的二进制重新算出的（`derive.measured_now`）。那个路径上什么都没有、`lstat` 只得到 ENOENT 时，只有一种情形成立
     （DC-S5B4-BIN 选项 A）：`cargo-tests.sh` 的 EXIT 顺序是 `teardown --group release`、`verdict --final`、`derive`、`collect`，
     发布根连同其中的二进制在 `derive` 之前已被移除；所以须有本次执行的 `m4/release-root.json`，这个路径在字面上位于这个根之内
     （两者都是绝对路径、都不含 `..`），并且本次执行的 `m4/teardown/record.json` 的 `steps.roots` 恰好列出这个根一次、结果为 `removed`；
     这两个记录也是只有一个名字的普通文件。其余情形都不绑定，各有闭合的原因：那里有文件但摘要不同、是链接或不是普通文件；不在本次执行的发布根之内；
     没有拆除记录或发布根记录，或它们属于别的执行；根的结果是 `refused`、`not_proven`、`error`、`absent` 或没有列出、列出不止一次；ENOENT
     以外的 errno。二进制的身份仍是它的摘要，`m4/builds.json` 的摘要仍须等于记录里的。捕获恰是两半的全部封存文件、就是报告自己的 `sources`，
     每个的摘要重新计算；报告发布的每一行与封存的 `proxy.jsonl`、`driver.jsonl` 逐字节相同（C5），`capture` 按第 4 步的同一规则核对。
     `tui_path.read_run(evidence, name)` 只由它建模型。
  没有绑定、属于先前的执行、别的构建写的、或绑定之后改过一个字节的报告都是 OBSERVATION_INVALID（C12）。不成立的运行也绑定，但记录只有
  闭合的原因（`executable`、`replay_time`、`replay_exit`、`refusal`、`copy`、`proxy`、`driver`）与计数，不复制任何封存文件（C11）；报告
  只在它是这一次启动了的重放写下的、只含诊断的 INVALID 报告时留下。`executable` 也包括二进制或 `m4/builds.json` 是链接；`replay_exit` 也包括二进制没有启动（不是
  程序、没有执行权限，R-1952），这时记录的 `replay_exit` 为 null；`copy` 也包括 `D` 里的封存文件或先前的报告是链接（此时什么都不运行）。
  二进制的身份是它的摘要，不是它的路径（R-3A-2102）：记录里只有 `executable_sha256`，没有路径；绑定之后 `m4/builds.json` 改指另一个
  路径，只要那里的文件有同一个摘要，读取仍通过，因为写出报告的仍是同样的程序字节。
  边界（C17）：R5 的威胁模型不变。同时改写几个文件使其自洽，或在运行进行中替换文件，是伪造，由来源回答，不由这条链回答：QA 从冻结的提交重建，
  对封存文件再跑 `replay`，逐字节比较 `replay.json`；由新会话的 QA 重跑场景。C15–C17 关上的是其余每一条到达发布值的路：只改一个文件、陈旧的、
  换掉的、经链接的，以及代码里绕过绑定的。
  S2-C 在 `measure.py` 里要加的调用，在驱动结束之后、该路径拆除之前：`tui_bind.bind_run(evidence, d, 'tui-<path>-<k>', deadline, say)`；
  推导子句处：`tui_path.read_run(evidence, 'tui-<path>-<k>')`。
  事后复核（A1.7）：从冻结的提交重建，对 `m4/<name>/` 的封存文件再跑 `replay`，比较 `replay.json` 的字节；蜕变检查的种子默认取自 calls 的
  摘要，所以结果相同（`t10s2b_r6c_the_measured_builds_replay_is_bound_and_read` 用同一构建核对过）。
- 封存的模型（r5 M5，R6，C15）：`Model` 只由 `tui_path.read_run` 在 `bound_replay` 成功之后构造（构造函数要私有令牌；绑定不成立时建的模型只有
  原因），并把每个模型内容的 sha256 记下；`derive` 只返回字段，没有哪个 `Source`、夹具或辅助函数能封存一个模型（R-1900）。转换函数只接受封存的模型：
  `type(m) is Model`，且它各字段的值的摘要在记下的之中（修订 9 C20，R-2000）。摘要按值本身的确切类型（`type(v) is …`）与类声明的字段（`dataclasses.fields`）取，
  不经过 `repr`、`str` 或任何可被子类改写的方法：类型确切时 `getattr` 就是 `object.__getattribute__`，后者的写法被测量源码的守卫拒绝（DC-R23c 第 5 条）；`Model` 拒绝子类。替换、重建、改过或冒充的模型都是 OBSERVATION_INVALID。无效的模型是新建的、
  只有原因的对象，从不由有效的模型减去字段得到（C11）。每个字段的来源在 `tui_rules.TRACE` 中按 C9 的类别声明：R，重放的代码重新写出的行；D，生命期行（它的 `line` 记录与实时日志两处相同）或绑定的记录与
  它指的文件；没有 V 类字段。两个方向都有测试：改一个字段只能改变声明了它的模型字段，声明了的来源都能改变它。

  | 模型字段 | 类别 | 值取自 | 由这些行选出或命名 |
  | --- | --- | --- | --- |
  | `Source.replay_sha256` | D | `record:replay_sha256` | — |
  | `Source.executable_sha256` | D | `record:executable_sha256` | — |
  | `Source.captures` | D | `record:captures` | — |
  | `Model.driver` | D | `driver:begin.pid`、`driver:begin.start_time` | — |
  | `Model.tui` | R | `driver:registered.pid`、`driver:registered.start_time` | — |
  | `Model.proxy` | D | `driver:proxy.pid`、`driver:proxy.start_time` | — |
  | `Model.boot` | D | `driver:begin.boot_id`、`driver:begin.time_ns` | — |
  | `Model.peers` | D | `proxy:accept.peer` | — |
  | `Attach.start` | R | `driver:attach.mono_ns` | — |
  | `Attach.first_screen` | R | `driver:frame.mono_ns` | `driver:outcome.of` |
  | `Attach.first_screen_read` | R | `driver:out.read_ns` | `driver:outcome.of` |
  | `Attach.stable` | R | `driver:settle.stable_mono_ns` | `driver:settle.of` |
  | `Attach.child_pid` | R | `driver:child.pid` | — |
  | `Attach.head_seq` | R | `proxy:body_end.watermark` | `proxy:request.method`、`proxy:request.path`、`proxy:request.mono_ns`、`proxy:response.status`、`driver:attach.mono_ns`、`driver:settle.stable_mono_ns`、`proxy:accept.peer`、`driver:registered.pid` |
  | `Request.conn` | D | `proxy:accept.seq` | — |
  | `Request.seq` | R | `proxy:request.seq` | — |
  | `Request.kind` | R | `proxy:request.method`、`proxy:request.path` | — |
  | `Request.method` | R | `proxy:request.method` | — |
  | `Request.path` | R | `proxy:request.path` | — |
  | `Request.run` | R | `proxy:request.path`、`proxy:request.query` | `proxy:request.method` |
  | `Request.after` | R | `proxy:request.query` | `proxy:request.method`、`proxy:request.path` |
  | `Request.start` | R | `proxy:request.mono_ns` | — |
  | `Request.head` | R | `proxy:response.mono_ns` | — |
  | `Request.status` | R | `proxy:response.status` | — |
  | `Request.end` | R | `proxy:body_end.mono_ns`、`proxy:client_close.mono_ns`、`proxy:client_shut.mono_ns`、`proxy:relay_end.mono_ns` | — |
  | `Request.ended_by` | R | `proxy:body_end.seq`、`proxy:client_close.seq`、`proxy:client_shut.seq`、`proxy:relay_end.seq` | `proxy:stop.seq` |
  | `Request.bytes` | R | `proxy:body.offset` | — |
  | `Request.limit` | R | `proxy:request.query` | `proxy:request.method`、`proxy:request.path` |
  | `Request.items` | R | `proxy:body_end.items` | — |
  | `Request.watermark` | R | `proxy:body_end.watermark` | — |
  | `Request.range` | R | `proxy:request_head.range` | — |
  | `Request.command` | R | `proxy:command.name`、`proxy:command.command_id` | — |
  | `Request.upload_done` | R | `proxy:host_write.mono_ns` | `proxy:host_write.offset`、`proxy:request_head.length` |
  | `Request.peer` | D | `proxy:accept.peer` | — |
  | `Event.request` | R | `proxy:request.seq` | `proxy:event.of` |
  | `Event.seq` | R | `proxy:event.id` | `proxy:event.event_seq` |
  | `Event.text_bytes` | R | `proxy:event.text_bytes` | — |
  | `Event.at` | R | `proxy:event.mono_ns` | — |
  | `Event.since` | R | `proxy:body.mono_ns`、`proxy:request.mono_ns` | — |
  | `Event.by` | R | `proxy:body.mono_ns` | — |
  | `Event.run` | R | `proxy:event.run` | — |
  | `Event.attempt` | R | `proxy:event.attempt` | — |
  | `Event.kind` | R | `proxy:event.event` | — |
  | `Event.native` | R | `proxy:event.native` | — |
  | `Event.boundary` | R | `proxy:event.boundary` | — |
  | `Event.marker` | R | `proxy:event.marker` | — |
  | `Event.data_bytes` | R | `proxy:event.data_bytes` | — |
  | `Event.data_sha256` | R | `proxy:event.data_sha256` | — |
  | `Model.sent` | R | `driver:phase.size` | `driver:input.seq`、`driver:phase.seq`、`driver:input.key` |
  | `Sample.size`、`Sample.id` | R | `driver:phase.size` | `driver:input.seq`、`driver:input.single_line`、`driver:phase.seq`、`driver:outcome.status`、`driver:check.ok`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.start` | R | `driver:input.mono_ns` | `driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.visible` | R | `driver:frame.mono_ns` | `driver:outcome.of`、`driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.read` | R | `driver:out.read_ns` | `driver:outcome.of`、`driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.frame_index` | R | `driver:frame.seq` | `driver:outcome.of`、`driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.input` | R | `driver:input.key` | `driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sample.expected` | R | `driver:input.expected` | `driver:outcome.status`、`driver:check.ok`、`driver:input.single_line`、`driver:plan.bound_ns`、`driver:input.key` |
  | `Sight.size` | R | `driver:phase.size` | — |
  | `Sight.view` | R | `driver:sight.view` | — |
  | `Sight.via` | R | `driver:sight.via` | — |
  | `Sight.name` | R | `driver:sight.name` | `driver:sight.what` |
  | `Sight.action` | R | `driver:input.mono_ns` | `driver:input.key` |
  | `Sight.frame` | R | `driver:frame.mono_ns` | `driver:sight.of` |
  | `Sight.row` | R | `driver:sight.row` | — |
  | `Sight.text` | R | `driver:sight.text` | — |
  | `Sight.block` | R | `driver:sight.block` | — |
  | `Sight.offset` | R | `driver:sight.grapheme_offset` | — |
  | `Sight.event` | R | `driver:sight.event_seq` | `driver:frame.event_seq` |
  | `Shown.size` | R | `driver:frame.size` | — |
  | `Shown.frame` | R | `driver:frame.mono_ns` | — |
  | `Shown.read` | R | `driver:out.read_ns` | — |
  | `Shown.event` | R | `driver:frame.event_seq` | — |
  | `Model.paced` | R | `driver:phase.size`、`driver:input.mono_ns`、`driver:frame.mono_ns` | `driver:input.key`、`driver:outcome.of` |
  | `Detach.exit` | D | `driver:tui_exit.mono_ns` | — |
  | `Detach.enter` | R | `driver:enter.mono_ns` | — |
  | `Detach.entered` | R | `driver:entered.mono_ns` | — |
  | `Detach.choice` | R | `driver:enter.choice` | — |
  | `Detach.poll` | R | `driver:enter.poll` | — |
  | `Detach.restore` | R | `driver:restore.mono_ns`、`driver:out.mono_ns` | — |
  | `Detach.left` | R | `driver:left.mono_ns` | — |
  | `Detach.code` | R | `driver:left.exit` | — |
  | `Detach.signal` | R | `driver:left.signal` | — |

- 精简的 R4（R4，A1.9；`tui_rules.R4`）：重放段之外的行（`schema.rs` `LINES` 的 D 类，以及没有放行的驱动的 `stop`、`hangup`）由生产者的主线程写，
  重放把它们的字节绑定到记录，但不重新执行写它们的次序。这张表就是它们必须满足的一切，每行是一个具名的拒绝（`R4 <名>: …`）；段内的
  事不在这里重说。脱离的 `enter`、`entered`、`restore`、`left`（S3-A R4）也在段内。

  | R4 行（拒绝名） | 生命期行 | 必须成立 |
  | --- | --- | --- |
  | `proxy.stop` | `proxy:stop` | 代理恰看到一次停止 |
  | `proxy.accept` | `proxy:accept` | 每个连接都在停止之前接受 |
  | `proxy.relay` | `proxy:accept` | 每个接受的连接先 `connect`（或 `connect_failed`），最后一行是恰一次的 `relay_end` |
  | `proxy.stop_bound` | `proxy:stop`、`proxy:relay_end` | 每个 relay 都在停止之后 5 s 内结束；代理以 0 退出也不例外（C18） |
  | `proxy.swap_back` | `proxy:swap_back` | 套接字名恰换回一次且成功，在停止与每个 relay 的最后一行之后（B8） |
  | `proxy.exit` | `proxy:exit` | 代理退出 0 |
  | `driver.start` | `driver:begin`、`driver:plan`、`driver:proxy` | 驱动依次写 `begin`、`plan`、`proxy`，各一次 |
  | `driver.ready_bound` | `driver:plan`、`driver:proxy` | 代理在 `plan` 之后 30 s 内就绪（C18） |
  | `driver.stop` | `driver:stop` | 驱动没有在计划结束之前停止（没有 `stop` 行） |
  | `driver.release` | `driver:release` | 编排者的放行恰一次，紧跟代理就绪（没有放行的驱动只有生命期行） |
  | `driver.release_bound` | `driver:proxy`、`driver:release` | 放行在代理就绪之后 600 s 内到达（C18） |
  | `driver.registered` | `driver:child`、`driver:tui`、`driver:registered` | 编排者登记的 TUI 是驱动发布的那个（R-509），也是它生成的子进程（R-503） |
  | `driver.hangup` | `driver:hangup` | 恰一次挂断结束重放段，其后只有各个退出 |
  | `driver.tui_exit` | `driver:tui_exit` | TUI 恰结束一次，在挂断之后，退出码与信号恰有其一 |
  | `driver.tui_exit_bound` | `driver:hangup`、`driver:tui_exit` | TUI 在挂断之后 10 s 内自己结束，没有被杀（C18） |
  | `driver.proxy_exit` | `driver:proxy_exit` | 代理恰结束一次，在 TUI 之后，因停止而退出 0 |
  | `driver.proxy_exit_bound` | `driver:tui_exit`、`driver:proxy_exit` | 代理（含它的写出，B8）在 TUI 之后 60 s 内结束（C18） |
  | `driver.exit` | `driver:exit` | 驱动退出 0，紧跟代理的退出 |
  | `run.capture` | `proxy:begin`、`driver:begin` | 两个生产者都记录了调用：`capture` 为 `on`（B7；扰动对照的 `off` 一臂从不是验收证据） |
  | `run.boot` | `proxy:begin`、`driver:begin` | 两份日志同一 boot_id 与时间命名空间 |
  | `run.proxy` | `proxy:begin`、`driver:proxy` | 代理日志是驱动启动的那个代理写的（pid、start_time） |
  | `run.window` | `proxy:begin`、`proxy:accept`、`proxy:exit`、`driver:begin`、`driver:proxy`、`driver:proxy_exit` | 代理日志在驱动的 `begin` 与它看到代理退出之间，且代理在驱动写它就绪之前已开始，连接都不早于 `attach`（生成 TUI 的前一行）；有 `enter` 行的运行（八个 TUI 共用一个代理）里，别的 TUI 的连接可以更早 |
  | `run.stop_order` | `driver:hangup`、`driver:tui_exit`、`proxy:stop`、`proxy:swap_back`、`proxy:exit`、`driver:proxy_exit` | 两份日志合起来的停止次序（B8，修订 9 C22，R-2051）：挂断 `tui.rs:1329`，TUI 结束 `tui.rs:1729`，代理看到停止 `proxy.rs:329`，换回套接字名 `proxy.rs:344`，代理的退出行 `proxy.rs:363`，驱动收回代理 `tui.rs:1722`；每一步的戳不早于前一步，相等也接受 |
  | `run.identity` | `driver:begin`、`driver:proxy` | 驱动、它的 TUI、它的代理是三个进程 |

  时限（C18，C13.3；`tui_rules.BOUNDS`）。生产者对自己生命期每一步的时限各有一行 R4；从该步之前的那一行起算，而生产者的时钟在写完那一行之后才
  起动，所以恰在时限边上的一轮可能被生产者接受而在这里被拒绝（更严，只会使一轮无效），从不相反。`proxy.rs`、`tui.rs`（测试之外）里每一处
  时限、等待与周期都在下表，或归于一行 R4，或写明为什么没有：

  | 生产者的时限（文件:行） | R4 行，或为什么没有 |
  | --- | --- |
  | `proxy.rs:104`、`proxy.rs:332` | `proxy.stop_bound`：relay 的回收期限 5 s |
  | `tui.rs:1681` | `driver.ready_bound`：等代理就绪 30 s |
  | `tui.rs:1636` | `driver.release_bound`：等放行 600 s |
  | `tui.rs:1728` | `driver.tui_exit_bound`：等 TUI 结束 10 s，过时即杀 |
  | `tui.rs:1743` | `driver.proxy_exit_bound`：等代理结束 60 s，过时即杀；`driver.proxy_exit` 另外拒绝被杀的 |
  | `tui.rs:1784` | `driver.tui_exit_bound`、`driver.proxy_exit_bound`：`end_child` 由上两行的秒数算期限 |
  | `tui.rs:882` | 无：等登记 60 s，在重放段内，它的每次调用与时钟值都被重新执行；过时的运行写 `stop`，由 `driver.stop` 拒绝 |
  | `tui.rs:1051` | 无：段内一次接收的等待上限 50 ms，被重新执行 |
  | `tui.rs:1135` | 无：每次等屏幕安静的上限 5 s（挂接、输入、尺寸末尾），段内，被重新执行；结局写在 `settle` 行 |
  | `tui.rs:1185`、`tui.rs:1192` | 无：等编排者的保持与解除文件，10 s 与保持时长加 10 s，段内，被重新执行；过时的运行同样写 `stop` |
  | `tui.rs:1504`、`tui.rs:1505`、`tui.rs:1506` | 无：计划的选项（每输入的界、安静期、首屏期限）的默认值，不是生命期时限；计划已封存，用到它们的段被重新执行 |
  | `tui.rs:306`、`tui.rs:1700`、`tui.rs:1790` | 无：等待循环的 10 ms 周期，期限由所在的循环给出 |
  | `proxy.rs:305` | 无：接受循环 20 ms 的轮询周期，停止之后最多多等一个周期，不是期限 |
  | `proxy.rs:336` | 无：回收 relay 的 5 ms 周期，期限在 `proxy.rs:332` |
  | `proxy.rs:1105` | 无：连接 host 的重试间隔 20 ms，relay 段内，被重新执行 |

  没有时限的步骤：换回名字（`swap_back`）与两个生产者的写出，代理的写出由驱动的 `driver.proxy_exit_bound` 管住。

- 有效性（R5，A1.9）。观测有效当且仅当：原始不变量成立（A1.2）；每段重放消费全部记录且无分歧；实时日志等于重放日志；蜕变与已知答案的检查
  通过（A1.3）；R4 接受生命期；报告经 A1.7 绑定。
  - 保证：转换函数报告的每个数都是生产者自己的代码在记录的输入与时钟值上的输出，来自被测的那个构建。
  - 受信并受测：`Env` 如实记录（结构测试、单元测试、真实捕获）；解析器（已知答案、蜕变检查）。
  - 不核对：段内没有（控制流被重新执行）；段外是 R4 各行之外的一切。伪造由来源回答：身份、摘要、被测的构建、重跑场景的 QA，不由这张表回答。
  - 未核对的次序只有三种：代理的各 relay 线程与主线程之间谁先拿到写日志的锁（只决定不同连接的行怎样交错）；驱动主线程与读线程之间收发因果
    （B5 a）以外的先后；主线程在段外、R4 之外的步骤。一个字段只取自它自己的行、经 `of` 指到的行或按 `mono_ns` 比较选出的行，而每行的戳在写它
    的那把锁里由写它的线程取，所以：

    | 转换函数的输出 | 模型字段 | 为什么未核对的次序改变不了它 |
    | --- | --- | --- |
    | `attach_window.start_mono_ns`、`cache_facts.attach.start_mono_ns` | `Attach.start` | `attach` 行是驱动主线程在生成 TUI 之前写的，该线程的次序被重放重新执行；代理的任何次序都不进入它 |
    | `attach_window.first_screen_mono_ns` | `Attach.first_screen` | 是附着的 `seen` 经 `of` 指的那个 `frame` 行自己的戳（B1）；哪个帧先满足谓词由重放的 Screen 按记录的块重算，读线程与主线程的先后由 B5 a 与 `recv` 记录定住 |
    | `attach_window.stable_mono_ns`、`cache_facts.attach.stable_mono_ns` | `Attach.stable` | 是附着的 `settle` 行自己的字段，重放算出同一个值（安静窗口前最后一条 `out` 的戳）；安静由记录的 `recv` 超时决定，不由行的相邻关系推出 |
    | `attach_window.head_seq`、`cache_facts.attach.head_seq` | `Attach.head_seq` | 窗口 [attach, 稳定] 内开始的第一个 200 getRun 的 `body_end.watermark`；窗口与先后只比较 `mono_ns`，两个 getRun 的先后就是它们 `request` 行取戳的先后，没有另一种次序给出同样的戳 |
    | `cache_facts.requests.kind` | `Request.kind` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变方法与路径；种类只由这两个字段算出 |
    | `cache_facts.requests.path` | `Request.path` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变路径 |
    | `cache_facts.requests.start_mono_ns` | `Request.start` | `request` 行在转发该次读的字节之前由该 relay 写（O6），戳在写行的那把锁里取；段内次序被重新执行，别的线程只能让它的 seq 不同 |
    | `cache_facts.requests.headers_mono_ns` | `Request.head` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变响应头转发完的戳 |
    | `cache_facts.requests.end_mono_ns` | `Request.end` | P4：该连接自己的行里最早的结束；候选都是同一个 relay 写的，次序被重新执行。全局 `stop` 只影响 `ended_by` 的名字，不影响这个时刻 |
    | `cache_facts.requests.ended_by` | `Request.ended_by` | 结束行的种类由该 relay 决定；`proxy_stop` 与 `relay_end` 之分取自 `relay_end` 是否在主线程的 `stop` 行之后，而 `stop` 行写在 relay 能看到标志之前，所以被停止的 relay 总是 `proxy_stop`；恰在两者之间自行结束的也叫 `proxy_stop`，时刻不变，没有判定读这个名字 |
    | `cache_facts.requests.bytes` | `Request.bytes` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变最后的正文偏移；已结束的响应还须等于 `decoded_bytes`（B4 iv） |
    | `cache_facts.requests.limit` | `Request.limit` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变查询；没有 `limit` 时是路由的默认值 |
    | `cache_facts.requests.items` | `Request.items` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变正文末尾数出的 `items` |
    | `cache_facts.requests.range` | `Request.range` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变请求头的 Range |
    | `cache_facts.requests.status` | `Request.status` | 同一连接自己的 relay 写的行，经 `of` 指到该请求；段内次序由重放重新执行，别的连接的行怎样交错只改变 seq，不改变响应的状态 |
    | `cache_facts.sse_frames.seq` | `Event.seq` | 该流自己的 relay 写的 `event` 行的 `id`；一条流内的次序被重新执行且 `id` 须递增，流与流之间的交错不改变任何一行 |
    | `cache_facts.sse_frames.body_bytes` | `Event.text_bytes` | 同一 `event` 行的文字字节，由重放的解析器从捕获的字节算出 |
    | `cache_verdict.cache_clause` | `cache_facts()` | `tui_judge.cache_clause` 对上面各字段的纯函数，只比较其中的时刻与数值，从不读行的位置 |
    | `command_facts.commands.name`、`command_facts.commands.command_id`、`command_facts.by_id.name`、`command_facts.by_id.command_id` | `Request.command`、`Request.start`、`Request.seq` | `command` 行由读完正文的那个 relay 写，内容由重放的解析器算出；排列按请求的开始时刻（同一时刻按 seq），锁内取戳，所以 seq 的次序就是时刻的次序 |
    | `command_facts.attempts.name`、`command_facts.by_id.attempts.name` | `Request.command`、`Request.start`、`Request.seq` | 同上：该请求自己的 `command` 行；归组只按 `command_id` |
    | `command_facts.attempts.command_id`、`command_facts.by_id.attempts.command_id` | `Request.command`、`Request.start`、`Request.seq` | 同上：该请求自己的 `command` 行 |
    | `command_facts.attempts.start_mono_ns`、`command_facts.by_id.attempts.start_mono_ns` | `Request.start`、`Request.command`、`Request.seq` | 该请求的 `request` 行，同 `cache_facts.requests.start_mono_ns` |
    | `command_facts.attempts.response_mono_ns`、`command_facts.by_id.attempts.response_mono_ns` | `Request.head`、`Request.command`、`Request.start`、`Request.seq` | 该请求的 `response` 行，同 `cache_facts.requests.headers_mono_ns`；没有就是 null |
    | `command_facts.attempts.end_mono_ns`、`command_facts.by_id.attempts.end_mono_ns` | `Request.end`、`Request.command`、`Request.start`、`Request.seq` | P4 的结束，同 `cache_facts.requests.end_mono_ns` |
    | `command_facts.attempts.status`、`command_facts.by_id.attempts.status` | `Request.status`、`Request.command`、`Request.start`、`Request.seq` | 该请求的 `response` 行 |
    | `command_facts.attempts.ended_by`、`command_facts.by_id.attempts.ended_by` | `Request.ended_by`、`Request.command`、`Request.start`、`Request.seq` | 同 `cache_facts.requests.ended_by` |
    | `command_facts.attempts.upload_done_mono_ns`、`command_facts.by_id.attempts.upload_done_mono_ns` | `Request.upload_done`、`Request.command`、`Request.start`、`Request.seq` | 该 relay 的第一条偏移不小于请求末字节的 `host_write`；偏移由重放的写累计，与结束谁先谁后都照实记录，从不当作结束 |
    | `detach_sample.tui.pid`、`detach_sample.tui.start_time` | `Model.tui` | 段内的 `registered` 行，R4 `driver.registered` 把它绑到发布的 TUI 与生成的子进程 |
    | `detach_sample.id` | `Model.boot`、`Model.tui` | 驱动 `begin` 行的 boot 与 `registered` 行的 TUI，由 R4 的 `driver.start`、`run.boot`、`driver.registered` 核对；一行之内没有次序 |
    | `detach_sample.choice` | `Detach.choice` | `enter` 行自己的字段：写入之前从它所指的帧读出，重放从同样的屏幕重新算出 |
    | `detach_sample.poll` | `Detach.poll` | `enter` 行自己的字段：锁轮询从 FIFO 给这个 TUI 的那一次，收到的字节在记录流里；判定再到锁轮询的日志里核对它 |
    | `detach_sample.enter_mono_ns` | `Detach.enter` | `enter` 行自己的戳，写入之前取；段内次序由重放重新执行，推导再要求它指向最后一个完整帧 |
    | `detach_sample.entered_mono_ns` | `Detach.entered` | `entered` 行自己的戳，写入之后取；它与 `enter` 之间没有别的行 |
    | `detach_sample.exit_mono_ns` | `Detach.left` | `left` 行自己的戳：看到子进程自己的结束之后写，所以只会晚；`tui_exit` 须说同一个结束 |
    | `detach_sample.restore_mono_ns` | `Detach.restore` | `restore` 行与最后一个 `out` 行的戳中较晚者：同一个读线程的字节按到达次序解析，次序被重新执行 |
    | `detach_sample.exit` | `Detach.code` | `left` 行自己的字段，`tui_exit` 须与它相同 |
    | `detach_sample.signal` | `Detach.signal` | `left` 行自己的字段，`tui_exit` 须与它相同 |
    | `detach_sample.commands` | `Request.command`、`Request.start`、`Request.seq`、`Request.peer`、`Model.tui` | 这个 TUI 自己的连接（`accept.peer`）发出的命令，按开始时刻与 seq 排；连接之间怎样交错只改变次序，不改变有没有命令 |
    | `detach_verdict.detach_clause` | `detach_sample()`、`Model.driver`、`Model.tui`、`Model.proxy`、`Model.boot`、`Model.peers`、`Source.captures` | `tui_judge.detach_clause` 对八个样本、本轮身份与块的证据的纯函数；八个模型共用一个代理的日志，每个只取自己 TUI 的连接，别的 TUI 的行怎样交错不改变它 |
    | `input_samples.samples.size` | `Sample.size` | 输入所属的 `phase` 行，经 `of`；计划与阶段的次序被重新执行 |
    | `input_samples.sent` | `Model.sent` | 同 `input_samples.samples.id`，不论是否确认 |
    | `input_samples.samples.id` | `Sample.id` | 阶段内 `input` 行的序数；`input` 行只由主线程写，次序被重新执行；别的线程写不出这种行 |
    | `input_samples.samples.start_mono_ns` | `Sample.start` | `input` 行的戳，在 `write()`（或 TIOCSWINSZ）之前由主线程取；二者的次序被重新执行，所以它从不晚于写入 |
    | `input_samples.samples.visible_mono_ns` | `Sample.visible` | 使该输入的谓词首次成立的 `frame` 行自己的戳（B1），经 `outcome` 的 `of`；读线程何时交块只会让戳变晚，从不变早，变晚的部分就在被测的时延里 |
    | `input_samples.samples.latency_ns` | `Sample.start`、`Sample.visible` | 上两个戳之差，没有别的来源 |
    | `input_samples.samples.read_mono_ns` | `Sample.read` | 该帧所在块的 `out.read_ns`：读线程在 `read()` 返回后取、随块交给主线程，重放从 `send` 与 `recv` 记录算出同一个值；只作诊断 |
    | `input_samples.samples.frame_index` | `Sample.frame_index` | 主线程写的 `frame` 行的序数；只有这一个线程写这种行，次序被重新执行 |
    | `input_samples.samples.input` | `Sample.input` | `input` 行的键，取自封存的计划 |
    | `input_samples.samples.expected` | `Sample.expected` | `input` 行的期望行，由重放的 Draft 从计划算出 |
    | `input_samples.samples.timer`、`input_samples.samples.start_reader`、`input_samples.timer` | `Model.driver` | 驱动 `begin` 行的身份（R4 `driver.start`、`run.identity`）；整轮一个值 |
    | `input_samples.samples.kind`、`input_samples.samples.clock` | — | 常量（`input`、`outer_pty`），不取自任何行 |
    | `input_samples.renderer` | `Model.tui` | 登记的 TUI，同 `detach_sample.tui` |
    | `marker_facts.reaches.marker` | `Sight.name` | `sight` 行的 `name`；主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `marker_facts.reaches.view` | `Sight.view`、`Sight.name` | 脚本此刻所在的视图，主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `marker_facts.reaches.via` | `Sight.via`、`Sight.name` | 到达方式，推导核对它与引出它的键相符；主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `marker_facts.reaches.size` | `Sight.size`、`Sight.name` | 引出它的输入所属的 `phase` 行；阶段的次序被重新执行 |
    | `marker_facts.reaches.action_mono_ns` | `Sight.action`、`Sight.name` | 该帧之前最后一个 `input` 行的戳，写入之前由主线程取；推导拒绝早于它的帧 |
    | `marker_facts.reaches.frame_mono_ns` | `Sight.frame`、`Sight.name` | `of` 指的 `frame` 行自己的戳（B1）；读线程何时交块只会让它变晚 |
    | `marker_facts.reaches.row` | `Sight.row`、`Sight.name` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `marker_facts.reaches.text` | `Sight.text`、`Sight.name` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `anchor_facts.round_trips.view` | `Sight.via`、`Sight.view`、`Sight.size` | 往返的两个 `sight` 行按日志次序成对，只由主线程写，次序被重新执行；两行须同一视图与尺寸 |
    | `anchor_facts.round_trips.before.block`、`anchor_facts.round_trips.after.block`、`anchor_facts.edits.before.block`、`anchor_facts.edits.after.block` | `Sight.block`、`Sight.via`、`Sight.view`、`Sight.size` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `anchor_facts.round_trips.before.grapheme_offset`、`anchor_facts.round_trips.after.grapheme_offset`、`anchor_facts.edits.before.grapheme_offset`、`anchor_facts.edits.after.grapheme_offset` | `Sight.offset`、`Sight.via`、`Sight.view`、`Sight.size` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `anchor_facts.round_trips.before.text`、`anchor_facts.round_trips.after.text`、`anchor_facts.edits.before.text`、`anchor_facts.edits.after.text` | `Sight.text`、`Sight.via`、`Sight.view`、`Sight.size` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `anchor_facts.round_trips.before.row`、`anchor_facts.round_trips.after.row`、`anchor_facts.edits.before.row`、`anchor_facts.edits.after.row` | `Sight.row`、`Sight.via`、`Sight.view`、`Sight.size` | 主线程写的 `sight` 行自己的字段：这一帧屏幕的内容由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `anchor_facts.edits.events_drawn` | `Event.seq`、`Sight.event`、`Sight.via`、`Sight.view`、`Sight.size` | 代理转发过的事件中，序号大于编辑前一帧的 `event_seq`、不大于后一帧的个数；两端都由重放的 Screen 从捕获的字节重算；不比较时刻，也不跨线程比较日志的 seq |
    | `event_facts.head` | `Attach.head_seq` | 同 `attach_window.head_seq` |
    | `event_facts.events.seq` | `Event.seq` | `event` 行的 `id`，与它数据里的 `event_seq` 相等才收；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.run` | `Event.run` | 事件数据自己的 `run_id`（没有则 null）；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.attempt` | `Event.attempt` | 事件数据自己的 `attempt_id`（没有则 null）；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.event` | `Event.kind` | 事件数据自己的 `kind`（没有则 null）；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.native` | `Event.native` | 事件数据自己的 `payload.native_item_id`（没有则 null）；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.boundary` | `Event.boundary` | 从代理重放的同一条 data 重算，沿用连接内的事件顺序 |
    | `event_facts.events.marker` | `Event.marker` | 事件数据自己的 公开文字开头的 `m4s:k:emit`（没有则 null）；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.since_mono_ns` | `Event.since` | 完成它的那次写出之前一条 `body` 行（或 `request` 行）的戳；同一 relay 线程写，跨线程只比较时刻（E7） |
    | `event_facts.events.by_mono_ns` | `Event.by` | 完成它的那条 `body` 行的戳；同一 relay 线程写，跨线程只比较时刻（E7） |
    | `event_facts.events.bytes` | `Event.data_bytes` | `data` 行自己的长度；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.events.sha256` | `Event.data_sha256` | `data` 行自己的 SHA-256；由重放的代理从捕获的字节重算；一个连接的事件只由它的 relay 线程按流的次序写，次序被重新执行 |
    | `event_facts.asked.kind` | `Request.kind` | 每个 getRun 与事件流请求；由重放的代理从捕获的请求字节重算 |
    | `event_facts.asked.run` | `Request.run`、`Request.kind` | getRun 路径里的 Run，或事件流查询里的 `run_id`；由重放的代理从捕获的请求字节重算 |
    | `event_facts.asked.after` | `Request.after`、`Request.kind` | 事件流查询里的 `after`（没有则 null）；由重放的代理从捕获的请求字节重算 |
    | `event_facts.asked.delivered` | `Event.request`、`Request.seq`、`Request.kind` | 这个请求的回答里有没有事件（`event` 行经 `of` 指到它）；由重放的代理从捕获的字节重算 |
    | `event_facts.frames.size` | `Shown.size` | 主线程写的 `frame` 行：由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `event_facts.frames.mono_ns` | `Shown.frame` | 该行自己的戳，解析之后取；主线程写的 `frame` 行：由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `event_facts.frames.read_mono_ns` | `Shown.read` | 该帧所在块的 `out.read_ns`，同 `input_samples.samples.read_mono_ns`；只作诊断，也用来拒绝早于转发的帧 |
    | `event_facts.frames.event_seq` | `Shown.event` | 状态栏字段里的 #S，字段不完整则 null；主线程写的 `frame` 行：由重放的 Screen 从捕获的字节重算，次序被重新执行；没有别的线程写这种行 |
    | `event_facts.timer` | `Model.driver` | 同 `input_samples.timer` |
    | `event_facts.renderer` | `Model.tui` | 登记的 TUI，同 `detach_sample.tui` |
    | `event_facts.proxy.pid`、`event_facts.proxy.start_time` | `Model.proxy` | 代理 `begin` 行的身份（R4 `proxy.start`、`run.proxy`）；整轮一个值 |
    | `event_facts.clock.boot_id`、`event_facts.clock.time_ns` | `Model.boot` | 两份日志的 `begin` 行共有的启动标识与时间命名空间（R4 `run.boot`）；整轮一个值 |
    | `pace_facts.sizes.size` | `Model.paced` | `phase` 行；`input` 行只由主线程写，次序被重新执行 |
    | `pace_facts.sizes.inputs` | `Model.paced` | 该尺寸的定时 `input` 行数，不论看到没有；`input` 行只由主线程写，次序被重新执行 |
    | `pace_facts.sizes.late_ns` | `Model.paced` | 每个定时 `input` 行自己的戳减去它的时隙；时隙只由第一个定时输入的戳与步长算出；`input` 行只由主线程写，次序被重新执行 |
    | `pace_facts.sizes.span_ns` | `Model.paced` | 首末两个定时 `input` 行的戳之差；`input` 行只由主线程写，次序被重新执行 |
    | `pace_facts.sizes.events` | `Model.paced`、`Event.at` | 戳落在首末两个定时输入之间的已转发事件数；跨线程只比较时刻 |
    | `pace_facts.sizes.before_mono_ns` | `Model.paced`、`Event.by` | 第一个定时输入的开始之时或之前，最后一次转发所写 `body` 行的戳（写在这一行之前）；没有则 null；跨线程只比较时刻 |
    | `pace_facts.sizes.after_mono_ns` | `Model.paced`、`Event.since`、`Event.by` | 按 (`by`, `since`) 的次序，能证明在最后一个定时输入的答复（它的 `outcome` 所指帧的戳；超时则是它自己的开始）之时或之后写出的第一次转发：它前一条 `body` 行的戳；没有则 null；跨线程只比较时刻 |
    | `pace_facts.sizes.max_gap_ns` | `Model.paced`、`Event.since`、`Event.by` | 从上两行的前一次转发到后一次，相邻两次写出相隔的上界的最大值：后一次的 `by` 减前一次的 `since`；缺一端则 null；代理只有一个写日志的次序，差值不跨时钟 |
    | `input_verdict.terminal_p95` | `input_samples()` | `judge.terminal_p95` 对上面各字段的纯函数；p95 只看时延的多重集，与样本的次序无关 |

- 变异（A1.9，第 7 项）：`tests/bundle/test_m4measure_bound.py` 的扫掠改报告的每个字段（绑定之前、绑定之后）与记录文件的每个字段（数 ±1、
  字符串首尾各改一字节、布尔取反、null 换成 0）：每次编辑都被拒绝，或每个转换函数的输出逐字节不变。只有两处允许不变：绑定之前的蜕变检查
  事实（种子与各连接的计数，没有转换函数读它；绑定之后由报告的摘要管住）与记录文件的 `at`（没有读者的时钟注记）。同一扫掠在
  `m4measure_tui.rs` 里跑在一次真实运行（真实的 host、TUI、驱动与代理）上：`t10s2b_r6c_every_field_of_a_real_runs_report_and_record_is_held`。
- 扰动对照（历史规程和结果，现行规程见下文 DC-B7-RATE；A1.8，B7；`tui_perturb.py`）：`m4_measure tui --no-capture`（驱动把它交给自己的代理）是对照的 `off` 一臂：每个调用照做，不记录
  调用与字节，只留两份实时日志（写出前同样证明没有令牌）；`begin` 行与两个就绪文件写 `capture: off`，`token-verdict.json` 写
  `recorded: false`；重放与绑定都是 INVALID，R4 的 `run.capture` 使每个转换函数拒绝它作验收证据。次序 ABABAB，三对；每臂是 AC-015-05 的输入
  场景（80x24 与 180x40，各至少 1000 个输入）；两臂由同一段代码从实时日志取数（`on` 一臂的 p95 还须等于它的转换函数给出的）。界：输入 p95
  之差（不论正负）≤ 10 ms，输入速率下降 ≤ 5%；它们核对的是工具，不是产品门槛，出界即停下报告，不重跑。输入速率 = 该尺寸的输入数 ÷
  （最后一个样本的 `visible` − 第一个样本的 `start`）（每秒；要求每个输入都已确认）；下降是（`off` 的速率 − `on` 的速率）÷ `off` 的速率，逐对、
  逐尺寸比较，从不合并（`tui_perturb.facts`、`verdict`）。测试
  `t10s2b_r6c_b7_the_capture_is_within_its_perturbation_bounds`（`--ignored`，release 构建，单独一次）。
  唯一一次正式运行（2026-12-16，release，三对，每个尺寸 1006 或 1011 个输入）的判定是 OUTSIDE：输入 p95 之差最大 0.16 ms，都在界内；六个速率
  中第 2 对的 80x24 下降 11.0%，出界，其余五个在界内。按规程停下，没有重跑，也没有改界。
  主控裁定（T10S2B-R-1950、R-1956）：**B7 尚未满足**。这次运行记为 OUTSIDE，并且就归因而言无效（INVALID）：它运行时，同一台机器上
  同时运行着我们自己的一次 bundle，所以出界不能归于记录本身，这次运行也不能当作“记录不扰动测量”的证据。由 S2-C 在安静的机器上重跑；界不变。
  限度：没有事件负载（它由 S2-C 提供；事件 p95、合并窗口与翻页场景由 S2-C、S3、S4 各按同一规程测）；`off` 一臂仍会构造记录的文字再丢弃，
  所以对照量到的是加锁、保存、证明与写出的代价，不含格式化。
- 测试：`tests/bundle/test_m4measure_bound.py`（绑定的每一环、INVALID 记录、扫掠）、`test_m4measure_rebound.py`（修订 8：唯一的构造处，读取时与绑定时
  的链接、标记、摘要与逐字节核对，执行的字节，生产者的时限；修订 9：冒充的模型、二进制的名字表（绑定时与读取时）、停止次序的每一步、没有启动的重放、
  被改过的断言自己的守护行）、`test_m4measure_captured.py`（一次真实运行的封存文件与
  重放报告，压缩内嵌、由各文件的 sha256 管住：A1.2、绑定、R4、模型与转换函数，A1.7 的夹具）、`test_m4measure_model.py`（封存、只读固定名字的转换函数、
  `TRACE` 与 `OUTPUTS`、R4 每行的正反例与逐行消融、本节三张表与数据一致）、`test_m4measure_perturb.py`（对照的算术与界）；
  `m4measure_driver.rs` 的 `t10s2b_r6c_*`（真实重放的绑定；`--no-capture` 的三个测试：
  `t10s2b_r6c_no_capture_keeps_the_live_journals_alone_and_is_no_observation`、
  `t10s2b_r6c_a_capture_of_the_off_arm_is_refused_by_the_replay`、
  `t10s2b_r6c_no_capture_proves_its_journal_before_it_is_written`）、`m4measure_tui.rs` 的扫掠与对照。
- 限度：绑定之前（驱动退出到 `bind_run` 结束之间）有权写 `D` 的同一用户可以同时改写捕获、记录与日志使其自洽，这是伪造，不在范围内（上文的边界）；
  `tests/bundle` 的其余测试用合成日志，放进由那次真实捕获复制出的绑定目录，同样只经 `read_run` 得到模型（`test_m4measure_rebound.placed`）；
  内嵌的真实捕获只有 80x24 的两个输入，两个尺寸与两臂的真实运行在 Rust 测试里。

### 大块场景 `t10-block`（M4-T10 S2-C C1，`tui/t10.rs`）

驱动的计划是对象时，其 `scenario` 标签选定一个封闭的解析器：`t05-blocks`（M4-T05，不变）或 `t10-block`；别的名字与不带名字的对象
一律拒绝（`Program::parse`、`tui_path.driver_argv`）。`t10-block` 的计划由 `tui_path.block_expectations` 写：只有公开的期望，三个
标记周围的行按生产者的规则（`fixtures/tool20.py`）算出，再与 host 给出的字节核对，不同即 `ValueError`；驱动用自己的一份规则再核对
一次。块只能是 5 MiB（组件）或 100 MiB（正式），每个尺寸的定时输入只能是 40 或 1000。

会话：一次附着；先 Focus、后 Workspace，在两个视图里各以全屏打开块，End、Home 到 `last`、`first`，块内搜索 `first`、`middle`、
`last`，从 `middle` 向后翻三页再翻回；然后 80x24 与 180x40 各一段限量负载。180x40 先搜索 `middle` 与 `last`，使命中时间按尺寸各有
记录。全屏的块留在编辑器作用域之下，所以编辑时屏幕上仍有它的位置。

步骤的类别由键决定，运行之前就定下（`t10.rs` `KEYS` 与 `tui_rules.T10_KEYS` 是同一张表，计划携带它，驱动拒绝另一张）：

| 类别 | 键 | 含义 |
| --- | --- | --- |
| `paced` | `paced_type`、`paced_erase`、`paced_scope`、`paced_page` | 定时输入：是输入样本，按绝对时刻表发出 |
| `input` | `find`、`query`、`ask`，以及 `resize` | 输入样本：在第一个显示**这个键自己的效果**的帧结束（提示框、到此为止的查询、客户端为该查询画的状态行），不等命中 |
| `reach` | `reach_scope`、`reach_select`、`reach_open`、`reach_edge`、`reach_page`、`reach_back`、`reach_palette`、`reach_enter` | 走到某处的步骤：不进 `sent`，也不进样本；上限是自己的 60 s |

慢的输入不会变成到达：类别只看键，从不看时间；超过上限的输入仍在 `sent` 里而没有样本，判定因此看到缺口。封闭表之外的
`reach_*`、`paced_*` 键使运行 `OBSERVATION_INVALID`。搜索命中是到达：`marker_facts` 按尺寸给出它自己的两个时刻（按键与命中帧），
不进输入的 p95。

`sight` 行记录一帧里看到的块：标记（经搜索，或在页首、页尾），或锚点（正文首行，往返与编辑的前后各一行）。它在重放段内写，
由重放从捕获的字节重算。`grapheme_offset` 是该行在块里的字节偏移：生产者的正文是 ASCII，一字节一个字素。推导核对 `of` 是引出它的
键之后的真实帧、`via` 与该键相符、`name` 当且仅当是标记时非 null、`row` 在屏幕之内；`of` 也不得早于确认该输入的帧（它的 `outcome` 所指的帧；超时的输入
没有这一帧，以其后第一个 `check` 时已显示的最后一帧为准），否则推导无效（S2C1-R-150：负载中一个超时的输入，等待期间画出的帧还不显示它的效果）。
锚点取自最后一个完整的帧。正文的第一行是窗口行（`正文 N 字节 … 首尾`，按终端宽度折行）的下一行；它必须是生产者的一整行，或某一行的尾部且下一行正是
生产者的下一行，偏移由此精确到字节；两者都不是就没有 `sight`，运行停止（S2C1-R-102）。往返的最后一次向前翻只要求正文确实向前移动，落在何处由锚点如实记下，
差一个字节、27 个字节或一行都是 `ANCHOR_LOST`。`marker_facts` 不含生产者的 nonce：它是计划的，
由调用者加上再交给 `tui_judge.marker_clause`。`event_seq` 是同一帧最后一行（状态行 `… 事件 N · #seq …`）里 TUI 已应用的最新
事件的序号，与正文在同一帧里读出，由重放重算；状态行里没有这个数就没有 `sight`。编辑的 `events_drawn` 是代理转发过的事件中，序号在前后两帧的 `event_seq`
之间（不含前、含后）的个数：TUI 在编辑期间确实画出的事件。已转发而还没画出的不计（S2C1-R-103）。

场景程序（`tui/t05.rs`、`tui/t10.rs`、`tui/detach.rs`；`tui/eight.rs` 是八个线程的外层与 FIFO、pidfd 的真实调用）在重放段里、经 Section 的 Env 执行，所以也在 A1.6 的结构扫描之内（`test_m4measure_driver_structure.py`，S2C1-R-153）：
文件里每个函数都扫描，不论是否到达；经 `<x>.section.env` 的调用除外，其他受监视的调用都是命中；`tui/` 下新增的模块不在清单里，测试即失败。源码里文件名的扫描
（`test_m4measure_protocol.py`）先逐行去掉注释再接行，并断言剩下的代码非空（S2C1-R-104：先接行时，第一个 `//` 会吞掉其余全部代码）。

限量负载与时刻表：AC-015-05 的窗口是 50 ms，负载是每秒 40 个事件，即每 25 ms 一个，所以任何 50 ms 窗口里都有事件；每 30 ms 一个
输入，短于一个窗口，所以窗口里也总有输入，而 30 与 25 不成倍数，输入相对事件的相位会走遍。每个尺寸驱动写
`burst-<尺寸>.json`（size、events、rate），编排者让负载开始，在自己的事件流上看到第三个事件时写 `.on`（S2C1-R4：只凭第一个事件，agent 启动后的停顿会落在第一个输入之前），看到最后一个之后写 `.off`。这两个文件只排定
次序，不带时刻，也不证明负载（S2C1-R-101：编排者看到事件的时刻不是代理转发给 TUI 的时刻）。驱动等 `.on` 至多 30 s；等 `.off` 至多 events/40 + 30 s，即
400 个事件 40 s、1300 个 62 s，从最后一个定时输入的答复起算；过了界限运行即停止。等待期间驱动照常读取并解析帧（S3-A R1：每隔至多 10 ms 看一次文件，两次之间取帧），帧的戳因此不被等待推迟。40 个输入（组件行）配 400 个事件，1000 个输入配 1300 个：组件行用 debug 构建，在 CI 机器上 40 个输入用过 3.9 s，10 s 的负载盖得住。负载是否盖住全部输入由
`pace_clause` 按代理的事件行判定：`pace_facts` 给出第一个定时输入之前（含）最后一次转发的上界、能证明在最后一个的答复之后（含）的第一次转发的下界，以及
其间相邻两次转发最长间隔的上界。组件行只断言负载盖住了输入、这个上界已给出，不断言 250 ms。第 k 个定时输入的时隙是第一个的 `input` 行的戳加 k × 30 ms；上一个输入没看到之前不发下一个，所以会迟，
迟了就立刻发，记录下来，从不补发；早于时隙的输入使推导无效。时延永远从该输入自己的 `input` 行（写入之前）算起，与时隙无关；
`pace_facts` 报告每个输入比时隙晚多少。负载之中没有安静的屏幕：300 ms 安静规则只在附着和每个尺寸的末尾（负载之后）使用。
负载中一个超过上限的输入记为 `late` 或 `timeout`，脚本至多再等 5 s 使状态到达，然后继续；它是 `sent` 而无样本。

最后一个尺寸结束（负载之后）驱动写 `hold-180x40-1.json`（`{"id": "t10-idle", "hold_ms": 0}`），等同名 `.on`（`{"id": "t10-idle"}`）至多 150 s，
再读一次屏幕（`check`）。这是 idle 窗口的栅栏：其间驱动不发任何输入。它与 `.on`/`.off` 一样只排定次序，不作证据。

### 百万库克隆上的记录轮 `tui-block`（M4-T10 S2-C C2，`tui_round.py`、`tui_setup.py`）

`measure.run` 与 T05 共用同一条规则。核实机器锁且处于正式模式时将轮次标为 `gate`，其余为 `component`。

**位置。** `measure.run` 在 t05 轮之后调用一次，在 measure 阶段自己的进程里，用同一个 private manager 与 slice、自己的 `Owned` 账本。
本轮从 `measure.run` 的第一行起就存在，所以更早失败的阶段也留下一份 `NOT_REACHED` 记录；写记录的代码不启动任何东西（DC-S2D-ROUND D2、D6）。

**先决条件（`Round.clear`）。** 依据有两个来源。本进程自己跑过的 service、scope、t05 以 `measure.run` 手里的结果为准，不再读它们的文件；更早的四个阶段、fixture 的
两个克隆与正常克隆的 backfill 以本次执行的已核验记录为准：每份阶段记录写的是它自己的阶段；fixture 记录的克隆恰好是 `backfill-normal` 与 `backfill-kill` 各一个；正常克隆是
本次执行的 release root（设备号与 inode）下同名的真实目录；它的 backfill 记录由 `backfill/phase.json` 以摘要指名，且 `kill` 为 false、`resources_ended` 为 true、项目路径相同。
记录之间也不得矛盾：`fixture_verify` 阶段记录的 `fixture_record`、`backfill` 阶段记录的 `backfill_record` 以路径与摘要指名的正是这里读的两个文件，`backfill/phase.json` 里正常克隆的那一项自己写着 `PASS`。
最后在启动任何东西之前记下本进程此刻的直接子进程（`proc.all_children()`，每个是 pid 与 start_time；`/proc` 里任何一个进程读不完整就不启动），并读一次阶段的 slice：它必须是空的。任一条不满足就什么也不启动，各子句为 `NOT_RUN` 并带原因：

| 原因 | 何时 | measure 是否因此失败 |
| --- | --- | --- |
| `EARLIER_FAILED` | 本阶段已有失败，或更早某个阶段自己的记录写着 `FAIL` | 是（本轮未执行） |
| `EARLIER_NOT_PROVEN` | 更早阶段、克隆或 backfill 的记录缺失、读不出、自相矛盾、是 `SKIPPED`，或没有写明资源已结束 | 是 |
| `EARLIER_NOT_ENDED` | 阶段的 slice 里还有进程，或读不出它的状态 | 是 |
| `ROUND_INPUT` | 没有 `HOH_M4_PHASE_END_MONO`，或 slice 的记录与身份、本进程的子进程读不出 | 是 |
| `ROUND_BUDGET` | 离阶段结束不足 340 s：20 s（阶段自己的收尾）、90 s（本轮的收尾）、230 s（本轮至少需要的：120 s，加慢客户端对的 110 s，小项目两轮实测 107.3 s 与 107.0 s） | 是 |

backfill 失败后 `cargo-tests.sh` 仍然运行 measure，保留 SSE 的各行。本轮因早先失败而未能执行时，记录拒绝原因并使 measure 失败。
若阶段剩余时间不足，上表的 `ROUND_BUDGET` 仍然适用。S4 不修改时限。

**一个截止时刻。** 阶段运行器（`phases.py`）把它自己判超时用的那个时刻（t0 加时限，CLOCK_MONOTONIC 的绝对秒数）放进命令的环境变量 `HOH_M4_PHASE_END_MONO`，正式运行与可行性运行一样；本轮不再估计
自己晚启动了多久，也不再读一次时限。会话在它之前 110 s 结束，收尾在它之前 20 s 结束；两者都是绝对时刻，由间隔定时器（`deadline.Guard.attempt`，SIGALRM）在主线程里强制执行，之后每秒再来一次，
使后面的每个停止都轮得到；过了收尾的截止时刻，剩下的每一步仍有一秒。定时器没赶上也一样：会话的第一行与判定之后、收尾的最后一步各比较一次，迟了就是 `ROUND_LATE` 或 `CLEANUP_LATE`，没有一个子句能通过。
把采样进程或本轮新建的文件交给账本的短暂操作不许打断（`deadline.held(fn)`，从 fork 之前到账本拿到句柄）：定时器在其中什么也不做，信号只记下，离开之后调用者看一眼（`Guard.look`）再抛出。

**克隆链（`tui_setup.CloneChain`）。** 只用 `backfill-normal`（被杀的那个克隆不用），只用产品命令：安装包自己的
`bash <root>/bundle/hoh/install.sh --project <克隆>`（`Private.enable`）、`hoh attach <fixture 的 Run>` 启动 host、`ConfigureTeam`、`hoh -p … --detach`。不打开数据库，不使用 SQL 和调试钩子。完整轮次在启动前为 R5 准备一次性 Git 工作树。
事件流从克隆自己的水位（`after=<head>`）读起，不请求之前的一百万个事件。Run L 采用 fixture 已批准的规格（REQ-900），它的脚本化 Commander
（`fixtures/t10_claude.py`）计划两个只读 Task：`t10reader`（`fixtures/t10_codex`，产出 100 MiB 的 Tool 块，400 个 256 KiB 的分片）与 `researcher`
（按本轮的请求运行事件负载）。完整轮次先执行下文 R5 的写任务，再一起安排这两个任务和 W2 的第三个只读任务。每次负载运行有自己的消息编号（`m4_measure agent --mode load --load-id <1..9999>`，S2C1-R1）：两个尺寸的负载是同一 Attempt 的两次运行，
编号相同的消息会被产品当作重复。主 TUI 连接前，客户端按独立事件流中的偏移依次读回所有分片，
逐片核对长度、摘要与结束标记，再将总长度和整体 SHA-256 与生成器的结果比对。
负载进程先把自己的身份与时钟写进 `t10-load.jsonl`，然后等 `--release` 指的文件（至多 30 s）；编排者（`CloneChain.ask_burst`）从 `/proc` 读到同一个 pid 的
start_time、时钟、可执行文件与 cgroup 之后才写这个文件，所以这些事实都早于它的第一行（S3-A R2）。最后一行写出之后，它把每行的 `[k, deadline, emit, flushed]` 写进 `--ledger`。

**会话。** 场景 `t10-block`，每个尺寸 1000 个定时输入、1300 个计时事件。
窄屏负载结束后，appender 另发 40 条每秒 40 条的公开消息。它们有单独的编号，不带计时标记。
收到第三条才允许改变尺寸，收齐后才继续。两条流都要包含这 40 条，代理的转发区间须覆盖尺寸变化从发起到可见的全过程，最长间隙不超过 250 ms。
两个尺寸的定速翻页从第一次到最后一次至少跨 60 s。翻页、搜索与读取 Run 输入页合计的在途峰值不得超过 2。受测 TUI 不发送命令，R5 的 STEER 由另一客户端提交。
最后一个负载之后让 appender 结束，等它的 Attempt `SETTLED`，读一次索引状态，静置
10.5 s，再读一次。驱动退出后 `tui_bind.bind_run` 绑定并重放（`tui-block-1`），判定只读封存的模型。RSS 采样进程从 TUI 登记起到驱动退出为止。

**收尾。** 每个资源在启动之前登记，由账本停止。正常路径上驱动（连同它的 TUI scope）先自己退出，采样进程随即停止；其余按登记的逆序。会话中途失败时先停采样进程，再停驱动与 TUI scope、各客户端、
Run L（取消并读到终态）、事件流的读线程（自己的一行，以线程已不在运行为结束），最后是 host。R5 的文件等待在取消之前释放，临时 Git 在 host 停止之后清理。**结束由空的 slice 证明**：measure 阶段的每个 unit（host 与它的 agent、客户端、launcher、driver scope、TUI scope）都在 private manager 的同一个
slice 之下，账本关闭之后它必须在收尾的截止时刻之前变空（内核只删除没有进程的 cgroup，所以已被删除也算空；换了 inode、读取出错或内容不完整是未知）。`session.json` 的 `slice` 记下启动前后的两个答案。账本的
每一行是细节：进程只有在内核说「没有这个进程」（ENOENT、ESRCH），或一行完整的 stat 写着另一个 start_time 时才算结束，其他错误与残缺的内容是未知（`proc.same_process`）。一个身份只有在 `/proc` 确认过「它活着，start_time 相同」之后才算知道（`tui_setup.confirmed`），否则那一步失败：残缺的 start_time 不会被当成「已结束」。
host 的结束有三个答案，只由 `CloneChain.process_ended` 给出：从未要求过启动是已结束；要求过而没有确认过身份是未知；确认过的由内核回答。采样进程是本进程在 slice 之外的子进程，由自己的 `wait` 证明；启动被打断而没有拿到句柄的子进程是未知（`owned.popen`）。不为空、未知或有一行未读回结束，都是
`RESOURCES_NOT_ENDED`。Run L 只有在 host 给出终态时才算结束；要求过启动却没有拿到 Run 的 id，这一行就是未知，不去找它。取消过程中出过错（`CANCEL_ERRORS`）不会被后来的终态掩盖：
每一次停止的回答都算，包括客户端晚结束之后的再次取消（`restop`），以及停止自己抛出的错误。host 的停止同样如此（`HOST_STOP`）：它的回答没有说 host 已停下时，之后读到的好结果不会把它收回。
一个资源在能创建它的一切都已证明结束之后读回结束，就永远算结束，创建者以后读不出也不改变它（`owned.py`，T10S3P3-R-400、R-401）。在这之前没有一次停止算数，不论它被打断、被拒绝、报错还是正常返回。
没有这样结束的资源，每次关闭都再停一次。同一次关闭里只停一次，除非创建者在那次停止开始之后才证明结束；本轮唯一的一次顶层关闭之后不再有别的关闭，所以在它最后一次读回之后，停止失败（抛出错误，或回答里 `ok` 为假、`stop_exit` 不为 0）而资源读回仍活着的，再停一次，只一次，然后照实写 `false` 或未知；再停成功不会盖掉行里失败的回答。这些只决定还停不停，行里的 `ended` 仍只写最后一次读回。
收尾的 90 s（`CLEANUP_S`）是闹钟，不是终点：管理器完全不回答时，到点之后剩下的每次调用各有 1 s，关闭会超过 90 s，剩下的由阶段自己的 scope 结束。这时本轮已经失败。

**未证明就不算成功（DC-T10S2C J1）。** 从会话可以开始的那一刻起，记录带着一条常设的失败 `END_NOT_PROVEN`，只有收尾的最后一步的回答能去掉它（在那一步之外去掉，没有什么能打断那里），而且要全部成立：前面每一步都走到了自己的结尾；
账本有行且每行都读回结束；slice 为空；取消与 host 停止的每个回答都没有错误；没有超过收尾的截止时刻。最后，本进程此刻的直接子进程恰好是启动前记下的那些。收尾是七个有名字的步骤：`children`（见下）、`ledger`（关账本）、`session`（说出会话是怎样结束的）、`files`（读采样文件）、`slice`、`diagnostics`、`proofs`。
每一步是一次 `Guard.attempt`，抛出的异常成为 `CLEANUP_ERROR: <步骤>: <类型>`，下一步照常运行。会话的结局先只存下，账本关闭之后才写进 `failures`；失败的各行由写记录的那一步写进日志，所以没有一行日志先于停止。走到结尾的步骤按次序记为 `session.json` 的 `end_steps`。日志写不出不停止任何事，也不改变结论，只在 `session.json` 记为 `log`（异常的类型）。

**没有主人的子进程（Amendment 6 L1）。** 一条命令可能正好在内核造出子进程之后、句柄返回之前被定时器或信号打断。它既不是启动前就有的，也没有句柄在账本里，但它是本进程没有等过的子进程，所以它的 pid 不会被别人用。
`children` 在账本关闭之前结束它（SIGKILL 后 `waitpid`），免得它在账本按名字停止之后才让 systemd 启动什么；这样的一轮以 `START_CUT: <个数>` 失败。一遍扫描给出它所认得的子进程，以及它是否完整（`proc.children()`）。认得的先结束，不论别的进程读没读出来；不完整的一遍不是回答，会重来，直到完整的一遍里没有剩下的为止，最多用收尾剩余时间的一半，其余留给账本的停止（一直读不出：`CLEANUP_ERROR: children`）。
最后一步取截止时刻之内第一遍完整的扫描，所以收尾自己的命令被打断也不会算作干净。`session.json` 的 `children` 记下 `before`、`cut`、`after`（没有一遍完整时是 null）。读不出是未知，未知不算证明。

**保证到哪里为止（DC-T10S2C Amendment 7）。** (a) 结束没有得到证明时，没有一份记录不带 `END_NOT_PROVEN` 或另一条失败。(b) 有一次 `/proc` 读取失败、一阵信号和一个已过的截止时刻，不论怎样组合、落在哪条指令上，七个步骤都运行，写出一份记录，抛出的是第一个信号。
(c) `/proc` 的读取一直失败，或某一步用完了它的时限时，可能有东西活过记录：那时记录写明了这一点，阶段失败，由阶段运行器结束这个 scope 并在下一阶段之前证明它为空（`phases.py`，`PHASE_RESIDUE`；它不依赖本轮）。

驱动自己退出之后，host 的 socket 的两个名字都要对：`host.sock` 是原来的 inode，`m4px.sock` 不存在。其他结局下本轮已经失败，只把两个名字当时的内容记为 `socket_left`，不清理：这个克隆不再有人用。

**一个阶段，一个处理对象（DC-T10S2C Amendment 8）。** `release.entry` 在工作开始之前为 SIGTERM、SIGINT、SIGHUP 安装同一个 `deadline.Handler`，此后没有别人改它们。它记下进程的第一个信号，抛出的也总是这一个：每个后来的信号再打断一次，说的仍是第一个的名字。
一旦有了第一个信号，它就是结束的原因：不论 `run` 返回了什么、抛出了什么，`entry` 的退出码都是 128 加第一个信号，四个阶段都是如此。在 `entry` 装好处理对象之前到的信号由进程原来的（默认的）处理结束，那时什么都还没有启动，不作保证。
在命令行上（`m4measure release <阶段>`）处理对象从不归还，所以末尾没有空隙（Amendment 9 V1）：工作结束之后到的信号只记下；写完最后的话，进程以 `os._exit` 结束，退出码在这之前的最后一个表达式里读取。嵌入的调用者（测试）在 `entry` 返回时拿回自己的处理函数，三次放回之间到的信号归那个调用者。
最后的话写不出去（管道已关、磁盘已满）不改变 128 加信号，也不改变别的非零退出码；退出码 0 而输出写不出去就变成 1（V2）。工作自己抛出的错误照旧说出来，意外的错误带着它的位置。`os._exit` 不略过任何东西：这个进程没有 atexit 回调，没有非守护线程；子进程由账本结束，或由阶段运行器随 scope 结束；文件锁由内核释放。

**信号与截止时刻：打断只落在工作里面，否则不落（DC-T10S2C Amendment 7 P1、Amendment 8 Q2）。** 从 `deadline.Guard` 的 `own` 到 `release`，由它决定那个处理对象何时抛出；取得与归还各是一次赋值，两者之间在 `attempt` 之外什么也不抛出。`own` 先取得，再装 SIGALRM 的处理函数；`release` 先放回原来的，再归还，然后抛出已记下的第一个信号。
进程没有这样的处理对象时 `own` 被拒绝，此时什么都还没有启动。在 `own` 的那次赋值之前到的信号经 `entry` 以自己的退出码结束阶段，没有本轮的记录：本轮的东西那时一样都不存在。不用线程的信号掩码：Python 总在主线程里运行处理函数，所以由处理函数决定，子进程也不继承任何掩码。
处理函数拿到被打断的栈帧，沿栈向上看：只有当它在一次 `attempt` 所运行的工作之内时才抛出，在 `held` 之内或在工作之外（`attempt` 自己的栈帧、收尾的步骤之间、写记录、归还）只记下。没有哪个标志必须及时设好，所以工作的前后都没有空隙。
`attempt` 不抛出，它返回工作所抛出的东西。`measure.run` 里更早的几轮是一次 `attempt`（每个信号都抛出），会话是一次（有截止时刻，只抛出第一个信号），收尾的七步各是一次（有截止时刻，不抛出信号）。工作开始之前就已到的信号或截止时刻，在工作的第一行被看到：工作不开始。
第一个信号一到就记下，后来的不会顶替它：会话结束时已记下信号，结局就是 `INTERRUPTED`，不论出来时又抛了什么。归还只有一处，在 `measure.run` 的最后：先写它自己的 `private.json` 与各 unit 的记录，再写本轮的记录，然后归还并抛出记下的第一个信号。收尾期间才到的信号不改变结论。被中断的收尾只有 3 s（`phases.STOP_GRACE` 是 5 s），
其余由 private manager 的拆除完成。中断之前已判定的子句保留它的决定，使它作废的是 `failures`。如果阶段本身超时，运行器在宽限之后杀掉整个 cgroup：那时没有本轮的记录，阶段自己的记录写着 `PHASE_TIMEOUT`，失败由它负责。

**记录。** 形状见上（`record_problems`）。各子句的附加内容：

| 子句 | 内容 |
| --- | --- |
| `input` | `input_verdict` 加 `pace`（`pace_clause`：负载盖住定时输入）与 `paced`（E6：每个尺寸的 p95、迟到的 p95 与最大值、实际速率，只报告）；负载没盖住时不会 PASS |
| `event` | `tui_event.clause`（下文「事件子句」）：每个尺寸的 p95 不超过 500 ms，附 `measured`（发出数、agent 迟到的最大值、结束了事件的帧数、以读取时刻为终点的诊断 p95） |
| `rss` | `rss_windows` 的两个窗口（下段），再经 `rss_phase_ticks` 与 `judge.rss_bounds`；另记 `events_in_idle`：转发时刻一定在 idle 窗口内（`surely`）与可能在其内（`possibly`）的事件数，按 E7 的 (`since`, `by`] 计，只报告 |
| `markers`、`anchors` | S2-A 的两个判定函数，nonce 由本轮给出 |
| `cache` | `cache_verdict` 加 `search`：搜索请求数、搜索的在途峰值、全部分页请求（页、搜索、`/inputs`）合计的在途峰值，合计峰值大于 2 判为 `CACHE_IN_FLIGHT` |
| `keys` | `tui_keys.clause` 逐尺寸核对 Tool、决策与验收，另记实际 join 次数 |
| `windows` | 由 W2 独立读取 host 诊断、负载发送与已提交消息 |
| `detach` | 八次脱离的判定（下文「锁忙时的脱离」） |
| `slow` | 慢客户端对的判定（下文「慢客户端对」），由 `slow_judge.read` 从绑定的文件重算，另有 `not_asked`：这一对不要求验收事件，它由 AC-064-05 自己的路径负责。没有启动这一对时为 `NOT_RUN` 并带原因 |
| `start_identity` | `tui_judge.start_identity` 逐尺寸、逐种类判定已绑定的样本（`tui_round.start_identity`）：输入的起点由驱动读，事件的起点由该尺寸自己的那次负载进程读，身份与时钟都取自那次运行自己的记录。全部 `PASS` 才是 `PASS`，附每个尺寸的样本数；否则是第一个不通过的判定，另带 `size` 与 `kind`。事件子句已拒绝见证时，原样给出那个判定。两次负载是两个进程，所以记录的身份 `agent` 仍是 null |

**事件子句（S3-A R1、R2；`tui_event.py`）。** 一个读者、一个判定，本轮的记录与带负载的扰动对照共用。

- 起点是负载进程写出那一行之前读到的时刻（公开文字里的 `m4s:k:emit`，须与它自己的账本相等）。它早于提交，所以时延是「提交到可见」的上界。终点是状态栏字段
  `事件 N · #S` 的 S 不小于该事件 seq 的第一个完整帧，不论它的戳，取帧自己的戳（解析之后）；读取时刻只作诊断。这个帧的字节必须在 emit 之后读到，否则整个观察是
  `OBSERVATION_INVALID`、`CLOCK_ORDER`：屏幕不能先说出还没有的事件；从不去找更晚的一帧，也不把负数截成 0。字段只从最后一行的固定位置读，编辑器文字、滚动内容和被截断的数字都不算。
- 负载的条数与速率是场景的设计（`tui_event.load_of`：每秒 40 个，正式每尺寸 1300 个，40 个输入的组件行 400 个），不取自见证。进程的账本、独立流里的标记、客户端流里的标记各自
  按次序恰好是 1..N；独立流有而客户端没有的标记，即使在客户端的最后一个事件之后，也是 `SAMPLE_LOST`（客户端离开之后的其他事件不算）。没有等到帧、或第一次出现在另一尺寸的帧上，
  整个负载或客户端的整条流缺失，同样是 `SAMPLE_LOST`。界限是 `judge.terminal_p95` 的 500 ms（含），每尺寸至少 1000 个。
- 先判次序，不成立就没有数：客户端的流（代理转发的）从附着水位到它的最后一个事件，Run 的每个 seq 恰好一次、递增，且 data 行的长度与 SHA-256 等于独立读取的同一 seq（一次比较，
  盖住项目、块、分片与正文）；状态栏的 S 从不回退；没有帧显示水位之上、而它的字节读到时还没有转发的 S（水位是项目的，Run 自己的最后一个事件可以在它之下，所以不大于水位的 S 是合法的
  早期状态）。这次附着里每个 getRun 与事件流都是计划的那个 Run。没有水位是 `TRUNCATED`。
  事件流可以再请求一次而仍是同一个窗口：客户端开流失败（没有回答、回答是错误、或流在给出事件之前结束）后重新找 host，用同一个 `after` 再开。条件是每次请求的 `after` 都等于附着水位、
  两次之间没有 getRun、最后一次之前的流都没有给出过事件（带 `id` 的行）；最后一次就是这次附着的流。其余一律是 `NEW_WINDOW`：客户端的窗口换过了（落后超过 1000 个事件时它重新
  getRun），或已经有事件之后又开了一条流，次序不再可证。
  缺一个 seq 是 `SAMPLE_LOST`，其余是 `OBSERVATION_INVALID`，`code` 指明哪一条，畸形的值指明位置。
- 独立读取是本轮自己的事件流（`tui_setup`，与 TUI 和代理无关的连接），边读边写 `event-stream.jsonl`：第一行是连接自己的身份（对端、本地端口、带 `after=<水位>` 的路径、给出这个水位的 getRun
  的 Run、host 的 pid 与 start_time、执行标识），随后每个 SSE 帧一行（序号、读取时刻、id、data 行的长度与 SHA-256、seq、run、attempt、event、native、marker；负载行另有 text）。
  驱动退出之后读到此刻的水位为止。它自己也不能矛盾：对端是 `127.0.0.1` 与 1 到 65535 的端口，本地端口同样；整数就是整数（不是布尔或浮点，不越界）；连接建立不晚于第一行的读取，
  读取时刻不减；第一个事件的 seq 大于连接的 `after`；负载行在它的 emit 之后读到。负载行的文字须等于 `parts.rs agent_line` 对该 k 与 emit 写出的原文。一个事件两行 `id` 或两行 `data`、重复的 JSON 键都被拒绝。
- 每次负载运行是一个独立进程（R2）：它自己的记录在 `t10-load.jsonl`（按文件次序），`/proc` 在它第一行之前的回答在 `event-proc.jsonl`，账本在 `t10-load-<n>.json`。程序、cgroup、pid 与
  start_time、启动标识、时间命名空间、Attempt、burst 有一项不符，就不放行；进程自己的记录在问 `/proc` 之前先由旁证的同一严格读取器读过（重复的键、缺少的字段、不对的类型都带着 burst 与
  字段名拒绝；还没写完的最后一行只是再等）；放行文件独占创建，写明 run、attempt、burst、pid 与 start_time，负载进程拿它与自己核对，不符即以错误结束。
  它不能是驱动、TUI、代理或另一次运行；进程的开始 ≤ `/proc` 的读取 ≤ 第一个 emit，每行截止 ≤ emit ≤ flush，前一行的 flush ≤ 下一行的 emit。时钟取自它自己的记录与 `/proc`，须等于两份日志的，从不抄别人的。
- 这些文件在判定之前以文件名、长度与 SHA-256 绑进 `m4/tui-block-events/record.json`（`tui_event.bind`），判定只经 `collect.checked_file` 读回（`tui_event.read`）；
  清单（`record.json` 的 `files`）里的每一项先逐项核对：路径恰好是 `m4/<name>/<文件名>`，一个文件名只出现一次。清单里改过、缺少、多出或不完整的文件是 `NO_WITNESS`，并写出它的名字。
  只看清单，不列目录：目录里没有登记的文件不属于这份记录，也没有人读它。所有原始事实的串通伪造不在这个设计之内（S3-A 计划 2.1）。
- 测试在 `tests/bundle/test_m4measure_event.py`；谁读了样本的起点由 `start_identity` 子句判定（上表）。

采样进程的两个文件在它结束之后只读一次：同一份字节被核对、判定、计算摘要（`session.json` 的 `rss_files`）并写进记录目录。采样进程自己把它写出的 tick 字节的长度与 SHA-256 放进事实（`ticks_bytes`、`ticks_sha256`）。
核对是用 `rss_poll.Sampler` 自己的记账把这些字节重算一遍，所得的事实（含长度与摘要）须与它的事实文件逐字节相同；每一行须是它所解析出的值的规范写法（所以重复的键与任何重排都不行），每一行与事实里的两个 pid 都是本轮的
host 与 TUI，slot 从 0 起严格递增，没有错误，由停止信号结束；任何差别或缺少文件都是 `OBSERVATION_INVALID`，不给出数值。

会话开始之后没有走到判定（`TUI_STEP_FAILED`、setup 的原因、`TUI_ROUND_ERROR`、`ROUND_LATE`、`INTERRUPTED`）、驱动退出非 0（`DRIVER_EXIT`）、绑定无效（`RUN_NOT_BOUND`）、
收尾的一步抛出异常（`CLEANUP_ERROR`）、资源未证明结束、取消或 host 的停止出错、采样文件在而读不出（`SAMPLE_UNREAD: <文件名>`；文件不存在只是没有）、收尾迟了、记录写不出或形状不对，都使 measure 失败，并写进 `failures`（形状不对时先是本轮原有的失败，再是形状的问题）：本轮任一子句或 detach 未通过都使 measure 失败。`session.json` 是同一目录里的原始事实。
setup 错误的详情（可能带有 `host.json` 的 token）既不进阶段日志，也不进记录，只写原因。

**关键事件（S3-A R5，AC-015-05）。** `tui_event.clauses` 只验证一次两侧的事件顺序、身份、整条 data 的长度与摘要以及负载标记。每个尺寸取同一 Run 同一次 attach
从第一条到最后一条标记的闭区间。客户端代理从原始事件提取项目、事件 ID 和各类关键字段，按固定顺序编码成紧凑 JSON 数组，记录 SHA-256 为 `boundary`。独立读在原有 SSE 解码时保留相应白名单字段。
`tui_keys.py` 按流中原序核对两侧投影和场景预期。控制端、提案和 Reviewer 的记录分别在 `t10-control.jsonl`、`t10-answers.jsonl`、`t10-review.jsonl`，随事件原始文件一起封存。只保留 nonce 的摘要。
丢失事件沿用 R1 的 `SAMPLE_LOST`，预期计数或身份不符报 `KEY_EVENT_COUNT`，观测或绑定无效报 `OBSERVATION_INVALID`。帧延迟和 W2 仍各自判定。

- Tool 的期望由负载脚本规则生成。每组三行依次为开始、同一调用的结束、消息，末行只有开始。每尺寸 1300 行中应有 434 次开始和 433 次结束。核对发送者、角色代次、规格、原生流、逐行 UUID、调用块、方向和完成位。区间内其他 Tool 也计入。
- 每个尺寸独立读见到第 100 个标记后，第二个客户端只发一次 `POST /v1/commands`。脚本 Commander 只回答当前问题中 input_id 和正文同时命中的 STEER。核对 202、输入入队、对应唤醒的分配、提案和 `decision.applied`，再核对 `plan.imported`。只创建一个依赖正在运行的 appender 的任务，负载中不会启动它。未在该尺寸内应用决策报 `OBSERVATION_INVALID / STIMULUS_MISSED`，不延长负载，不改 TUI 的输入。
- 克隆只在原先只有 `.hoh` 时准备 Git。用 fixture 的单个 Markdown 和产品索引生成器复现已批准的 REQ-900 规格，核对摘要和采用记录。开发者提交工作文件，QA 和 Reviewer 在同一候选分别运行产品检查助手。小项目沿用其 REQ-901 和 `m4-check`。Reviewer 完成检查后等文件移除，QA 报告已落地才安排读任务。第一尺寸读到第 10 个标记后释放 Reviewer。核对候选冻结、验证轮、独立 Attempt、证据、报告、关轮和 `verification.joined`，要求 `candidate.accepted` 与参与者的 `task.accepted` 同在一个尺寸内，两行合计一次 join。另一尺寸可为零。

**锁忙时的脱离（S3-A R4，`done_when`「writer忙时脱离≤1s」；`tui_detach.py`、`lock_poll.py`、`tui/detach.rs`、`tui/eight.rs`）。** 在 100 MiB 块产生期间，也就是本轮原本只在等待的那段时间里进行。

- 次序：Run L 启动之前，块的作者（脚本化 Codex 的 launcher）在它与 host 的第一次交换里等一个文件，等到自己时钟上的一个时刻为止（开始后 45 s，小于产品自己的 60 s）。Run 起来之后，八个 TUI 同时附着，各自安静并登记；然后启动锁轮询，再放作者走。
  编排这一侧的就绪等待（八个附着、锁轮询的第一次轮询、作者已在等）共用一个截止时刻：附着开始后 30 s，且早于作者那个时刻 5 s。放行之前再问一次作者的时刻是否已不足 5 s：是则这一步失败；等待的记录已经在而读不出，也是这一步失败，只有文件还不在才算「还没有等」。然后先记下放行的时刻（`detach.json` 的 `let_go_mono_ns`），再删掉那个文件。作者开始等时写一行，自己结束时再写一行，说明怎样结束（`block.waits`，每次等待的最后一行收进 `detach.json` 的 `author`）：确认文件不存在（`released`；查不出来不算，继续等）或等到了自己的时刻（`own end`）。
  忙证明只由判定从这些时刻得出：每次等待的最后一行都是 `released`，放行时刻 ≤ 它继续的时刻 < 它自己的时刻，且放行时刻加 5 s 不晚于它自己的时刻；字段恰好齐全、是正整数、进程不重复。没有等待、没有放行时刻，或有一次不满足（提前走、自行放行、被杀、写不出、余量不足），就没有忙证明，判 `OBSERVATION_INVALID`；作者的入口照常运行。launcher 先在旁边写好，再以一次改名换上，所以中途失败时原来的入口仍可用。每个等待在驱动（`driver.exit`，读回之后也看它的 launcher）、锁轮询、host 或它的事件流结束时立即失败，不等到期限。
  已提交两个部分之后，逐个轮到它们。八个都结束并读回之后才是主附着；主附着的采样进程、socket 名字与 RSS 窗口都从那时开始。
- 一个驱动进程（`m4_measure detach`）带八个线程，每个线程是一个普通的重放段：自己的 PTY、scope、目录和日志。八个共用一个代理，它的 `accept.peer` 说明每条连接来自哪个进程，所以每次运行的命令只取自己 TUI 的。
  代理的封存文件复制进每个目录，八次运行各自绑定（`tui-detach-1` 到 `-8`）；`detach_verdict` 要求同一个驱动、同一份代理文件、八个不同的 TUI，代理上没有别的进程的连接。
- 轮到一个 TUI：空草稿上按 Ctrl+C 打开菜单，光标在第一项「脱离」；向锁轮询要一句话，等待期间照常解析每一帧；话来了，再看一次最后一个完整帧（一次读取里可以有两个，取后一个），然后写出恰好一个 Enter。结束由它自己给出：驱动在挂断之前从 pidfd 看到它退出（`left`），
  屏幕恢复是 `ESC[?1049l` 与其后的 `ESC[?25h` 完整到达、再到终端上的最后一个字节；只算读时刻不早于 Enter 的字节，且要等到读线程自己说输出已结束，期限到了而没有结束就是无效样本。从不发信号；10 s 内不结束就是失败的样本。
  不停输出的 TUI 也拖不过期限：每取一块就看一次停止标记与截止时刻。
- 锁轮询是独立进程，登记在账本里，在被测 slice 之外，只用 0-3 以外的 CPU，每 200 µs 读一次 `/proc/locks`。SQLite 的 WAL 写锁是 `state.db-shm` 第 120 字节上的 POSIX 排他锁。它在内存里记下每次轮询（读之前与读之后的时刻、当时这个文件的全部锁行），结束时写出。
  被要求之后，第一次看到 host 已连续持有 3 ms 就说一句话，只说一次；连续是指其间没有负轮询，且相邻两次从前一次开始到后一次结束不超过 1 ms，与判定的 `_holds` 是同一条规则。这句话记两个时刻：写进 FIFO 之前（`mono_ns`，判定用它与 Enter 比较）
  与写完之后（`said_mono_ns`，只作诊断）；没有整条写出就没有这一行，轮询以错误结束。它不判定；判定重新读它的每一行，并要求轮询、提问与发话的时刻从不倒退。
- 锁轮询的代价：它只在八个脱离期间活着，主附着开始之前已经结束并读回（`detach.json` 的 `poller_ended_mono_ns`，小项目那一轮断言它早于主附着的开始），那段时间不取别的数。读 `/proc/locks` 会让加锁与解锁偶尔变慢：独立审查在一个临时文件的第 120 字节上各测 150,000 次加解锁，
  p50 0.768 → 0.608 µs，p95 0.808 → 0.855 µs，p99 0.914 → 130.913 µs，p99.9 5.029 → 2001 µs。它只能让脱离变慢，不能变快，所以不会把一个超过 1 s 的脱离变成通过。实际的轮询一次读取中位 13.950 与 15.487 µs，最大的相邻间隔 73.3 与 74.4 ms：
  200 µs 是目标，不是保证，看不到的间隔里不算持有。
- 证据：`m4/tui-block/` 的 `detach-locks.jsonl`（轮询原始日志）、`detach-poller.json`（它的身份、时钟、文件、长度与摘要）、`detach.json`（host、每次轮到前后读到的水位与读它的进程的时钟、作者的等待与放行它的时刻、锁轮询结束的时刻、部分的 seq、秒数），与其他文件一样记下 sha256。
  部分的 seq 须与本轮独立读取的事件流（`m4/tui-block-events/` 里绑定的 `event-stream.jsonl`，经 `tui_event.read` 核对）一致。
- 失败：哪一步没有做成，`detach` 就是 `FAIL`、`DETACH_NOT_MADE` 并写明那一步（脱离自己的账本里有停止抛出异常也算，写 `close: <类型>`，即使资源已结束；读回失败一次而后读到结束不算），八个的进程、PTY、scope 与 socket 名字全部收回并读回，本轮照常继续；若有一样没有回来，本轮失败（`TUI_STEP_FAILED: detach`），因为主附着会碰到它。
- 限度：3 ms 的持有是等来的，不是造出来的；样本的持有结束得太早时仍计入 1 s，只是没有忙证明。持有的长短主要是提交时的落盘：块里 ≥3 ms 的持有在磁盘上中位约 19 ms，在 tmpfs 上只略过 3 ms，八个里有时不足五个忙证明，所以测试的小项目也放在 target 的磁盘上（`small_project_on_disk`）。小项目上的数见 `.hoh-dev/self-tests/m4t10/s3a-p3/`；百万库上的数由正式的一次给出。测试在 `tests/bundle/test_m4measure_detach.py`、`tui/detach.rs` 与
  `m4measure_tui.rs` 的 `t10s3a_*`；其中一个真实脱离的每条新记录（`arm`、`edge`、`leave` 与四种行）逐字段篡改，重放都拒绝，或只改了调用自己的戳（`t10s3a_the_eight_detaches_on_a_small_project_are_recorded`）。

**RSS 窗口（`tui_round.rss_windows`）。** active 从稳定附着之后第一次走到大块的按键起，到最后一个尺寸最后一个定时输入发出为止，两端都取自驱动日志。idle
只有在下列都成立时才算：appender 的 Attempt 有名字，在最后一个负载之后、第一次索引读之前结束；第一次就绪的读在它的时限之内完成（否则窗口不打开）；窗口开始之后没有输入；两次读在窗口两侧、都是 `ready`、同一 `generation`、`indexed_through`
不小于同一回答的 `watermark`，第二次的两个数都不小于第一次的。事实齐全而不成立是 `NOT_RUN`（`ACTIVE_UNOBSERVED`、`LOAD_ALIVE`、`INDEX_NOT_READY`、`INDEX_REBUILT`、`INDEX_REGRESSED`、
`IDLE_NOT_OPENED`、`IDLE_NOT_BRACKETED`、`INPUT_IN_IDLE`）；缺少、为负或类型不对的事实是 `FAIL OBSERVATION_INVALID`，并指出字段。

**带负载的 B7（历史规程，现行规程见下；`tui_perturb.loaded_facts`、`loaded_verdict`）。** 一臂是一个小项目上的两次驱动运行：先是场景 `t10-block`（它在最新的条目里找大块，之前不能有别的负载），再是不限速的输入，各在一段负载里。
每对、每个尺寸判定：定时输入的 p95 差、不限速输入的 p95 差与速率下降；每对判定一次附着加翻页的 p95 差。界限仍是 A1.8 的 10 ms 与 5%；定时输入的速率由时刻表决定，
只报告；合并窗口在 S3-A 的下一包之前为 `NOT_RUN`。输入没有被负载盖住的一臂不可用，不出判定；`loaded_verdict` 自己也核对每一臂、每次运行、每个尺寸的最长间隔。正式的一次由 lead 在安静的机器上以 release 运行
（`t10s2c_b7_the_capture_is_within_its_perturbation_bounds_under_the_event_load`，`#[ignore]`），记录为 `perturbation-loaded-1000.json`。

**B7 现行规程（DC-B7-RATE 修订 3，2026-12-25）。** 只改仪器对照。历史判定保留，不重算。
安静行每臂跑一次 AC-015-05 输入场景，固定 **n=48**（B3 上限）。安静行与带载行的定时场景均保留每尺寸 1000 个输入的目标。
带载行固定 **`LOADED_REPEATS = 8`**，依据是下述 2026-12-27 的研究。这个值为空时，采集入口在创建首臂前拒绝启动带载正式行，判定器也拒绝给出结论（D4）。

- 带载共六臂，按实际执行次序编号 1 到 6。每臂在自己的 host 上先按该臂开关跑一次 `t10-block`。和安静行一样，进程对的顺序是
  `on-off`、`off-on`、`on-off`。这三对比较定时输入、附着加翻页和事件（下一条）。随后在该臂原有的 host、大块和同一 appender 下连续跑 k 对不限速输入。
  每对紧邻的两次新 attach 一开一关。臂内按 Thue–Morse 序列配对（D3），`+` 为 `on-off`，`−` 为 `off-on`。
  奇数臂 k=8 用 `+ − − + − + + −`，k=4 用前四项，偶数臂逐项取反。运行器、日志读取和判定共用 `unpaced_order`，其他顺序一律拒绝。
  k=8 时，按附着位置叠加到对数速率的常量、线性趋势、二周期和四周期项在每臂均值中分别抵消。合成测试保留已知的记录开销，并验证旧顺序会带入四周期项。
- 事件 p95（S3-A P1）：每臂的 `t10-block` 会话由本轮的同一读者给出两个尺寸各自「emit 到第一个显示它的完整帧」的 p95（`tui_event.p95s`，见「事件子句」）。
  三对乘两个尺寸共 **六个比较**，每个比较取开与关之差的绝对值，不超过 **50 ms**（含），任何一个超过即整行 `OUTSIDE`。每臂每个尺寸恰好 **1300** 个计时事件，多一个或少一个都不可用。两臂另须通过 40 条消息对尺寸变化的覆盖检查。
  见证的原始文件绑在该臂自己的证据目录 `m4/session-events/`（`event-stream.jsonl`、`event-proc.jsonl`、`t10-load.jsonl`、`t10-load-<n>.json`），判定之前绑定，之后读回。
  50 ms 只用于事件，10 ms 只用于输入、附着加翻页。
- 某一臂被拒绝时不再跑后面的臂。从建立它的 manager 到它的模型与实时日志的比较，任何一步的拒绝都一样：运行器清理该臂的目录，仍写出记录，含此前各臂、`failed_arm`（臂号）与 `wrong` 里的原因，
  `verdict` 为空；模型比较不符时，该臂自己的数字也在 `arms` 里。步骤失败只记类型与步骤名，它看到的内容（可能含 host 的回答）只进测试输出。程序自己的错误（如 `TypeError`）仍以 traceback 结束。
- 每次不限速附着的两个尺寸各有一次突发负载（320 个事件，每秒 40 个），编号从定时场景的两次突发之后接续。
  每次均由代理日志证明首个输入前已有转发、末次应答后仍有转发，覆盖全段的最大转发间隔上界 ≤250 ms，另核对日志及转换器。
  任一尺寸失败即整行不可用。下面的时间预算只用于选输入数。
- D1 的 `UNPACED_INPUTS` 为每尺寸至少 **7000** 次，开关两侧相同。`emit_load` 按第 j 个事件在 j/40 秒调度，
  `loaded.py` 等到 `ON_EVENT`（第 3 个事件）才解除首次输入前的等待。`load_under` 以写入前的时间戳证明末次应答后的转发，
  按最后一个事件前再留一个周期估算，名义可用 (320−1−3)/40 = 7.90 秒。扣去察觉放行条件的时间，约 7.875 秒。
  180×40 实测最慢的一次附着是安静机器 1338 次/秒（96 次附着），繁忙机器 1248 次/秒（48 次附着）。一次附着盖不住就作废整行（约 40 分钟），
  所以按最慢值再留约三成：`plan_of` 保留完整编辑单元，80×24 和 180×40 实发 7002、7003 次（后者含调整尺寸），按上面的估算，约 890 次/秒即可盖住，
  按 1248 次/秒最长约 5.61 秒。拒绝的依据不是速率：末次应答没有被转发盖住就拒绝（`LOAD_NOT_COVERING`），不会得出错误速率。
  与原来的 1006、1011 次相比，按两种尺寸都取 1248 次/秒估算，每次附着输入多用 (7002+7003−1006−1011)/1248 ≈ 9.61 秒。
  末次输入前放行，驱动在应答后仍等到第 320 个事件，两次 8 秒突发合计排程增加 **0 秒**。额外日志、写出及重放耗时待实测。
  单对短测试仍用自己的小输入数。
- `--no-capture` 只给这次驱动及其代理。代理恢复套接字并写出后退出，驱动回收代理、完成自身写出后退出。`tui_round.attach` 核对进程消失和套接字复原，
  `Watch.result()` 最多再等 60 秒确认两名生产者的 pidfd 都已就绪，才进入下一次 attach。判定器逐一核对安静臂、带载臂的定时场景及其后每次附着的顺序。
  同一轮的启动标识和时间命名空间须一致，均使用 CLOCK_MONOTONIC 纳秒。两份日志中较早的开始戳须早于两个结束戳，
  两者都须早于下一次开始。重复臂、重叠、目录次序不符、跨臂、缺半对、组数不符或任一负载核对失败，整行不可用。
- 两行的每臂和整份记录都带运行器给出的 `design`。短测试和研究用 `study`，正式行用 `judge`，判定器先检查每臂都是 `judge` 才取数。
  在 `HOH_M4T10_RECORD` 下，安静行写 `perturbation-<design>-<inputs>.json`，带载行写 `perturbation-loaded-<design>-<inputs>.json`。
  带载文件名与顶层 `inputs` 仍用定时输入数，`unpaced_inputs` 是不限速目标，各尺寸的 `inputs` 记实际次数。同名文件已存在则写入失败，原文件保留。
- D2 只在带载研究的 `arms[].unpaced[].sizes[尺寸].rates_500_per_s` 按顺序列出互不重叠的整组速率。
  每组从本组第一个输入的 `start` 到第 500 个输入的 `visible`，用 500 除以该段秒数。每次附着、每个尺寸各有 14 组，
  不足 500 的尾段仍计入整段速率、p95 和负载核对。分组数据只用于区分臂内单次附着的波动和各次附着间的差异，不进入判定。
- 输入的 p95 差仍逐对取绝对值，限 10 ms（事件的 50 ms 见上）。安静输入、定时输入和每组不限速输入都逐尺寸比较，附着加翻页每对进程比较一次。定时速率只报告。
  T05 保留三对 `on-off`，各类别逐对比较，p95 差限 50 ms，速率下降限 5%。
- 速率判定分场景、分尺寸。每对取 x = ln(关记录的速率 / 开记录的速率)，`rows` 同时列出 `log_ratio` 和降幅 `rate_drop` = 1 − exp(−x)。
  安静行以 48 个配对值为样本。带载不限速输入只在同一臂的相邻两次附着之间配对，`pair` 为臂号，`repetition` 为臂内对号。
  每尺寸保留全部 6k 个值，k 只取 4 或 8。每臂 k 个值先取平均，再以六个进程各自的均值为样本，**n=6，自由度 5**。
- 令 m 和 s 为上述样本的均值和样本标准差，单侧 95% 界的半宽 h = t(0.95, n−1) × s / √n，带载用 t(0.95, 5) ≈ 2.015048。
  降幅 5% 对应 L = −ln(0.95)。上界 m+h ≤ L 时为 `WITHIN`，下界 m−h > L 时为 `OUTSIDE`，其余为 `UNDECIDED`。
  `rates` 按尺寸列出 n、m、s、t、h、上下界和结论，均值及两端另按 1 − exp(−x) 换算为降幅。任一 p95 或速率出界则整行 `OUTSIDE`，
  无出界但有未决则整行 `UNDECIDED`。仅 `WITHIN` 通过，其他结果停下报告，不补样、不剔除、不重跑。
- `test_loaded_error_rate` 用种子 20261225 在对数尺度生成正态噪声。同一进程共享一个偏移，进程内标准差为 0.11，
  进程间与进程内的方差比取 0、0.5、0.9。两档 k、两种真实降幅（5.01%、0%）各格模拟 5000 次。真实降幅 5.01% 时，
  每格误判为 `WITHIN` 的比例须 ≤6%。这项测试只验证判定方法。

**主控的首轮结果与下一次研究（D4、D5）。** 主控在 `ba3dc4863` 上完成安静正式行，两个尺寸均为 `WITHIN`，平均降幅依次为 0.6%、0.7%，上界为 2.7%、2.8%，保留这次判定。
同轮带载研究（k=8，每尺寸目标 1000）的 180×40 进程内、进程间方差为 0.0084、0.0030。据此估算真实降幅 2% 时判为 `WITHIN` 的概率约 27%，故未启动带载正式行。
旧研究只供设计参考。主控预建 release 后，在安静机器上按测量排空规则取测试槽与共享测量锁，给 `HOH_M4T10_RECORD` 指定新的记录目录。
只运行一次 `cargo test --workspace --locked --release --test m4measure_tui -- --ignored --exact t10s2c_b7_loaded_variance_study --nocapture`。
每臂 8 对不限速输入，每次每尺寸至少 7000 次。保留 `perturbation-loaded-study-1000.json` 的全部臂、分组速率、`study.rows` 和 `study.variance`，研究的 `verdict` 为空。
每尺寸按臂分别算对数比的均值和样本方差，W 为六个样本方差的均值，B = max(0, 六个均值的样本方差 − W/k)。
研究和正式行都列出六个均值、W、B 和是否 B > W。方差分量只供诊断，B > W 不再叫停，进程间差异已计入 s。
主控记录研究数据及设计依据。若真实降幅 2% 时判为 `WITHIN` 的估计概率仍低于 50%，不启动带载正式行，由主控先决定开销更低的捕获方案。
否则，主控在同一次提交中固定 k 和输入数，另开记录目录，在安静、隔离的机器上仅跑一次带载正式行。研究数据不计入正式行。

**据以固定 k 的研究（2026-12-27）。** 提交 `M4-T10: S2-C C2 fix 8` 的树，release 小项目，19:23:04Z 到 20:08:45Z，持测试槽、共享测量锁与测量标记；开始和结束时 1 分钟负载均值为 0.79、1.23，期间有智能体会话在读文件，没有构建和测试。
k=8，每次每尺寸 7002、7003 次。记录 `.hoh-dev/m4t10/b7/study2/t10s2c_b7_loaded_variance_study/perturbation-loaded-study-1000.json`，sha256 `dffb11466ab929e9d370661d50a35605e94d38d1eed901418253abc5c63c5c7f`。

| 尺寸 | 六个进程的均值 m_i（ln(关/开)） | 进程内 W | 进程间 B | 均值 | 上界（限 0.0513） | 前 4 对的上界 |
|---|---|---|---|---|---|---|
| 80×24 | 0.0230, 0.0322, 0.0117, 0.0093, 0.0157, 0.0173 | 0.00140 | 0 | 0.0182 | 0.0251 | 0.0266 |
| 180×40 | 0.0125, 0.0182, 0.0090, 0.0097, 0.0139, 0.0286 | 0.00089 | 0 | 0.0153 | 0.0213 | 0.0254 |

按这些方差模拟（每格 20,000 次），真实降幅 2% 时判为 `WITHIN` 的概率：k=8 用表中的方差，两尺寸都约 100%；k=4 用前 4 对重新估计的方差，为 89% 和 99%；真实降幅 5.01% 时都约 5%。取 k=8：它对两种尺寸都更有把握。k=4 与 k=8 的次序都抵消二周期与四周期，k=8 还抵消八周期（D3）。
输入数保持 7000：180×40 最慢的一次附着 1708 次/秒，80×24 为 2978 次/秒，最长转发间隔上界 62.6 ms，没有一次附着被拒绝。

**两次历史研究（修订前，仅供设计机制参考，未据此选定新设计的 k）。** 2026-12-24，release 小项目，在测试槽内串行运行 `t10s2b_b7_quiet_variance_study` 和
`t10s2c_b7_loaded_variance_study` 各一次。每尺寸每组至少 1000 个输入。两项均只取臂数据，不出判定。安静指没有实验事件负载，
两次研究均在其他工作并行时测得，机器未隔离。安静行首尾的 1 分钟负载均值为 10.68 和 6.75。
以下和 joint3、relround1 一样只供设计使用。表内为逐对降幅（%，保留三位小数），带载每行依次为该进程对的 8 组，统计用未舍入的值。

| 场景 | 尺寸 | 降幅（%） |
|---|---|---|
| 安静 | 80×24 | 6.854, 6.553, 9.765, 2.111, 5.142, 28.263, −1.369, 9.556, 8.548, 4.939, 2.427, 7.794 |
| 安静 | 180×40 | 12.775, −5.747, 10.845, 4.309, 17.291, 23.851, 2.019, 10.061, 11.476, −0.025, −1.073, 5.982 |
| 带载 1 | 80×24 | 5.319, 9.395, 10.052, 15.438, 19.681, 3.032, 5.092, −10.312 |
| 带载 2 | 80×24 | 1.223, −5.454, −9.846, −10.756, −0.233, 3.850, −2.162, 8.973 |
| 带载 3 | 80×24 | −6.075, −7.939, −2.213, 2.428, −13.210, −0.030, 0.306, −7.107 |
| 带载 1 | 180×40 | 15.533, 16.846, 31.794, 10.773, 25.702, 27.670, −0.686, 22.206 |
| 带载 2 | 180×40 | −10.732, −4.001, −21.843, −11.058, 0.196, −9.412, 5.782, −4.029 |
| 带载 3 | 180×40 | 14.669, −18.505, −13.498, −6.648, −23.771, 6.797, −15.237, 7.435 |

安静行两个尺寸的平均降幅为 7.55% 和 7.65%，样本标准差为 7.31 和 8.38 个百分点。设计时取较大的标准差（且不低于历史 7 个百分点），
在 12、24、36、48 对中选真开销为 2% 时单尺寸判为 `WITHIN` 的概率至少 80% 的最小 n，达不到则取上限。四档分别为 31.53%、52.27%、
67.77%、78.80%。修订 1 沿用 **n=48**，依据是 B3 的上限。12 对耗时 67.19 秒，线性估计正式行约 269 秒。假设独立正态降幅，按单侧 t 界对标准化样本方差的
卡方分布积分，真开销为 0%、2%、3% 时，80×24 的功效依次为 99.87%、87.61%、58.79%，180×40 为 99.24%、78.80%、49.39%。
这些是单尺寸速率的设计估计，不包含 p95 或另一尺寸同时通过的概率。

**同一份安静行研究按修订 2 换算。** 从保留的 12 对原始速率计算，无新增运行或判定。表中的均值、样本标准差均在自然对数尺度，
末列为均值换算的降幅。上表与原有功效数字保留为历史。

| 尺寸 | 逐对 ln(关 / 开) | 均值 | 样本标准差 | 换算降幅 |
|---|---|---:|---:|---:|
| 80×24 | 0.070999, 0.067773, 0.102750, 0.021339, 0.052789, 0.332158, −0.013593, 0.100442, 0.089354, 0.050656, 0.024565, 0.081145 | 0.081698 | 0.086171 | 7.845% |
| 180×40 | 0.136675, −0.055878, 0.114798, 0.044051, 0.189838, 0.272483, 0.020392, 0.106042, 0.121901, −0.000254, −0.010669, 0.061684 | 0.083422 | 0.092508 | 8.004% |

沿用上述独立正态假设和积分法，在对数尺度以 −ln(1 − 真实降幅) 为中心。取较大的新标准差，真实降幅 2% 时四档功效为
29.05%、48.12%、63.02%、74.21%，安静行仍取上限 48 对。此时真实降幅为 0%、2%、3% 的单尺寸功效估计，
80×24 依次为 99.22%、79.35%、50.24%，180×40 为 98.38%、74.21%、45.74%。

**历史带载研究（跨进程配对）。** 带载按尺寸分别看开记录、关记录的速率和成对降幅。预设的进程内方差 W 是三个进程（或进程对）各 8 次重复的样本方差的平均，
进程间方差分量为 max(0, 三个均值的样本方差 − W/8)。下表报告两者的平方根，速率用输入/秒，降幅用百分点。

| 尺寸 | 开记录，进程间 / 内 | 关记录，进程间 / 内 | 降幅，进程间 / 内 |
|---|---:|---:|---:|
| 80×24 | 122.73 / 154.16 | 26.33 / 173.77 | 5.47 / 7.17 |
| 180×40 | 122.51 / 107.26 | 113.98 / 164.59 | 14.02 / 11.21 |

180×40 的开记录速率和配对降幅都显示进程间波动更大。只有三个独立进程对，不能把 3k 组当作独立样本，故按 B5 停止。
旧研究用 k=8（每臂 8 次不限速附着），六臂耗时 1511.54 秒。修订 1 已取代这种跨进程配对。

**正式尺寸的探测（S2C1-R2，`t10s2c_the_rounds_sizes_on_a_small_project_are_recorded`，`#[ignore]`）。** 组件会话换成本轮自己的尺寸（100 MiB、每个尺寸 1000 个输入、
10.5 s 静置），在小项目上以 release 运行一次，只记录 `t10-block-1000.json`：正式运行之前看定时输入迟到多少、负载是否仍盖住它们。盖不住时增加事件数；每秒 40 个、
30 ms、输入数与各界限不变。它不含百万事件的历史，不能代替本轮。

## W2 增量合并窗口

M4-T10 S3-A P2 按 ADR-042 W2 判定 `tui-block` 的 `windows` 组件。只在完整轮次由 `tui_setup.py` 给既有
Commander 计划增加只读 `-windows` 任务，由独立的 Codex 成员 `t10windows` 执行，结果写到 `t10-windows-result.jsonl`。
驱动按成员名聚焦 `t10reader`，其最新 Attempt 仍属于 Tool。
只读 Tool 的 Attempt 结束后，任务处于 IMPLEMENTED，满足不了任务依赖要求的 ACCEPTED。
两个任务都直接进入调度。窗口任务逐个尺寸等待驱动的 `burst-<尺寸>.on`。本轮观察到该次负载的第三个事件才写出此文件。
`t10_codex` 沿用 0.174.0 的握手和 commentary 帧，Tool 脚本和 `tool.jsonl` 保持原样。
两个尺寸各在本次 burst 中发 20 轮，间隔 100 ms。每轮在 +0、+25 ms 发 8192 B 的增量，+30 ms 完成。
另一项在 +35 ms 发 1024 B，+95 ms 完成。最后用两项的连续增量和完成分别触发换块与结束。每项都有开始，
增量以 LF 结束，完成全文与增量拼接结果相等。调度延迟可能拆开一个项，或使其在计时器到期前结束。

只有完整测量轮次为该项目的 host unit 设置 `HOH_LOG_MERGE_WINDOWS=1`，轮次记录的 `chain.merge_windows` 标明选择。
host 启动时只认精确值 `1`，默认关闭。启用时在 host.log 说明一次，每次非空取出写一行 `ui.normalizer.flush`。
行内为 host 的 pid、start、boot、时间命名空间、Attempt、原生流、原生块键的 SHA-256、流内序号、
原始字节区间 [first,last)、开闭时间、字节数、最后一份字节数、原因和丢弃标记。行内没有正文或正文摘要。
每行小于 4096 B，使用原有 host.log 的 8 MiB × 5 轮换。短窗口也会写行，可能淘汰既有诊断。缺行不能补算。
100 MiB Tool 块本身为零行。若没有待合并文本，结束快照独有的后缀立即发布，无窗口也无诊断行。本轮不发送这种后缀。

`tui_windows.py` 将本次执行的计划摘要、已绑定的 replay 摘要、项目、Run、任务、Attempt、epoch、规格、
主机身份与轮换段绑定在 `m4/tui-windows/record.json`。三个文件各至多 2 MiB。按登记路径与摘要重读
`sends.jsonl` 的计划和实际发送、`takes.jsonl` 的 host 原始行及 `messages.jsonl` 的独立 SSE 已提交消息投影。
仅保留已核对的合成文本。独立流逐片核对摘要，完整结束时逐字节比对发送全文。每项的窗口须按顺序连续覆盖全文，
边界对齐增量。每窗都要满足时长 ≤50 ms、字节数减最后一份 <16 KiB。超限分别为 `WINDOW_TIME`、`WINDOW_BYTES`。
开闭读数须在对应发送和已提交字节的首次读取之间。相邻窗口只要求开启读数非递减，允许先收到新帧再取出上一窗。

逐窗核实原因。`size` 达到 16 KiB，`time` 未达到且持续至少 40 ms。`boundary` 须有换块，`end` 须有该项的完成帧。
丢样、错序、原因失实、身份或内容不符为 `OBSERVATION_INVALID`。按尺寸记录四种原因的次数和命中计划的项数。
每次负载的 20 个大小项至少 10 个以 `size` 关闭，20 个时间项至少 10 个以 `time` 关闭，另需至少一次 `boundary`。
未达到任一项即 `FAIL / STIMULUS_MISSED`，保留计数。刺激命中数不影响逐窗上限。
这里不宣告工具、决策和验收事件计数或整条 AC 通过。旧的 S0 纯函数仍按其输入模型测试，正式轮次采用 W2 的触发语义。

## 慢客户端对 `t10-slow`（M4-T10 S3-A R6，`m4_measure slow`、`slow_round.py`、`slow_judge.py`）

对应 AC-064-01 的“慢客户端不阻塞”。只记录：`gate` 为 false，`mode` 为 `component`，不改 `derive.REQUIRED`，也不代替 TEST-064-05 的既有各行。
本轮（`tui_round.pair`）在判定与 `detach_judge` 之后、取消 Run 与停 host 之前调用它，结果是记录里的子句 `slow`。

**在本轮里。** 只有本轮到此没有失败、驱动退出为 0、绑定有效、关键事件的刺激已开启时才启动；余下的时间不足 110 s 时为 `NOT_RUN / ROUND_BUDGET`。次序：

1. 账本里除 host、事件流、Run、一次性 Git 与 Reviewer 的占位之外，每一项都停止并重新读回为已结束，驱动、代理与 TUI 的进程都不在了，否则是步骤 `over` 的失败。
2. 证据清单的 `exec_id` 就是本次执行的，否则是步骤 `execution` 的失败。
3. 记下两侧共有的东西（`chain.standing`）：host 的 pid 与 start_time、可执行文件、Run 编号、克隆目录、slice；Run 是 `RUNNING`，slice 在规定之内。这一对之后再读一次，有一项不同就是步骤 `standing` 的失败。
4. 本轮自己的事件流在这里切断（`cut_events`）：读者结束，host.log 里恰好多出一行 `sse.stream_ended`，发送数不少于读到的帧数，由本轮认领（`chain.cut`）。
   已测两轮的见证在此之前就已绑定。切断之后要看的事件改由 `GET /v1/runs/{run}/events` 按类型读。这一对结束后从当时的水位另开一条流，供取消使用，原始文件是另一个。
5. 负载：第二个客户端再发一次 STEER（`P4STEER0003`），Commander 只建一个只读 `researcher` 任务 `<Run>-slow`，没有依赖。它的 Attempt 写出 `t10-slow-ready.jsonl`，之后的占位、放行、记录与账是
   `t10-slow-burst`、`t10-slow.release`、`t10-slow.jsonl`、`t10-slow.json`，burst 编号 3；已测两轮的文件和编号都不再使用。进程与 `/proc` 的核对同事件子句。
   派发没有来（被拒、没有等到 Attempt、或回答的是别的任务）是 `CLONE_LOAD_UNAVAILABLE`：不发第二次，不换 Run。

这一对里抛出的任何错误都使本轮失败，客户端与负载由本轮的账本停止；`slow` 自己的 `FAIL` 只记录。

**入口。** `slow_round.measure(p, ledger, evidence, end, host=…, run=…, start=…)`：host 的事实（`project`、`pid`、`start_time`、被测的 `m4_measure`）、
Run，和启动负载的 `start()`。`start()` 返回负载的 Attempt 编号与 `finish`；`finish()` 等到该 Attempt `SETTLED`、负载的每条命令都有结果，返回
`{asked, seen, record, ledger}`（与 `CloneChain.ask_burst`、`agent_of` 的事实同形）。`steer`：要来负载的那条命令，有的话写进 `said`；`look`：每次等待都看一眼的东西（`Guard.look`）。本模块不建 Run，不停 host，只关闭自己开的流。客户端是调用者账本的一个子账本。

**顺序。** 客户端经 `getRun` 读水位 A，在 TCP 上开两个互相独立、不带过滤的 `GET /v1/events?after=A`：`fast` 与 `slow`。`slow` 在连接之前设
`SO_RCVBUF` 为 32768，记下内核给出的大小。两个流都得到 200 与 chunked、并在 host 的描述符里找到对端之后才启动负载：10,000 行，每行 8192 字节，每秒 100 行。
`fast` 上第一个完整标记之后 10 s，`slow` 停止一切读取 30 s，都按 CLOCK_MONOTONIC 的绝对时刻。负载结束后由 `getRun` 读 H，再读一次得 E，两个流都读到 E；
第三个新连接 `reference` 从 A 重放，直到 host 的 `: upto` 标记不小于 E。最后依次关闭 `reference`、`fast`、`slow`，每次关闭认领 host.log 里恰好一行新的 `sse.stream_ended`。
客户端退出后，它的 scope 与 unit 由子账本停止并读回，然后才绑定和判定。

| 文件（`m4/t10-slow/`） | 内容 |
| --- | --- |
| `<流>.jsonl` | 首行为连接（两端地址、描述符、inode、接收缓冲）；其后 `["r", 开始, 返回, 字节数或负的 errno]` 为每次读取，失败与超时也在内；`["f", 序号, seq, 第几次读取, 戳]` 为每个完整帧，戳在解码之后、处理之前；`["p", 停, 续]` 为暂停；末行 `["e", 读取数, 帧数, 原始字节数, 原因]` 说明到此为止 |
| `<流>.bin.gz` | 收到的原始字节，应答头在内；请求与令牌不在内。记录里的摘要与长度是压缩之前的 |
| `pressure.jsonl` | 从暂停前 0.5 s 到之后 3 s，每 200 ms 一个样本：`/proc/net/tcp` 中这两条连接两端的原始行、客户端与 host 的描述符此刻指向的套接字、两者的网络命名空间、host 的 start_time，以及 FIONREAD（不取走字节）。过了自己的时刻 100 ms 还没结束的样本记 `late`，下一个在它结束之后整整 200 ms 才开始。末行 `{"samples": 个数}`，中途出错也写 |
| `load.json` | 负载进程自己的记录、`/proc` 对它的说法和它的发送账；由 STEER 要来的负载另有放行所依据的那一条 `attempt.tracking`（`seen.tracking`：`seq`、`cgroup`） |
| `driver.json` | 客户端的退出码；放行之前管理器读回、并与它的 `ready.json` 相同的 pid 与启动时间（`client`）；它的 scope、unit 最后一次读回是否已结束 |
| `result.json` | A、H、E 与最后的水位（各带请求时刻与返回时刻）、三次关闭、期间 host.log 的全部 `sse.stream_ended` 行 |

**判定（`slow_judge.py`）。** 不取客户端的任何结论：从原始字节重新解码每个流，帧落在带来它最后一个字节的那次读取上，延迟是那次读取之后的戳减去负载账里的 emit。

- 全部 10,000 个样本都算，`fast` 的 p95 ≤ 500 ms，否则 `LATENCY`；`slow` 的 p95 只记录，没有上限。
- `reference` 到 E 为止是 A+1、A+2、……、E，没有空洞，否则 `STREAM_DIFFERS / MISSING`。产品只有一处 `INSERT INTO events`（`persistence/writer.rs` 的 `insert`），
  编号在写入事件的同一事务里取得（`AUTOINCREMENT`，回滚时归还），事件不删除，不带过滤的 `/v1/events` 不跳过任何一条。它的 `: upto` 自成一块，紧跟在所覆盖的最后一条之后，且不小于 E。
- H 与 E 都不小于发出该次请求之前任何一个流已经收到的 seq，否则 `STALE`：过早的 E 会把已经看到的差异截掉。
- `said` 带 `steer` 时，`reference` 里 STEER 类输入的 `input.accepted` 与 `input.queued` 各恰好一个，都是这条命令的；`decision.applied` 恰好一个，由这次输入的唤醒引起，恰好建出
  `<Run>-slow` 一个任务；四者依次早于负载的第一行，且负载的每一行都属于这个任务。否则是 `OBSERVATION_INVALID`，`code` 为 `STEER`、`DECISION` 或 `FOREIGN`。
  负载的 Attempt 在 H 之前 `SETTLED`，本来就要求。验收事件只计数，不要求。
- 身份在入口核对（DC-S3A-P5B 修正 4）：凡用作证据的事件，它顶层和载荷里带的每一个 Run、Attempt、Task 名字都必须是所问的那一个，应有而没有也拒绝（`FOREIGN`）。
  `getRun` 的应答、命令的 202 应答、切流之后事件页的每一条、负载自己的记录、客户端的 pid 与启动时间（`result.json` 对 `driver.json`）同样如此。
  带 `steer` 时，该 Attempt 的 `attempt.tracking` 在 `reference` 里恰好一条，就是放行所依据的那一条。
- 每个负载标记的 `native_item_id` 是该次负载自己的第 k 条。三个连接都一样的、其他事件载荷的改动，这里看不出来：那由产品自己的 HTTP 与存储测试负责。
- 三个流到 E 为止逐个相同（seq、整行数据的摘要、次序），重复、倒序、缺少、多出都是 `STREAM_DIFFERS`，不排序也不过滤。三个流里都没有的标记是 `SAMPLE_LOST`。
- 暂停不少于 30 s，从第一个完整标记后 10 s 起（至多晚 1 s），整个落在负载的首末 emit 之内，其间没有一次读取，之后在同一连接上继续。
- 压力：暂停之内至少两个相邻样本，host 端 `timer` 为 04（零窗口探测）且 `tx_queue` 非零，客户端未读字节非零、不变、与行内的 `rx_queue` 相等，而 `fast` 在两者之间有新标记。
  整个暂停都有样本：从开始到结束，相邻两个的开始时刻相差不超过 1 s，两端也一样，否则 `HOLE`。
  从开始到读完两个队列（`unread` 的末尾）都在暂停内的样本才算在内；其后读取的进程身份不受此限，每一行都核对。
  未读字节在暂停中变少就是 `HIDDEN_READ`。套接字、进程或命名空间不同是 `FOREIGN`。没有压力是 `NO_PRESSURE`，不是通过。
- 每个流自己的计量：`max_pending_items` ≤ 500，`max_pending_bytes` ≤ 1048576，`oversized_events` 为 0，否则 `PENDING_BOUND`。计量含正在发送的一项，所以峰值小于该流收到的最大一帧、
  或发送数与它读到的对不上，是 `OBSERVATION_INVALID / GAUGE`。“正在发送的一项计算在内”由产品自己的测试断言：
  `crates/hoh-app/tests/ui_queries.rs`，`+ in_flight_bytes` would leave only the small trailing frame 一处；这里只能查出小于最大一帧的峰值。
- 每个文件都证明自己完整：末行的个数与内容一致，否则 `TRUNCATED`。写入、落盘失败或读取线程没有正常结束，都是 `result.json` 的 `error`。
- 长度为 0 的 chunk 是 host 结束了应答，连接还在也是 `ENDED`：我们的关闭不会带来它。
- 客户端退出码为 0，它的资源全部读回为已结束，否则 `CLIENT` 或 `NOT_ENDED`。

它负责的是产品、机器或这次运行的故障：丢事件、流中断、进程死亡、证据被截断，都不能得到 PASS。客户端自己是否照它说的读取、打戳和关闭，由它的单元测试（`E/slow.rs`）和审查保证，
判定器不从记录里识别一个被改过的客户端。

任何证据缺失、残缺或属于别的运行都是 `OBSERVATION_INVALID`，带 `code`，不给数字。文件先连同摘要绑定，`slow_judge.read(evidence, said)` 从绑定的字节重算，与记录里的决定不同即拒绝；
`said` 是调用者自己的执行、Run 与 host，写入和读回时都拿它比较，不取记录里的。
没有走到结尾的一对记为 `NOT_RUN / SLOW_ROUND`，带步骤，异常照常抛给调用者。

小项目上的一行（release 构建，约三分钟，需手动运行）：
`cargo test --release -p hoh-app --test m4measure_tui -- --ignored --exact m4measure_t10::slow::t10s3a_a_slow_client_holds_up_no_other_on_a_small_project`。
它的负载由现有 appender 发出，没有 STEER。整轮带这一对的是 `t10s3a_key_boundaries_on_the_small_project`。两者都是组件证据，百万事件克隆上的正式运行为 `NOT_RUN`。

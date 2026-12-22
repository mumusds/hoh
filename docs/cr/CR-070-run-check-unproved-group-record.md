# CR-070 · run_check 对 GroupNotProved 写非 PASS 执行记录并保留 note

ID：CR-070
状态：DRAFT
批准人：待两名互补的非 Claude 独立审查后，由 lead 依 CR-003 D1 批准并重锁
日期：2026-12-22
类别：CR-003 D1（修正受锁工具的缺陷，只加严）
基线：`task/M4-preqa-pk10` 起点 `81c950dc5`（第 48 版）
依据：COMMON-TERMGROUP-RECORD（CR-069“未纳入”第 2 项），含 PK9-R-250 与 P9F2-Q3；lead 裁定 CRB-1（选项 R1）；REQ-052 行为 5（执行记录的内容，即每次执行都有执行记录）；CR-069 第 7 节（`execute()` 的结果排序）与“调用方与契约”。修复 1：PK10 半 A 审查 PK10-R-100～104 与 lead 裁定 P10-R1（R1-a、R1-b，并入 R-103、R-104；R-102 记入待办）。

## 问题

CR-069 之后，`tools/common.py` 的 `terminate_group()` 返回它达到的结果（CR-069 A1-1）：P1 的 `proved empty` 证明原组已空；P2 的 `killed, no member seen` 与 NO PIN 的 `nothing sent, no member seen` 只是扫描未见成员，不是证明。三者都达不到时抛出 `GroupNotProved`（`common.py:67`），它不是 `OSError`：例如 P1 未能证明组已空，或 P2、NO PIN 的扫描仍看到组内有进程。P2、NO PIN 正常返回时没有 `GroupNotProved`，不在本 CR 内（其剩余限制见 CR-069 的 PK9-R-202、PK9-R-203）。下文“组未被证明为空”专指出现了 `GroupNotProved`。

`execute()` 只在超时清理中直接抛出它：清理期间没有记录到信号时原样抛出（`common.py:358-366`）。其他路径上，它和清理期间记录到的信号都作为 note 附在在途异常上（`common.py:362-366`、`375-385`）。

`tools/run_check.py`（`81c950dc5`）只捕获两类异常：`OSError` 记 127（`:67-68`），`(KeyboardInterrupt, Terminated)` 记 130 或 127（`:69`）。由此有三处缺陷：

1. 超时清理抛出的 `GroupNotProved` 没有被捕获。`run_check` 以 traceback 和退出码 1 结束，`execution.json` 不写（`:80-86` 被跳过）。这样不会成为 PASS（P9-Q4 接受为 fail-closed），但这次执行没有记录，违反 REQ-052 行为 5；组未被证明为空的原因也只留在 traceback 里。
2. 信号路径记 130，但在途异常上的 note（`GroupNotProved: …`、`Terminated: …`）哪里都没有写，只读记录的人看不出组未被证明为空（PK9-R-250）。
3. 启动之后的 `OSError` 同样带着这些 note，`run_check` 只把 `str(exc)` 写进 `stderr.log`，note 丢失。这与第 2 处是同一类缺陷，按同一规则处理（见“决定”第 3 条）。

红测在 `ce47e73ac`（`81c950dc5` 加红测提交；`tools/run_check.py` 与 `81c950dc5` 相同）上观察到下列事实，记录在 `.hoh-dev/self-tests/m4-preqa/pk10/`：
- 计划检查的组成员收不到 SIGKILL（`tests/bundle/test_tools_pk9.py` 的 `deny_member_kill` 截获，不是真的杀不死的进程），`--timeout 3`（证据驱动；测试用 5 s）。以 `run_check.py` 自己的最后一行 `sys.exit(main())` 结束的驱动退出码为 1，stderr 是 `common.GroupNotProved: process group N not proved empty within 0.5 s of SIGKILL …; members [M]` 的 traceback；证据目录里只有 `artifacts`、`stderr.log`、`stdout.log`，没有 `execution.json`（`red-driver.txt`）。
- 同样的检查在成员出现后收到 SIGTERM：退出码 130，`execution.json` 为 `exit_code=130`、`started=true`，`stderr.log` 为空，没有 note。
- `RunCheckRecord` 的四项测试全部失败，失败原因与上面一致；同一模块已有的 46 项测试通过。

修复 1（PK10 半 A 审查，`6fe569719`）又发现两处：

4. **存活成员覆盖已追加的 note（PK10-R-100）。** `execute()` 以 `wb` 打开 `stderr.log`（不是 `O_APPEND`），命令及其成员继承这个描述符，偏移是它们自己的。`append_notes` 经另一个描述符追加 note，不推进成员的偏移。组未被证明为空时，存活成员在追加之后、`ref_for` 之前经继承的 fd 2 写入，就会覆盖 note：记录为 130，摘要校验通过，note 丢失。审查者用真实的 NO PIN 组复现了三次；若成员在记录之后才写，摘要不再相符。
5. **其他在途异常（PK10-R-101）。** 在途异常不是 `OSError`、`KeyboardInterrupt`、`Terminated` 或 `GroupNotProved`，却带着 `GroupNotProved` note 时（审查者在 `communicate` 中注入 `RuntimeError`），异常逃出 `main()`，没有 `execution.json`，`stderr.log` 为空。

修复 1 的红测在 `6fe569719` 加红测上运行，记录在 `.hoh-dev/self-tests/m4-preqa/pk10/fix1/`：成员在 `stderr.log` 出现 note 之后经 fd 2 写入，`run_check` 在这次写入之前不计算任何摘要；最终 `stderr.log` 没有 note，而 `release_gate.verify_ref` 校验记录中的摘要通过（`red-R1a.log`）。注入 `RuntimeError` 的执行逃出 `main()`，没有 `execution.json`（`red-R1b.log`）。

## 决定（lead 裁定 CRB-1，选项 R1）

只改 `tools/run_check.py`。

1. **捕获 `GroupNotProved`。** 记录写法沿用既有代码路径：执行后重新校验候选、收集声明工件、`atomic_json` 写出 `execution.json`，`run_check` 返回非 0。
   - `started` 取真实值，即 `on_spawn` 通知的值。
   - `duration_seconds` 取真实时长。`execute()` 抛异常时不返回时长，所以从调用 `execute()` 之前开始计时。记录的时长因此与 `started_at`/`finished_at` 一致，满足 `tools/release_gate.py:175-176` 的一致性规则。
   - 退出码沿用既有含义。`execute()` 只在超时清理中、在截止时间或之后直接抛出 `GroupNotProved`，所以已启动且耗时不少于超时值时，判定为超时清理：`exit_code=124`、`timed_out=true`，`run_check` 返回 124。这一判定依赖一个前提：`execute()` 直接抛出 `GroupNotProved` 的地方只有超时清理（CR-069 第 7 节）。将来若有其他直接抛出的来源，耗时达到超时值并不能证明发生了超时清理，应由 `execute()` 传递超时来源（PK10-R-102，记入待办）。
   - 其他情况（今天的 `execute()` 不会产生）是“启动之后执行失败”，按启动之后的 `OSError` 那一行记录：`exit_code=127`、`started=true`、`timed_out=false`（`run_check.py:67-68`，`tests/bundle/test_tools.py` 的 `test_052_04_io_failure_after_spawn_does_not_claim_not_started`）。`run_check` 按既有映射返回 1（`:111`）。`started=true` 使它不会被读成“未启动”（`release_gate.py:90-95` 的 `execution_start_consistent`；`scripts/product/traceability.py:403`）。
   - `stderr.log` 追加一行 `GroupNotProved: <消息>`，其后是该异常携带的每一条 note。例如超时清理之后、`execute()` 的外层处理之前记录到的信号，按 CR-069 A1-4 写为 `Terminated: <信号>`。按 CR-069 第 7 节，此时在途异常仍是结果，所以退出码仍为 124，不改为 130。
2. **信号路径。** 退出码不变：已启动为 130，未启动为 127。在途的 `KeyboardInterrupt`/`Terminated` 携带的每一条 note 都追加进 `stderr.log`。
3. **启动之后的 `OSError`。** 退出码不变（127，`started` 取真实值）。`stderr.log` 仍先写 `str(exc)`，之后追加该异常的每一条 note。lead 裁定 R1 的字面只点名信号路径；这一条是同一规则用于同一类缺陷，可单独撤回（一个代码块和一项测试）。
4. **格式。** 每条 note 单独成行，追加在原有内容之后；原有内容不以换行结尾时先补一个换行。以 UTF-8 写入（`backslashreplace`）。记录中 `stderr` 的 sha256 是追加之后的摘要；组未被证明为空时，是第 6 条快照发布之后的摘要。
5. **不改的内容。** `contracts/execution.schema.json` 不加字段，note 只写进记录已引用的 `stderr.log`；`tools/common.py`、检查计划、发布政策、`tools/release_gate.py`、`scripts/product/traceability.py` 都不改。
6. **快照（修复 1，lead 裁定 R1-a，PK10-R-100）。** 组未被证明为空的每条路径上（直接抛出 `GroupNotProved`，或在途异常带着 `GroupNotProved` note），`run_check` 在任何 `ref_for` 之前发布两个日志的快照：`stdout.log` 与 `stderr.log` 各读一次当前内容，以读取那一刻看到的大小为界，不等待仍在写的进程给出 EOF；写进同一目录下的新临时文件，只在 `stderr.log` 的快照之后按第 4 条追加 note；flush、fsync 之后用 `os.replace()` 放到日志路径上。存活成员继续写的是旧的、已解除链接的 inode，记录引用的文件及其 sha256 此后不会再变。目录项随后由 `atomic_json` 写 `execution.json` 时对同一目录的 fsync 落盘。快照文件的权限是 `mkstemp` 的 0600，与 `execution.json` 相同。发布失败时删除临时文件，异常照常抛出。没有出现 `GroupNotProved` 的路径（组由 P1 证明为空，或 P2、NO PIN 正常返回）不变，结果与修复前逐字节相同：有 note 时原地追加（第 2、3 条）。
7. **其他在途异常（修复 1，lead 裁定 R1-b，PK10-R-101）。** 启动之后逃出 `execute()` 的任何 `Exception`（不是其他 `BaseException`），只要带着 `GroupNotProved` note：按第 6 条发布快照，`stderr.log` 先追加一行 `<异常类型名>: <消息>`，再追加它的每一条 note；记 `exit_code=127`、`started=true`、`timed_out=false`，`duration_seconds` 取真实时长（同第 1 条）；照常打印记录引用，`run_check` 返回 1。`KeyboardInterrupt` 与 `Terminated` 仍按第 2 条记 130。不带 `GroupNotProved` note 的异常不变：照旧逃出，`run_check` 以 traceback 和退出码 1 结束，没有记录（见“未纳入”）。

## 这样写出的记录不会成为 PASS

- `tools/release_gate.py`：`:171` `need(not execution['timed_out'], '…: command timed out')` 拒绝超时记录；`:172` `need(execution['exit_code']==0 or check['status']=='DEGRADED', '…: command failed')` 拒绝 124、127、130；`:153` 要求检查状态为 PASS（只有 degradable 检查可为 DEGRADED，而 DEGRADED 仍要求诊断与原因）。
- `scripts/product/traceability.py` 的 `outcome()`：`timed_out` 为 FAIL/TIMED_OUT（`:380-381`），先于其余各条。其余情况先判断合规的 DEGRADED（`:388-391`：检查在政策中 `degradable`，有带依据的 DEGRADED 行，没有 FAIL 行，日志或工件非空，记录完整），成立时结果为 DEGRADED，仍不是 PASS；否则 130 为 FAIL/INTERRUPTED（`:405-406`），已启动的 127 为 FAIL（`:409`）。`exit_code` 非 0 的记录不会进入 PASS 分支（`:392-399`）。
- `run_check` 自己的退出码非 0（124、130 或 1）。
- 改动之前，直接抛出的 `GroupNotProved`（超时清理）和带 `GroupNotProved` note 的其他在途异常（第 7 条）没有记录（证据缺失，同样不是 PASS）；信号路径与启动之后的 `OSError` 路径原来就有记录，缺的是 note。改动之后都是可见的非 PASS 记录，原因写在 `stderr.log` 里。没有删除、跳过或放宽任何 AC、TEST、阈值、检查或门禁，只是加严。

## 受锁文件与不变内容

受锁文件只改 `tools/run_check.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。新增的测试是 `tests/bundle/test_tools_pk9.py` 的 `RunCheckRecord`（八项：最初四项，修复 1 加四项），已有测试与断言都没有改动。修复 1 给两个测试辅助函数各加了一个可选参数，默认行为不变：`member_leader_argv` 的 `member`（组成员的脚本，默认 `MEMBER`），`RunCheckRecord.runcheck` 的 `before_hash`（`run_check` 每次调用 `ref_for` 之前运行的同步点，不作判定依据）。

## 是否属于 CR-003 D1

是。本 CR 补齐受锁工具缺失的执行记录与原因（REQ-052 行为 5），满足 D1 的四条：
1. 修正规格与实现之间的不一致。
2. 不删除需求或 AC，不改 required/degradable，也不改 release_targets。
3. 不放宽任何门禁、检查或证据规则，只加严。
4. 不改变 CONTRACT 的架构与交互决定。

本 CR 服务于 REQ-052（冻结候选与证据）；与 REQ-069（交付真实性：未通过绝不称完成）一致。

## 验证与批准

- **红测：** 见“问题”，在 `ce47e73ac`（`81c950dc5` 加红测）上运行。
- **修复后应满足（结果见 PK10 报告与审查记录）：**
  - `RunCheckRecord` 八项通过，各连续运行 20 次。
  - `test_tools_pk9.py`、`test_tools.py` 整模块通过。
  - 驱动在同一场景下退出码为 124（超时）或 130（信号），写出 `execution.json`，且 `stderr.log` 含 note。
- **变异（在临时副本中运行，之后用 `git checkout` 恢复）：** 每个变异都应使所列测试按名失败。
  - 去掉 note 的追加：`test_pk10_run_check_records_an_unproved_timeout_cleanup` 与另外三项。
  - `GroupNotProved` 路径在写出记录之前返回：`test_pk10_run_check_records_an_unproved_timeout_cleanup`。
  - 所有 `GroupNotProved` 都判为超时：`test_pk10_run_check_records_an_unproved_group_outside_the_timeout_cleanup`。
  - 信号路径不写 note：`test_pk10_run_check_keeps_the_notes_of_an_interrupted_cleanup`。
  - `OSError` 路径不写 note：`test_pk10_run_check_keeps_the_notes_of_a_failed_execution`。
  - 修复 1：不发布快照，改回原地追加：`test_pk10_run_check_records_logs_a_surviving_member_cannot_change`。
  - 修复 1：快照在 note 之前取（note 追加到旧 inode，发布的快照没有 note）：`test_pk10_run_check_records_logs_a_surviving_member_cannot_change` 与其他组未被证明为空的测试。
  - 修复 1：`os.replace` 改为复制进同一 inode：`test_pk10_run_check_records_logs_a_surviving_member_cannot_change`。
  - 修复 1：去掉第 7 条的捕获：`test_pk10_run_check_records_another_exception_that_carries_an_unproved_group`。
  - 修复 1：只保留异常的第一条 note（审查者的变异 E，PK10-R-103）：`test_pk10_run_check_keeps_every_note_of_the_cleanup_in_order`。
- **本分支：** 保留 DRAFT 和原锁，bundle 只报告 `tools/run_check.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-070-run-check-unproved-group-record.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后按确切路径删除副本。该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动检查进程的记录路径，属于进程生命周期变更。由两名互补的非 Claude 审查者独立审查，之后由 lead 在审查记录提交中批准并重锁（第 49 版；若 CR-068 先合入则为第 50 版）。

## 未纳入

- 正常结束后组里留下的成员（COMMON-TERMGROUP-NORMAL，CRB-3）与每个检查命令一个 cgroup（COMMON-TERMGROUP-CGROUP，CRB-4）：按 lead 裁定记为限制。
- 启动之后的 `OSError` 路径把 `stdout.log` 清空、用 `str(exc)` 覆盖 `stderr.log`；信号与 `OSError` 记录的 `duration_seconds` 记 0。两者都是既有行为，本 CR 不改。
- **快照的限制（第 6 条）。** 组未被证明为空时，记录引用的日志是写记录时取的快照：快照之后存活成员的输出不在其中，它写进旧的、已解除链接的 inode，成员结束后随之释放。快照以读取那一刻看到的大小为界，那一刻正在进行的写入可能只有一部分在其中。这样的记录本来就不是 PASS；结束这类成员属于 COMMON-TERMGROUP-NORMAL/-CGROUP，不在本 CR 内。
- **不带 `GroupNotProved` note 的其他在途异常（第 7 条之外）。** 照旧逃出 `main()`，没有记录，与本 CR 之前相同。
- **PK10-R-102（待办）。** 第 1 条把已启动且耗时不少于超时值的直接 `GroupNotProved` 判为超时，依赖“直接抛出的只有超时清理”这一前提。

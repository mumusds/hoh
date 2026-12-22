# CR-070 · run_check 对 GroupNotProved 写非 PASS 执行记录并保留 note

ID：CR-070
状态：DRAFT
批准人：待两名互补的非 Claude 独立审查后，由 lead 依 CR-003 D1 批准并重锁
日期：2026-12-22
类别：CR-003 D1（修正受锁工具的缺陷，只加严）
基线：`task/M4-preqa-pk10` 起点 `81c950dc5`（第 48 版）
依据：COMMON-TERMGROUP-RECORD（CR-069“未纳入”第 2 项），含 PK9-R-250 与 P9F2-Q3；lead 裁定 CRB-1（选项 R1）；REQ-052 行为 5（执行记录的内容，即每次执行都有执行记录）；CR-069 第 7 节（`execute()` 的结果排序）与“调用方与契约”。

## 问题

CR-069 之后，`tools/common.py` 的 `terminate_group()` 在证明不了进程组已空时抛出 `GroupNotProved`（`common.py:67`），它不是 `OSError`。`execute()` 只在超时清理中直接抛出它：清理期间没有记录到信号时原样抛出（`common.py:358-366`）。其他路径上，它和清理期间记录到的信号都作为 note 附在在途异常上（`common.py:362-366`、`375-385`）。

`tools/run_check.py`（`81c950dc5`）只捕获两类异常：`OSError` 记 127（`:67-68`），`(KeyboardInterrupt, Terminated)` 记 130 或 127（`:69`）。由此有三处缺陷：

1. 超时清理抛出的 `GroupNotProved` 没有被捕获。`run_check` 以 traceback 和退出码 1 结束，`execution.json` 不写（`:80-86` 被跳过）。这样不会成为 PASS（P9-Q4 接受为 fail-closed），但这次执行没有记录，违反 REQ-052 行为 5；组未被证明为空的原因也只留在 traceback 里。
2. 信号路径记 130，但在途异常上的 note（`GroupNotProved: …`、`Terminated: …`）哪里都没有写，只读记录的人看不出组未被证明为空（PK9-R-250）。
3. 启动之后的 `OSError` 同样带着这些 note，`run_check` 只把 `str(exc)` 写进 `stderr.log`，note 丢失。这与第 2 处是同一类缺陷，按同一规则处理（见“决定”第 3 条）。

红测在 `ce47e73ac`（`81c950dc5` 加红测提交；`tools/run_check.py` 与 `81c950dc5` 相同）上观察到下列事实，记录在 `.hoh-dev/self-tests/m4-preqa/pk10/`：
- 计划检查的组成员收不到 SIGKILL（`tests/bundle/test_tools_pk9.py` 的 `deny_member_kill` 截获，不是真的杀不死的进程），`--timeout 3`（证据驱动；测试用 5 s）。以 `run_check.py` 自己的最后一行 `sys.exit(main())` 结束的驱动退出码为 1，stderr 是 `common.GroupNotProved: process group N not proved empty within 0.5 s of SIGKILL …; members [M]` 的 traceback；证据目录里只有 `artifacts`、`stderr.log`、`stdout.log`，没有 `execution.json`（`red-driver.txt`）。
- 同样的检查在成员出现后收到 SIGTERM：退出码 130，`execution.json` 为 `exit_code=130`、`started=true`，`stderr.log` 为空，没有 note。
- `RunCheckRecord` 的四项测试全部失败，失败原因与上面一致；同一模块已有的 46 项测试通过。

## 决定（lead 裁定 CRB-1，选项 R1）

只改 `tools/run_check.py`。

1. **捕获 `GroupNotProved`。** 记录写法沿用既有代码路径：执行后重新校验候选、收集声明工件、`atomic_json` 写出 `execution.json`，`run_check` 返回非 0。
   - `started` 取真实值，即 `on_spawn` 通知的值。
   - `duration_seconds` 取真实时长。`execute()` 抛异常时不返回时长，所以从调用 `execute()` 之前开始计时。记录的时长因此与 `started_at`/`finished_at` 一致，满足 `tools/release_gate.py:175-176` 的一致性规则。
   - 退出码沿用既有含义。`execute()` 只在超时清理中、在截止时间或之后直接抛出 `GroupNotProved`，所以已启动且耗时不少于超时值时，判定为超时清理：`exit_code=124`、`timed_out=true`，`run_check` 返回 124。
   - 其他情况（今天的 `execute()` 不会产生）是“启动之后执行失败”，按启动之后的 `OSError` 那一行记录：`exit_code=127`、`started=true`、`timed_out=false`（`run_check.py:67-68`，`tests/bundle/test_tools.py` 的 `test_052_04_io_failure_after_spawn_does_not_claim_not_started`）。`run_check` 按既有映射返回 1（`:111`）。`started=true` 使它不会被读成“未启动”（`release_gate.py:90-95` 的 `execution_start_consistent`；`scripts/product/traceability.py:403`）。
   - `stderr.log` 追加一行 `GroupNotProved: <消息>`，其后是该异常携带的每一条 note。例如超时清理之后、`execute()` 的外层处理之前记录到的信号，按 CR-069 A1-4 写为 `Terminated: <信号>`。按 CR-069 第 7 节，此时在途异常仍是结果，所以退出码仍为 124，不改为 130。
2. **信号路径。** 退出码不变：已启动为 130，未启动为 127。在途的 `KeyboardInterrupt`/`Terminated` 携带的每一条 note 都追加进 `stderr.log`。
3. **启动之后的 `OSError`。** 退出码不变（127，`started` 取真实值）。`stderr.log` 仍先写 `str(exc)`，之后追加该异常的每一条 note。lead 裁定 R1 的字面只点名信号路径；这一条是同一规则用于同一类缺陷，可单独撤回（一个代码块和一项测试）。
4. **格式。** 每条 note 单独成行，追加在原有内容之后；原有内容不以换行结尾时先补一个换行。以 UTF-8 写入（`backslashreplace`）。记录中 `stderr` 的 sha256 是追加之后的摘要。
5. **不改的内容。** `contracts/execution.schema.json` 不加字段，note 只写进记录已引用的 `stderr.log`；`tools/common.py`、检查计划、发布政策、`tools/release_gate.py`、`scripts/product/traceability.py` 都不改。

## 这样写出的记录不会成为 PASS

- `tools/release_gate.py`：`:171` `need(not execution['timed_out'], '…: command timed out')` 拒绝超时记录；`:172` `need(execution['exit_code']==0 or check['status']=='DEGRADED', '…: command failed')` 拒绝 124、127、130；`:153` 要求检查状态为 PASS（只有 degradable 检查可为 DEGRADED，而 DEGRADED 仍要求诊断与原因）。
- `scripts/product/traceability.py` 的 `outcome()`：`timed_out` 为 FAIL/TIMED_OUT（`:380-381`）；130 为 FAIL/INTERRUPTED（`:405-406`）；已启动的 127 为 FAIL（`:409`）；`exit_code` 非 0 的记录不会进入 PASS 分支（`:392-399`）。
- `run_check` 自己的退出码非 0（124、130 或 1）。
- 改动之前这类执行没有记录（证据缺失，同样不是 PASS）；改动之后是一条可见的非 PASS 记录，原因写在 `stderr.log` 里。没有删除、跳过或放宽任何 AC、TEST、阈值、检查或门禁，只是加严。

## 受锁文件与不变内容

受锁文件只改 `tools/run_check.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。新增的测试是 `tests/bundle/test_tools_pk9.py` 的 `RunCheckRecord`（四项），已有测试与断言都没有改动。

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
  - `RunCheckRecord` 四项通过，各连续运行 20 次。
  - `test_tools_pk9.py`、`test_tools.py` 整模块通过。
  - 驱动在同一场景下退出码为 124（超时）或 130（信号），写出 `execution.json`，且 `stderr.log` 含 note。
- **变异（在临时副本中运行，之后用 `git checkout` 恢复）：** 每个变异都应使所列测试按名失败。
  - 去掉 note 的追加：`test_pk10_run_check_records_an_unproved_timeout_cleanup` 与另外三项。
  - `GroupNotProved` 路径在写出记录之前返回：`test_pk10_run_check_records_an_unproved_timeout_cleanup`。
  - 所有 `GroupNotProved` 都判为超时：`test_pk10_run_check_records_an_unproved_group_outside_the_timeout_cleanup`。
  - 信号路径不写 note：`test_pk10_run_check_keeps_the_notes_of_an_interrupted_cleanup`。
  - `OSError` 路径不写 note：`test_pk10_run_check_keeps_the_notes_of_a_failed_execution`。
- **本分支：** 保留 DRAFT 和原锁，bundle 只报告 `tools/run_check.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-070-run-check-unproved-group-record.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后按确切路径删除副本。该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动检查进程的记录路径，属于进程生命周期变更。由两名互补的非 Claude 审查者独立审查，之后由 lead 在审查记录提交中批准并重锁（第 49 版；若 CR-068 先合入则为第 50 版）。

## 未纳入

- 正常结束后组里留下的成员（COMMON-TERMGROUP-NORMAL，CRB-3）与每个检查命令一个 cgroup（COMMON-TERMGROUP-CGROUP，CRB-4）：按 lead 裁定记为限制。
- 启动之后的 `OSError` 路径把 `stdout.log` 清空、用 `str(exc)` 覆盖 `stderr.log`；信号与 `OSError` 记录的 `duration_seconds` 记 0。两者都是既有行为，本 CR 不改。
- 组未被证明为空时，留下的成员仍持有继承来的 `stdout.log`、`stderr.log` 描述符，可能在记录写出之后继续写入，使记录中的 sha256 与文件不再一致（`release_gate.py` 的 `verify_ref` 因此拒绝）。这样的记录本来就不是 PASS；结束这类成员属于 COMMON-TERMGROUP-NORMAL/-CGROUP，不在本 CR 内。

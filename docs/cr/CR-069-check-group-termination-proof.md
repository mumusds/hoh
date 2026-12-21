# CR-069 · 检查进程组终止：先杀整组再回收组长，并证明组已空

ID：CR-069
状态：DRAFT
批准人：待独立审查后由 lead 依 CR-003 D1 批准并重锁
日期：2026-12-21
类别：CR-003 D1（修正受锁工具的缺陷）
基线：`task/M4-preqa-pk9` 起点 `351cd2ee2`（第 47 版）
依据：COMMON-TERMGROUP（FL68-F1-OBS-001），与 FLAKE-68 的 FL68-R-150 同类；DC-FLAKE68 S1（Amendment 1 与 A3 细化 S1，A5 的结果排序）；REQ-052（执行记录与 `run_check` 的命令执行）、REQ-069（交付真实性）；CR-038、CR-039。

## 问题

`tools/common.py` 的 `terminate_group()` 由 `execute()` 在超时、信号和异常时调用，`execute()` 是 `run_check` 与 `agent_task` 执行命令的地方。它有三处缺陷：

1. SIGTERM 的宽限循环里调用 `proc.poll()`。组长一退出就被回收，之后才发 `killpg(pgid, SIGKILL)`。组长回收后，它的 pid（也就是 pgid）不再被它占住；组已空时号码可以被复用，按号码发出的 SIGKILL 可能落到另一个进程组。
2. SIGKILL 之后只用 `proc.wait()` 等组长，不证明组已空。SIGKILL 后仍活着的成员（例如处于不可中断睡眠）会让函数静默返回，`execute()` 把它当成普通的超时结果（124）。
3. 调用方已经回收组长时（`execute()` 在 `communicate()` 返回之后才看到信号），函数仍按号码发 SIGTERM 和 SIGKILL。

在 `351cd2ee2` 上，`tests/bundle/test_tools_pk9.py` 的红测观察到下列事实：
- SIGKILL 发出时组长已被回收：`os.waitid(WNOWAIT)` 报 ECHILD。
- 成员收不到 SIGKILL 时，函数正常返回，成员仍然存活。
- 组长已回收时，SIGTERM 和 SIGKILL 仍发往该号码。
- `execute()` 以 `(124, True, …)` 返回，成员仍然存活。
- 在途的 Terminated 上没有说明组未被证明为空。

## 决定

1. **组被杀之前不回收组长。** 宽限循环用 `os.waitid(P_PID, pid, WEXITED|WNOHANG|WNOWAIT)` 观察组长，只看不回收。宽限在两种情况下结束：组长已退出且 `/proc` 中该组没有其他成员，或者 `grace` 用完。
2. **先杀整组，再回收组长。** 组长尚未回收时发 `killpg(pgid, SIGKILL)`；未回收的僵尸组长占住 pgid，号码不会被复用。然后回收组长，上限 `max(grace, 1)` s，与原来相同。
3. **证明组已空。** 回收组长后轮询 `killpg(pgid, 0)`，直到 ESRCH，上限为 `GROUP_EMPTY_TIMEOUT` = 5 s（可用 `empty_timeout` 参数覆盖）。回收之后，发往该号码的只有信号 0。仍在组内的成员经 pidfd 补发 SIGKILL：先打开 pidfd，再重读该进程的进程组，确认仍属本组才发。
4. **组长已被调用方回收时，不按号码发任何杀伤信号。** 组内成员经核实的 pidfd 先收 SIGTERM，宽限后收 SIGKILL，然后按第 3 条证明组已空。
5. **未证明即报错。** 任一步在上限内没有完成，就抛出 `GroupNotProved`。消息写出 pgid、上限和仍在组内的成员。它不是 OSError，因为 `run_check` 把 `execute()` 抛出的 OSError 当作命令未启动。函数不再在组未被证明为空时静默返回。
6. **`execute()` 的结果排序（DC-FLAKE68 A5）。**
   - 超时路径上，`terminate_group` 抛出的 `GroupNotProved` 原样传给调用方，不再清理第二次。
   - 其他异常在途时（信号的 Terminated、KeyboardInterrupt），结果仍是该异常；“组未被证明为空”作为 note 附在它上面。
   - 因此 `run_check` 对信号仍写 130 的执行记录，`docs/22-tooling.md` 的“信号”一条不变。

DC-FLAKE68 S1 的字面顺序是先等到 ESRCH 再回收，这做不到：未回收的僵尸组长让 `killpg(pgid, 0)` 一直返回 0。这是内核事实，DC-FLAKE68 Amendment 1 已确认；FLAKE-68 fix 1 的“排空、回收、证明”偏离也已被两半审查接受。

本 CR 采用 A3 的“回收后只发信号 0”，边界是进程组（pgid）。用 `setpgid` 或 `setsid` 离开该组的进程仍在边界之外，与原实现相同。A3 的会话扫描用于 `tools/agent_snapshot.py` 的探测，本 CR 不引入。

## 调用方与契约

- **`execute()`，经 `run_check` 调用：**
  - 组被证明为空时，结果与原来相同。
  - 超时后组未被证明为空：`GroupNotProved` 不被捕获，`run_check` 以 traceback 和退出码 1 结束，不写执行记录，所以不会成为 PASS。原来组长回收超时抛出的 `subprocess.TimeoutExpired` 也同样不被捕获。
  - 信号：仍记 130，note 附在 Terminated 上。
- **`execute()`，经 `agent_task` 调用：** `GroupNotProved` 被记为 `BRIDGE_FAILED`，并写出错误文本。
- **正常结束路径：** `communicate()` 回收组长后返回，这条路径不调用 `terminate_group`，不在本 CR 内（见“未纳入”）。
- **bundle 测试直接调用 `terminate_group` 的地方：** `test_tools.py` 的 ProcessLifecycle 与 `run_check` 信号窗口测试，以及 `test_live_adapter.py` 的 formal 线程。它们的契约不变，测试未改动。其中 formal 线程与主线程同时轮询同一个 Popen：`os.waitid` 报 ECHILD 时，按“已被调用方回收”处理（第 4 条）。
- **`tools/agent_snapshot.py`：** 有自己的 `terminate_group`（DC-FLAKE68），不使用本函数。

## 受锁文件与不变内容

只改 `tools/common.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。没有删除、跳过或放宽任何测试或断言，既有测试没有改动。原来静默返回的情况现在是可见的错误，这是加严。

## 是否属于 CR-003 D1

是。本 CR 修正受锁工具的缺陷：组长先被回收、组未被证明为空、组长回收后仍按号码发信号。它不缩小范围，也不放宽任何检查。

## 验证与批准

- **红测：** 以 `351cd2ee2` 加红测提交的导出副本运行 `tests/bundle/test_tools_pk9.py` 的 `TerminateGroup`，五项全部失败，失败原因即上文“问题”所列的事实。
- **修复后：** 同一模块全绿。再运行整模块 `test_tools.py`、`test_live_adapter.py` 和整个 bundle。
- **本分支：** 保留 DRAFT 和原锁，bundle 应只报告 `tools/common.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-069-check-group-termination-proof.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后删除副本。
- 该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动进程生命周期，由两名互补审查者独立审查。之后由 lead 在审查记录提交中批准并重锁。

## 未纳入（待 lead 决定）

- `execute()` 正常结束时组里留下的成员（S1 的“每条退出路径”）：纳入会改变 `run_check` 对留下后台进程的检查的行为，需要单独决定。
- `run_check` 对 `GroupNotProved` 写执行记录、打印 note：`tools/run_check.py` 受锁，不在本包范围。

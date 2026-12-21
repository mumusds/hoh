# CR-069 · 检查进程组终止：只在原组被钉住时发信号，并证明组已空

ID：CR-069
状态：DRAFT
批准人：待独立审查后由 lead 依 CR-003 D1 批准并重锁
日期：2026-12-21
类别：CR-003 D1（修正受锁工具的缺陷）
基线：`task/M4-preqa-pk9` 起点 `351cd2ee2`（第 47 版）
依据：COMMON-TERMGROUP（FL68-F1-OBS-001），与 FLAKE-68 的 FL68-R-150 同类；DC-FLAKE68 S1（Amendment 1 与 A3 细化 S1，A5 的结果排序）；DC-PK9-TERMGROUP（第一轮审查半 A 发现 PK9-R-100～103 之后的设计修正）；REQ-052（执行记录与 `run_check` 的命令执行）、REQ-069（交付真实性）；CR-038、CR-039。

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

## 决定（DC-PK9-TERMGROUP）

第一轮修复之后，独立审查（半 A）又发现两类问题。一是观察组长和按号码发信号是两步：另一线程的 `Popen.poll()` 可以在两步之间回收组长，之后的 SIGTERM 或 SIGKILL 仍按号码发出（PK9-R-100）。二是组长回收后，`/proc` 扫描和 pidfd 复核只比较 pgid 的号码，分不清原组和复用了该号码的新组（PK9-R-101）。下面的决定按 DC-PK9-TERMGROUP 重写，取代第一轮的决定。

**保证。** `terminate_group()` 只在原进程组被钉住的时刻，才向组号或成员 pid 发信号，信号 0 也算在内。钉住只有 P1、P2 两种方式；两种都不成立时为 NO PIN，什么也不发。

1. **P1：组长的组 pidfd。**
   - 钉住的条件：组长可以证明仍是本 Popen 尚未回收的子进程。做法是先 `os.pidfd_open(pid)`，再 `os.waitid(P_PID, pid, WEXITED|WNOHANG|WNOWAIT)`；后者不报 ECHILD，说明组长自启动以来从未被回收，号码从未空出，所以先打开的 pidfd 指的就是组长。做不到就没有 P1 pin。
   - `execute()` 在 `Popen` 返回后、`on_spawn` 之前打开这个 pin，经新参数 `terminate_group(…, pin=)` 传入，并在自己的 `finally` 里关闭。不带 pin 调用时，`terminate_group` 按同样的条件自己钉住，用完关闭。
   - 每个组信号都经 `signal.pidfd_send_signal(fd, sig, None, PIDFD_SIGNAL_PROCESS_GROUP)` 发出。该标志值为 4，见 `linux/pidfd.h`，Linux 6.9 起支持。内核按组长的 struct pid 寻址该组；复用了号码的新组用的是另一个 struct pid，不会被寻址。组长被回收之后仍是如此，所以谁回收组长都无妨，包括另一线程的 `Popen.poll()`。
   - 步骤：SIGTERM，最多等 `grace` s；SIGKILL；回收组长，上限 `max(grace, 1)` s；然后在 `GROUP_EMPTY_TIMEOUT` = 5 s 内（可用 `empty_timeout` 覆盖）经 pidfd 发信号 0，直到 ESRCH，其间重发组 SIGKILL。宽限期内若组长已回收、信号 0 已答 ESRCH，就提前结束。
   - 证明：组长回收之后，经 pidfd 的信号 0 答 ESRCH，说明原组已空。组长未回收时仍在组内，所以必须先回收。
   - 本机内核 7.0.0-48 的实测结果：僵尸组长加成员，答“存在”；组长回收后只剩成员，答“存在”；经 pidfd 的组 SIGKILL 之后，答 ESRCH；只有组长的组在回收之后，答 ESRCH。记录见 `.hoh-dev/self-tests/m4-preqa/pk9/fix1/kernel-probe.log`。

2. **P2：持有的未回收组长。** 内核对该标志答 EINVAL（较旧的内核，例如 CI 可能用到的内核），或者没有 P1 pin 时，使用 P2。
   - 整个过程持有 `proc._waitpid_lock`。这是 CPython 的锁，`Popen.poll()` 和 `Popen.wait()` 回收之前都要先取得它。取锁有上限，与 `GROUP_EMPTY_TIMEOUT` 相同；取不到就抛 `GroupNotProved`，不发任何信号。
   - 持锁期间，任何 Popen 方法都不能回收组长。组长未回收（运行中或僵尸）时，它的 pid 占住组号，所以 `killpg` 按号码发信号、`/proc` 按 pgid 比较，指的都是原组。
   - 步骤：`killpg` SIGTERM，最多等 `grace` s，组长已退出且 `/proc` 中没有其他成员时提前结束；`killpg` SIGKILL，然后在 `GROUP_EMPTY_TIMEOUT` 内反复做完整的 `/proc` 扫描，直到组内没有其他成员，其间重发 `killpg` SIGKILL。
   - 组长最后回收：在锁内用 `os.waitpid` 回收，交给 Popen 自己的退出状态处理（`proc._handle_exitstatus`），`proc.returncode` 与 `proc.wait()` 设的相同。回收之后什么也不发，信号 0 也不发。组未被证明为空时，同样先回收组长，再抛 `GroupNotProved`。
   - 用到的 CPython 内部接口是 `Popen._waitpid_lock` 和 `Popen._handle_exitstatus(sts)`。已核对以下版本的 `subprocess.py`：3.11.18、3.12.16、3.13.18（本机 uv 管理的 CPython），以及 3.14.4（`/usr/lib/python3.14/subprocess.py`）。四个版本中，锁都在 `Popen.__init__` 里创建；`_internal_poll` 和带超时的 `_wait` 用 `acquire(False)` 取锁，取不到就不回收；不带超时的 `_wait` 阻塞地持锁。CI 的 bundle 作业用 `actions/setup-python` 安装 3.11 至 3.14。

3. **NO PIN：调用之前组长已被回收，且 P1 不适用。**
   - 号码此时可能已指向别的组，所以什么也不发。原来按号码扫描 `/proc`、再经成员 pidfd 补杀的做法（`_signal_members`）已删除。
   - 一次完整的 `/proc` 扫描中，没有任何进程属于组 N，则正常返回：原组只要还有进程，就占住号码 N，并会出现在扫描里。
   - 组 N 中有任何进程，或扫描不完整，就抛 `GroupNotProved`，消息为 “leader reaped before cleanup; the group is not addressable”。

4. **选择顺序。** 有 pin 且内核接受该标志时走 P1。否则在锁内看组长：未回收走 P2，已回收走 NO PIN。内核不接受该标志时，结果只会是 P2 或 NO PIN。测试用模块开关 `GROUP_PIDFD = False`，在本机也能强制走 P2。

5. **边界是进程组（pgid）。** 用 `setpgid` 或 `setsid` 离开该组的进程在边界之外，与原实现相同。A3 的会话扫描用于 `tools/agent_snapshot.py` 的探测，本 CR 不引入。

6. **未证明即报错。** 下列情况都抛出 `GroupNotProved`：组未被钉住而又不能证明为空；组未被证明为空；某一步没有在上限内完成；扫描不完整。消息写出 pgid、上限和仍在组内的进程。`terminate_group` 内部的其他 `OSError` 也转为 `GroupNotProved`，因为 `run_check` 把 `execute()` 抛出的 OSError 当作命令未启动。函数不会在组未被证明为空时返回。

7. **`execute()` 的结果排序（I3，DC-FLAKE68 A5）。** 任何一次清理之后，按以下顺序决定抛出什么：
   - 在途的工作异常（信号的 Terminated、KeyboardInterrupt 等）；
   - 否则，已记录的终止信号（`signals.poll()` 给出的 Terminated）；
   - 否则，`GroupNotProved`。
   较低的一项作为 note 附在抛出的那一项上。超时清理期间记录到信号、清理又抛出 `GroupNotProved` 时，结果是 Terminated，`GroupNotProved` 是它的 note（PK9-R-102）。

8. **每次调用只清理一次（I4）。** 本次调用的 `terminate_group` 一旦运行过（返回或抛出），就置一个局部标志；异常路径只看这个标志决定是否清理，不看异常类型。`on_spawn` 抛出别的组的 `GroupNotProved` 时，本组照样被清理和证明（PK9-R-103）。

DC-FLAKE68 S1 的字面顺序是先等到 ESRCH 再回收，这做不到：未回收的僵尸组长让 `killpg(pgid, 0)` 一直返回 0。这是内核事实，DC-FLAKE68 Amendment 1 已确认。P1 的证明因此放在组长回收之后，经 pidfd 进行；P2 在回收之前用完整的 `/proc` 扫描证明，回收之后不再发信号。

## 调用方与契约

- **`execute()`，经 `run_check` 调用：**
  - 组被证明为空时，结果与原来相同。
  - 超时后组未被证明为空：`GroupNotProved` 不被捕获，`run_check` 以 traceback 和退出码 1 结束，不写执行记录，所以不会成为 PASS。原来组长回收超时抛出的 `subprocess.TimeoutExpired` 也同样不被捕获。
  - 超时清理期间记录到信号：结果是 Terminated，`run_check` 记 130，`GroupNotProved` 是它的 note。
  - 信号：仍记 130，note 附在 Terminated 上。若 `communicate()` 已回收组长之后才看到信号：P1 经启动时打开的 pin 清理并证明该组；没有 P1 时为 NO PIN，组内仍有进程就附上 `GroupNotProved` 的 note，结果仍是 130。
- **`execute()`，经 `agent_task` 调用：** `GroupNotProved` 被记为 `BRIDGE_FAILED`，并写出错误文本。INTERRUPTED 记录的 `error` 现在保留异常的 note（PK9-R-152，`tools/agent_task.py` 不受锁）。
- **正常结束路径：** `communicate()` 回收组长后返回。这条路径不调用 `terminate_group`，不在本 CR 内（见“未纳入”）。启动时打开的 pin 在这里也被关闭。
- **bundle 测试直接调用 `terminate_group` 的地方：** `test_tools.py` 的 ProcessLifecycle 与 `run_check` 信号窗口测试，以及 `test_live_adapter.py` 的 formal 线程。它们不传 pin，由 `terminate_group` 自己钉住；契约不变，测试未改动。formal 线程与主线程同时轮询同一个 Popen：在 P1 下主线程回收组长无妨；在 P2 下 formal 线程持锁期间，主线程的 `poll()` 返回 None，不会回收。
- **`tools/agent_snapshot.py`：** 有自己的 `terminate_group`（DC-FLAKE68），不使用本函数。

## 受锁文件与不变内容

受锁文件只改 `tools/common.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。没有删除、跳过或放宽任何测试或断言，本包之前就有的测试没有改动。本包自己的 `tests/bundle/test_tools_pk9.py` 中，第一轮的三项测试按 DC-PK9-TERMGROUP 调整：模拟成员收不到 SIGKILL 的辅助函数也拦截 P1 的组 SIGKILL（只为保持前提）；组长不先回收的测试改在 P2 下运行（它固定的是 P2 按号码发信号的路径）；组长已被回收的测试改为期望 NO PIN 的 `GroupNotProved` 且不发任何信号（它原来固定的按号码补杀成员已被删除）。原来静默返回的情况现在是可见的错误，这是加严。

## 是否属于 CR-003 D1

是。本 CR 修正受锁工具的缺陷：组长先被回收、组未被证明为空、组长回收后或原组未被钉住时仍按号码发信号。它不缩小范围，也不放宽任何检查。

## 验证与批准

- **第一轮红测：** 以 `351cd2ee2` 加第一轮红测提交的导出副本运行 `tests/bundle/test_tools_pk9.py` 的 `TerminateGroup`，五项全部失败，失败原因即上文“问题”所列的事实。
- **修复 1 红测：** 以第一轮候选加修复 1 红测提交的导出副本运行 `tests/bundle/test_tools_pk9.py`，新测试全部按所述原因失败：
  - 另一线程在 SIGTERM 或 SIGKILL 之前回收组长后，信号仍按号码发出；P1 下仍有按号码发出的信号（PK9-R-100）。
  - 在复用号码的模型里（两组真实进程），第二组收到 SIGTERM、SIGKILL（PK9-R-101）。
  - NO PIN 仍发信号（信号 0 也算），或在扫描不完整时正常返回；没有 Popen 的回收锁时仍按号码发信号。
  - 超时清理中记录到的信号被 `GroupNotProved` 遮蔽；工作异常上没有已记录信号的 note（PK9-R-102）。
  - `on_spawn` 抛出 `GroupNotProved` 时，本组没有被清理（PK9-R-103）。
  - `communicate()` 回收组长之后：P1 下仍按号码发信号；没有 P1 时仍发信号且没有 note（I2）。
- **修复后：** 同一模块全绿。P1 测试只在内核对该标志答 EINVAL 时跳过，跳过原因写出 `uname -r`；P2 由模块开关在本机强制运行。还要运行：`test_tools_pk9.py` 连续 20 轮；`test_tools.py`、`test_live_adapter.py`、`test_snapshot.py` 整模块；以及整个 bundle。另以模块开关强制 P2，诊断性地重跑上述 PK9 模块、`test_tools.py` 和 `test_live_adapter.py`，模拟不支持该标志的内核。
- **本分支：** 保留 DRAFT 和原锁，bundle 应只报告 `tools/common.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-069-check-group-termination-proof.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后删除副本。
- 该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动进程生命周期。修复差异由两名互补的非 Claude 审查者独立审查，之后由 lead 在审查记录提交中批准并重锁。

## 未纳入（待 lead 决定）

- `execute()` 正常结束时组里留下的成员（S1 的“每条退出路径”）：纳入会改变 `run_check` 对留下后台进程的检查的行为，需要单独决定。
- `run_check` 对 `GroupNotProved` 写执行记录、打印 note：`tools/run_check.py` 受锁，不在本包范围。

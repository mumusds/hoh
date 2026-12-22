# CR-069 · 检查进程组终止：只在原组被钉住时发信号；只有 P1 证明组已空

ID：CR-069
状态：APPROVED
批准人：CTO（主会话），依 CR-003 D1 预授权，2026-12-22。独立审查三轮，每轮两名互补的非 Claude 审查者：第 1 轮半 A（Codex）FAIL（PK9-R-100、R-101 high），按 DC-PK9-TERMGROUP 重写；第 2 轮半 A（Codex）FAIL（PK9-R-200～R-203 high），按 Amendment 1 修正；第 3 轮两半（Grok、agy）PASS，其 medium（PK9-R-300、R-350～R-352）与 low（R-301、R-302）按 Amendment 2 在修复 3 中处理，由 lead 核对。审查记录 `reports/reviews/M4-preqa-PK9.md`。
日期：2026-12-21
类别：CR-003 D1（修正受锁工具的缺陷）
基线：`task/M4-preqa-pk9` 起点 `351cd2ee2`（第 47 版）
依据：COMMON-TERMGROUP（FL68-F1-OBS-001），与 FLAKE-68 的 FL68-R-150 同类；DC-FLAKE68 S1（Amendment 1 与 A3 细化 S1，A5 的结果排序）；DC-PK9-TERMGROUP（第一轮审查半 A 发现 PK9-R-100～103 之后的设计修正）及其 Amendment 1（复审半 A 发现 PK9-R-200～206 之后）与 Amendment 2（第三轮复审通过后按 PK9-R-300～302、PK9-R-350～352 补充限制说明与契约测试）；REQ-052（执行记录与 `run_check` 的命令执行）、REQ-069（交付真实性）；CR-038、CR-039。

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

## 决定（DC-PK9-TERMGROUP 及其 Amendment 1、Amendment 2）

第一轮修复之后，独立审查（半 A）又发现两类问题。一是观察组长和按号码发信号是两步：另一线程的 `Popen.poll()` 可以在两步之间回收组长，之后的 SIGTERM 或 SIGKILL 仍按号码发出（PK9-R-100）。二是组长回收后，`/proc` 扫描和 pidfd 复核只比较 pgid 的号码，分不清原组和复用了该号码的新组（PK9-R-101）。下面的决定按 DC-PK9-TERMGROUP 重写，取代第一轮的决定。

修复 1 之后的复审（半 A）又发现：P1 的 pin 在检查 `returncode` 与 `pidfd_open` 之间，另一线程的 `Popen.poll()` 仍可回收组长（PK9-R-200）；Popen 的回收锁挡不住 Popen 之外的回收者，例如另一线程的 `os.waitpid(-1)`、会回收的 SIGCHLD 处理函数、SIGCHLD 被忽略时内核的自动回收（PK9-R-201）；一次 `/proc` 扫描不是原子快照，在扫描期间派生同组子进程再退出的成员可以让扫描看不到任何成员（PK9-R-202）；P2 最后一次扫描之后、回收僵尸组长之前，同会话中先前离组的进程可以重新加入该组（PK9-R-203）；另有 PK9-R-204～206 三项。DC-PK9-TERMGROUP Amendment 1 的判断是：P2 和 NO PIN 依靠扫描，无法对命令自己的进程改变组成员的情况给出证明；继续在 P2 上追求证明是同一类问题的重复。因此下文把“证明”只留给 P1（A1-1），其余各条按 A1-2～A1-5 修正。

**保证。** `terminate_group()` 只在原进程组被钉住的时刻，才向组号或成员 pid 发信号，信号 0 也算在内。钉住只有 P1、P2 两种方式；两种都不成立时为 NO PIN，什么也不发。

**结果（A1-1）。** 函数返回它达到的结果。只有 P1 的结果是证明：

| 路径 | 返回值 | 含义 |
|---|---|---|
| P1 | `proved empty`（`PROVED_EMPTY`） | 证明原组已空 |
| P2 | `killed, no member seen`（`KILLED_NO_MEMBER_SEEN`） | 已杀死，扫描未见成员；不是证明 |
| NO PIN | `nothing sent, no member seen`（`NO_MEMBER_SEEN`） | 未发任何信号，扫描未见成员；不是证明 |

达不到其中任何一项时抛出 `GroupNotProved`。

**正式环境走 P1。** 正式环境是 Ubuntu 26.04、Linux 7.0（`.hoh-dev/environment.json` 记录 `Linux-7.0.0-38-generic`，本机为 `7.0.0-48-generic`）。内核接受 `PIDFD_SIGNAL_PROCESS_GROUP`（6.9 起），`execute()` 在启动时取得 P1 pin，所以正式运行的清理走 P1，得到的是证明。P2 和 NO PIN 只在没有 P1 pin 时出现（内核低于 6.9、组长在任何 pin 之前已被回收、SIGCHLD 被忽略、在 `PIN_LOCK_TIMEOUT` 内未取得回收锁，或者 `group_pin` 遇到 `OSError`），与下文第 2 节一致（PK9-R-302）。

**剩余限制（不修复）。**
- **PK9-R-202（P2 与 NO PIN）：** 派生并退出的链条与 `/proc` 扫描赛跑。扫描先列出 `/proc`，再逐个读取 `stat`，不是同一时刻的快照。成员在列出之后派生同组子进程并退出，或在扫描期间离组，扫描就可能完整却看不到仍活着的成员。P2 和 NO PIN 都受此影响。
- **PK9-R-203（P2 与 NO PIN）：** 同会话中先前离组的进程，在组长回收之前重新加入该组。P2 回收组长之前组长是僵尸，原组仍然存在，同会话的进程可以用 `setpgid` 加入它。P2 最后一次扫描之后、回收组长之前加入的进程不会被看到。
- **PK9-R-300（异常型信号处理函数下的 pin 取锁窗口，Amendment 2 A2-1）：** 在会抛异常的 SIGINT 处理函数下，若中断正好在 `group_pin()` 的 `lock.acquire` 成功返回之后、进入 `try` 之前送达，可能使 `Popen._waitpid_lock` 保持被持有状态（CPython 自身的 `Popen.wait` 具有相同窗口）。受支持的运行模式是不抛异常的信号记录器（`install_interrupt_handlers()`），`execute()` 的调用方（`run_check`、`agent_task`）都会安装它；在该模式下信号只记录而不抛异常，锁与 fd 都会正常释放。本 CR 不添加信号屏蔽来试图关闭异常型处理函数的该窗口。
- PK9-R-202 与 PK9-R-203 都只出现在命令自己的进程改变组成员的时候。P1 不受影响：经 pidfd 的信号 0 由内核对整个原组作答；组长回收之后，空组不能再被加入（`setpgid` 要求目标组中有进程，复用了号码的新组是另一个 struct pid），所以成员的派生、退出、离组和重新加入都逃不过它。
- 不依赖进程组成员关系的清理（每个检查命令一个 cgroup）列为 CR 批次项 **COMMON-TERMGROUP-CGROUP**，不在本 CR 内。

**前提 P0（A1-3）。** 调用进程只通过 Popen（`poll`、`wait`、`communicate`）回收自己的子进程，所以由 Popen 的回收锁决定组长何时被回收。
- 能低成本检查的情况：SIGCHLD 被设为 SIG_IGN（以 Python `signal.getsignal` 所见为准）时，内核会在 Popen 之外自动回收子进程。此时不信任任何 pin（包括调用方传入的 pin），也不走 P2，而是走 NO PIN：什么也不发，扫描到组内有任何进程就抛 `GroupNotProved`。
- 不能检查、由 P0 排除的情况：另一线程的 `os.waitpid(-1)` 或 `os.wait()`、会回收子进程的 SIGCHLD 处理函数、`SA_NOCLDWAIT`、在 Python 之下改变的 SIGCHLD 处置。P2 在每次按号码发信号之前重读组长状态，看到组长已被回收就不再发送并抛出 `GroupNotProved`（消息写明 P0 被破坏）。重读之后、发送之前的回收无法排除，这正是 P0 存在的原因。
- 已检查 `tools/` 与 `scripts/`：没有能在调用 `terminate_group` 的进程中运行的此类回收者。命中清单与逐项结论见 `.hoh-dev/self-tests/m4-preqa/pk9/fix2/reapers.txt`。

1. **P1：组长的组 pidfd。**
   - 钉住的条件（A1-2）：`group_pin()` 在 `proc._waitpid_lock` 之内完成三步：确认 `proc.returncode` 仍为 None，`os.pidfd_open(pid)`，再 `os.waitid(P_PID, pid, WEXITED|WNOHANG|WNOWAIT)`。持锁期间任何 Popen 方法都不能回收组长；在 P0 之下，Popen 之外也没有回收者。所以 waitid 不报 ECHILD，说明组长自启动以来从未被回收，号码从未空出，先打开的 pidfd 指的就是组长。取锁最多等 `PIN_LOCK_TIMEOUT` = 0.5 s，不会一直阻塞：`Popen.poll()` 和带超时的 `Popen.wait()` 只短暂持锁；不带超时的 `Popen.wait()` 会一直持锁到组长退出，此时没有 pin。取不到锁、SIGCHLD 被忽略、waitid 报错（例如号码属于非子进程时的 ECHILD），都没有 P1 pin。pidfd 交给调用方之前的每一种退出（包括 KeyboardInterrupt 等非 OSError）都会关闭它，原异常照常抛出（PK9-R-205）。
   - `execute()` 在 `Popen` 返回后、`on_spawn` 之前打开这个 pin，经新参数 `terminate_group(…, pin=)` 传入，并在自己的 `finally` 里关闭。不带 pin 调用时，`terminate_group` 按同样的条件自己钉住，用完关闭。
   - 每个组信号都经 `signal.pidfd_send_signal(fd, sig, None, PIDFD_SIGNAL_PROCESS_GROUP)` 发出。该标志值为 4，见 `linux/pidfd.h`，Linux 6.9 起支持。内核按组长的 struct pid 寻址该组；复用了号码的新组用的是另一个 struct pid，不会被寻址。组长被回收之后仍是如此，所以 pin 取得之后，谁回收组长都无妨，包括另一线程的 `Popen.poll()`。
   - 步骤：SIGTERM，最多等 `grace` s；SIGKILL；回收组长，上限 `max(grace, 1)` s；然后在 `GROUP_EMPTY_TIMEOUT` = 5 s 内（可用 `empty_timeout` 覆盖）经 pidfd 发信号 0，直到 ESRCH，其间重发组 SIGKILL。宽限期内若组长已回收、信号 0 已答 ESRCH，就提前结束。
   - 证明：组长回收之后，经 pidfd 的信号 0 答 ESRCH，说明原组已空。组长未回收时仍在组内，所以必须先回收。结果为 `proved empty`。
   - 本机内核 7.0.0-48 的实测结果：僵尸组长加成员，答“存在”；组长回收后只剩成员，答“存在”；经 pidfd 的组 SIGKILL 之后，答 ESRCH；只有组长的组在回收之后，答 ESRCH。记录见 `.hoh-dev/self-tests/m4-preqa/pk9/fix1/kernel-probe.log`。

2. **P2：持有的未回收组长（杀死并扫描，不是证明）。** 内核对该标志答 EINVAL（较旧的内核，例如 CI 可能用到的内核），或者没有 P1 pin 时，使用 P2。SIGCHLD 被忽略时不用 P2。
   - 整个过程持有 `proc._waitpid_lock`。这是 CPython 的锁，`Popen.poll()` 和 `Popen.wait()` 回收之前都要先取得它。取锁有上限，与 `GROUP_EMPTY_TIMEOUT` 相同；取不到就抛 `GroupNotProved`，不发任何信号。
   - 持锁期间，任何 Popen 方法都不能回收组长；在 P0 之下，Popen 之外也没有回收者。组长未回收（运行中或僵尸）时，它的 pid 占住组号，所以 `killpg` 按号码发信号、`/proc` 按 pgid 比较，指的都是原组。
   - 每次 `killpg` 之前重读组长状态（A1-3）。组长已被回收（只可能来自 Popen 之外，即 P0 被破坏）时，不再按号码发送任何信号，抛出 `GroupNotProved`。
   - 步骤：`killpg` SIGTERM，最多等 `grace` s，组长已退出且 `/proc` 中没有其他成员时提前结束；`killpg` SIGKILL，然后在 `GROUP_EMPTY_TIMEOUT` 内反复做完整的 `/proc` 扫描，直到组内看不到其他成员，其间重发 `killpg` SIGKILL。
   - 组长最后回收：在锁内用 `os.waitpid` 回收，交给 Popen 自己的退出状态处理（`proc._handle_exitstatus`），`proc.returncode` 与 `proc.wait()` 设的相同。回收之后什么也不发，信号 0 也不发。仍看到成员时，同样先回收组长，再抛 `GroupNotProved`。
   - 结果为 `killed, no member seen`，受 PK9-R-202、PK9-R-203 两项限制。
   - 用到的 CPython 内部接口是 `Popen._waitpid_lock` 和 `Popen._handle_exitstatus(sts)`。已核对以下版本的 `subprocess.py`：3.11.18、3.12.16、3.13.18（本机 uv 管理的 CPython），以及 3.14.4（`/usr/lib/python3.14/subprocess.py`）。四个版本中，锁都在 `Popen.__init__` 里创建；`_internal_poll` 和带超时的 `_wait` 用 `acquire(False)` 取锁，取不到就不回收；不带超时的 `_wait` 阻塞地持锁。CI 的 bundle 作业用 `actions/setup-python` 安装 3.11 至 3.14。

3. **NO PIN：调用之前组长已被回收且 P1 不适用，或者 SIGCHLD 被忽略（扫描，不是证明）。**
   - 号码此时可能已指向别的组，所以什么也不发。原来按号码扫描 `/proc`、再经成员 pidfd 补杀的做法（`_signal_members`）已删除。
   - 一次完整的 `/proc` 扫描中看不到任何属于组 N 的进程，则返回 `nothing sent, no member seen`。原组只要还有进程，就占住号码 N，通常会出现在扫描里；与扫描赛跑的成员变化除外（PK9-R-202）。
   - 组 N 中有任何进程，或扫描不完整，就抛 `GroupNotProved`，消息写明原因：“leader reaped before cleanup; the group is not addressable”，或者 SIGCHLD 被忽略、不信任任何 pin（P0）。

4. **选择顺序。** SIGCHLD 被忽略时直接走 NO PIN。否则，有 pin 且内核接受该标志时走 P1；再否则在锁内看组长：未回收走 P2，已回收走 NO PIN。内核不接受该标志时，结果只会是 P2 或 NO PIN。测试用模块开关 `GROUP_PIDFD = False`，在本机也能强制走 P2。

5. **边界是进程组（pgid）。** 用 `setpgid` 或 `setsid` 离开该组、并且一直留在组外的进程在边界之外，与原实现相同。在组长回收之前重新加入该组的进程在边界之内：P1 会清理它，P2 可能看不到它（PK9-R-203）。A3 的会话扫描用于 `tools/agent_snapshot.py` 的探测，本 CR 不引入。

6. **达不到结果即报错。** 下列情况都抛出 `GroupNotProved`：组未被钉住，而扫描看到组内有进程；P1 未证明组已空；P2 仍看到成员；P2 发现组长在 Popen 之外被回收；某一步没有在上限内完成；扫描不完整。消息写出 pgid、上限和仍在组内的进程。`terminate_group` 内部的其他 `OSError` 也转为 `GroupNotProved`，因为 `run_check` 把 `execute()` 抛出的 OSError 当作命令未启动。函数不会在看到成员时返回。

7. **`execute()` 的结果排序（I3，DC-FLAKE68 A5）。** 任何一次清理之后，按以下顺序决定抛出什么：
   - 在途的工作异常（信号的 Terminated、KeyboardInterrupt 等）；
   - 否则，已记录的终止信号（`signals.poll()` 给出的 Terminated）；
   - 否则，`GroupNotProved`。
   较低的一项作为 note 附在抛出的那一项上。超时清理期间记录到信号、清理又抛出 `GroupNotProved` 时，结果是 Terminated，`GroupNotProved` 是它的 note（PK9-R-102）。清理之后，凡是已记录、而在途异常尚未写明的信号，都作为 note（`Terminated: <信号>`）附上，不论在途异常是什么类型，Terminated 也一样（A1-4，PK9-R-204）。`signals.poll()` 给出的 Terminated 记下它写明了记录中的前几个信号，所以已写明的信号不重复。

8. **每次调用只清理一次（I4）。** 本次调用的 `terminate_group` 一旦运行过（返回或抛出），就置一个局部标志；异常路径只看这个标志决定是否清理，不看异常类型。`on_spawn` 抛出别的组的 `GroupNotProved` 时，本组照样被清理（PK9-R-103）。

DC-FLAKE68 S1 的字面顺序是先等到 ESRCH 再回收，这做不到：未回收的僵尸组长让 `killpg(pgid, 0)` 一直返回 0。这是内核事实，DC-FLAKE68 Amendment 1 已确认。P1 的证明因此放在组长回收之后，经 pidfd 进行；P2 在回收之前用完整的 `/proc` 扫描确认看不到成员（不是证明），回收之后不再发信号。

## 调用方与契约

- **`execute()`，经 `run_check` 调用：**
  - 组被证明为空（P1）或杀死后看不到成员（P2）时，结果与原来相同。`execute()` 不使用 `terminate_group` 的返回值。
  - 超时后达不到结果：`GroupNotProved` 不被捕获，`run_check` 以 traceback 和退出码 1 结束，不写执行记录，所以不会成为 PASS。原来组长回收超时抛出的 `subprocess.TimeoutExpired` 也同样不被捕获。
  - 超时清理期间记录到信号：结果是 Terminated，`run_check` 记 130，`GroupNotProved` 是它的 note。
  - 信号：仍记 130，note 附在 Terminated 上，清理期间新记录的信号也在其中。若 `communicate()` 已回收组长之后才看到信号：P1 经启动时打开的 pin 清理并证明该组；没有 P1 时为 NO PIN，组内仍有进程就附上 `GroupNotProved` 的 note，结果仍是 130。
  - SIGCHLD 被忽略的进程中调用：不取 pin；超时清理什么也不发，组内有进程就抛 `GroupNotProved`。`run_check` 与 `agent_task` 都不忽略 SIGCHLD。
- **`execute()`，经 `agent_task` 调用：** `GroupNotProved` 被记为 `BRIDGE_FAILED`，并写出错误文本。INTERRUPTED 记录的 `error` 现在保留异常的 note（PK9-R-152，`tools/agent_task.py` 不受锁）。
- **正常结束路径：** `communicate()` 回收组长后返回。这条路径不调用 `terminate_group`，不在本 CR 内（见“未纳入”）。启动时打开的 pin 在这里也被关闭。
- **bundle 测试直接调用 `terminate_group` 的地方：** `test_tools.py` 的 ProcessLifecycle 与 `run_check` 信号窗口测试，以及 `test_live_adapter.py` 的 formal 线程。它们不传 pin，由 `terminate_group` 自己钉住；它们不使用返回值，契约不变，测试未改动。formal 线程与主线程同时轮询同一个 Popen：`group_pin` 取锁时，主线程的 `poll()` 只短暂持锁；在 P1 下主线程回收组长无妨；在 P2 下 formal 线程持锁期间，主线程的 `poll()` 返回 None，不会回收。
- **`tools/agent_snapshot.py`：** 有自己的 `terminate_group`（DC-FLAKE68），不使用本函数。

## 受锁文件与不变内容

受锁文件只改 `tools/common.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。没有删除、跳过或放宽任何测试或断言，本包之前就有的测试没有改动。本包自己的 `tests/bundle/test_tools_pk9.py` 中，第一轮的三项测试按 DC-PK9-TERMGROUP 调整：模拟成员收不到 SIGKILL 的辅助函数也拦截 P1 的组 SIGKILL（只为保持前提）；组长不先回收的测试改在 P2 下运行（它固定的是 P2 按号码发信号的路径）；组长已被回收的测试按裁定替换了两条不再适用的断言（成员已死、返回后 ESRCH：它们固定的按号码补杀成员已被删除），改为期望 NO PIN 的 `GroupNotProved` 且不发任何信号，其余断言未放宽。修复 2 只改了一条已有断言的失败消息：P2 在号码复用模型里不抛错的断言原来写“P2 proves the group empty”，按 A1-1 改为“看到组内没有成员”，断言条件未变。原来静默返回的情况现在是可见的错误，这是加严。

## 是否属于 CR-003 D1

是。本 CR 修正受锁工具的缺陷：组长先被回收、组未被证明为空、组长回收后或原组未被钉住时仍按号码发信号，以及（修复 2）pin 窗口内的回收、Popen 之外的回收者和把扫描当作证明。它不缩小范围，也不放宽任何检查；P2 与 NO PIN 的剩余限制在上文按编号写明。

## 验证与批准

- **第一轮红测：** 以 `351cd2ee2` 加第一轮红测提交的导出副本运行 `tests/bundle/test_tools_pk9.py` 的 `TerminateGroup`，五项全部失败，失败原因即上文“问题”所列的事实。
- **修复 1 红测：** 以第一轮候选加修复 1 红测提交的导出副本运行 `tests/bundle/test_tools_pk9.py`，新测试全部按所述原因失败：
  - 另一线程在 SIGTERM 或 SIGKILL 之前回收组长后，信号仍按号码发出；P1 下仍有按号码发出的信号（PK9-R-100）。
  - 在复用号码的模型里（两组真实进程），第二组收到 SIGTERM、SIGKILL（PK9-R-101）。
  - NO PIN 仍发信号（信号 0 也算），或在扫描不完整时正常返回；没有 Popen 的回收锁时仍按号码发信号。
  - 超时清理中记录到的信号被 `GroupNotProved` 遮蔽；工作异常上没有已记录信号的 note（PK9-R-102）。
  - `on_spawn` 抛出 `GroupNotProved` 时，本组没有被清理（PK9-R-103）。
  - `communicate()` 回收组长之后：P1 下仍按号码发信号；没有 P1 时仍发信号且没有 note（I2）。
- **修复 2 红测：** 以修复 1 候选 `49e55f3fa` 加修复 2 红测提交的导出副本运行整个 `tests/bundle/test_tools_pk9.py`：已有的 22 项通过，`AmendmentOne` 的新测试按所述原因失败：
  - 三条路径都不说明自己达到的结果（返回 None，A1-1）。
  - pin 窗口内另一线程的 `Popen.poll()` 回收了组长；号码复用模型里 pin 指向第二组，候选经它向第二组请求了信号（信号 0 真实送达，非零信号由测试截获、未转发）；别人持有回收锁时仍取得 pin（PK9-R-200）。
  - SIGCHLD 被忽略时仍信任 pin 并发信号；`execute()` 超时清理在 P1 下经 pidfd、在 P2 下按号码发信号；Popen 之外的回收者取走组长后，P2 仍按号码发 SIGKILL（PK9-R-201）。
  - 清理期间记录到的 SIGTERM 没有附在在途的 Terminated 上（PK9-R-204）。
  - pin 窗口内的 KeyboardInterrupt 使 pidfd 泄漏（PK9-R-205）。
  - PK9-R-202、PK9-R-203 的真实进程场景：P1 下返回后组内没有活进程（这一点在 `49e55f3fa` 上已经成立），红在没有返回 `proved empty`；P2 与 NO PIN 下的限制测试红在没有说明只是扫描（其后的断言检查本 CR 按编号写明限制）。
  - 号码属于非子进程时 waitid 报 ECHILD、不取 pin 的测试在 `49e55f3fa` 上为绿（它固定已有行为）；审查者的变异（删除 waitid 检查，`pk9-review2-codex-evidence/mut-skip-waitid.diff`）使它失败（PK9-R-206）。
- **修复 3（Amendment 2，契约测试与限制说明）：** `tools/common.py` 行为不变；`AmendmentTwo` 的五项测试在基线 `3db128c99` 上全绿，四项 A2-2 契约测试在临时副本中分别被对应的第三轮存活变异击红（`M1_drop_note_on_GroupNotProved` -> PK9-R-350、`M2b_carried_const_one` -> PK9-R-351、`M5_unreported_inside_if_not_cleaned` -> PK9-R-352、`M4-term-raw-killpg` -> PK9-R-301），A2-1 测试固定受支持记录器模式在争用 `group_pin` 加 `_thread.interrupt_main()` 下无异常、锁释放、无 fd 泄漏且后续 `terminate_group` 正常证明/清理（PK9-R-300）。
- **修复后：** 同一模块全绿。P1 测试只在内核对该标志答 EINVAL 时跳过，跳过原因写出 `uname -r`；P2 由模块开关在本机强制运行。还要运行：`test_tools_pk9.py` 连续 20 轮；`test_tools.py`、`test_live_adapter.py`、`test_snapshot.py` 整模块；以及整个 bundle。
- **本分支：** 保留 DRAFT 和原锁，bundle 应只报告 `tools/common.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-069-check-group-termination-proof.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后删除副本。
- 该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动进程生命周期。修复差异由两名互补的非 Claude 审查者独立审查，之后由 lead 在审查记录提交中批准并重锁。

## 未纳入（待 lead 决定）

- `execute()` 正常结束时组里留下的成员（S1 的“每条退出路径”）：纳入会改变 `run_check` 对留下后台进程的检查的行为，需要单独决定。
- `run_check` 对 `GroupNotProved` 写执行记录、打印 note（COMMON-TERMGROUP-RECORD，含 PK9-R-250）：`tools/run_check.py` 受锁，不在本包范围。
- 不依赖进程组成员关系的清理（每个检查命令一个 cgroup，COMMON-TERMGROUP-CGROUP）：关闭 P2 与 NO PIN 的剩余限制 PK9-R-202、PK9-R-203，列为 CR 批次项。

# CR-070 · run_check 对 GroupNotProved 写非 PASS 执行记录并保留 note

ID：CR-070
状态：APPROVED
批准人：CTO（主会话），依 CR-003 D1 预授权，2026-12-22。独立审查四轮，每轮两名互补的非 Claude 审查者：前三轮的半 A（Codex）都为 FAIL，依次按修复 1、DC-PK10-RECORD（D1～D4）和 Amendment 1（A1～A5，故障模型）修正；第 4 轮两半（Grok、agy）PASS，无 critical/high。审查记录 `reports/reviews/M4-preqa-PK10.md`
日期：2026-12-22
类别：CR-003 D1（修正受锁工具的缺陷，只加严）
基线：`task/M4-preqa-pk10` 起点 `81c950dc5`（第 48 版）
依据：COMMON-TERMGROUP-RECORD（CR-069“未纳入”第 2 项），含 PK9-R-250 与 P9F2-Q3；lead 裁定 CRB-1（选项 R1）；REQ-052 行为 6（执行记录的内容，即每次执行都有执行记录）；CR-069 第 7 节（`execute()` 的结果排序）与“调用方与契约”。修复 1：PK10 半 A 审查 PK10-R-100～104 与 lead 裁定 P10-R1（R1-a、R1-b，并入 R-103、R-104；R-102 记入待办）。修复 2：修复 1 的复审 PK10-R-200～206、R-250 与 lead 的设计修正 DC-PK10-RECORD（D1～D4）。修复 3：修复 2 的复审 PK10-R-300～304、R-350 与 DC-PK10-RECORD 修正 1（A1～A5）。REQ-052 的行为从 1 起编号，与 `crates/hoh-core/src/verification.rs` 一致。
行号：本文引用的 `tools/common.py`、`tools/release_gate.py`、`scripts/product/traceability.py` 行号在 `81c950dc5`、`b7a2988eb` 与本分支头部相同（三个文件都没有改动）；`tools/run_check.py` 的行号逐处注明所属提交。

## 问题

CR-069 之后，`tools/common.py` 的 `terminate_group()` 返回它达到的结果（CR-069 A1-1）：P1 的 `proved empty` 证明原组已空；P2 的 `killed, no member seen` 与 NO PIN 的 `nothing sent, no member seen` 只是扫描未见成员，不是证明。三者都达不到时抛出 `GroupNotProved`（`common.py:67`），它不是 `OSError`：例如 P1 未能证明组已空，或 P2、NO PIN 的扫描仍看到组内有进程。P2、NO PIN 正常返回时没有 `GroupNotProved`，不在本 CR 内（其剩余限制见 CR-069 的 PK9-R-202、PK9-R-203）。下文“组未被证明为空”专指出现了 `GroupNotProved`。

`execute()` 只在超时清理中直接抛出它：清理期间没有记录到信号时原样抛出（`common.py:358-366`）。其他路径上，它和清理期间记录到的信号都作为 note 附在在途异常上（`common.py:362-366`、`375-385`）。

`tools/run_check.py`（`81c950dc5`）只捕获两类异常：`OSError` 记 127（`:67-68`），`(KeyboardInterrupt, Terminated)` 记 130 或 127（`:69`）。由此有三处缺陷：

1. 超时清理抛出的 `GroupNotProved` 没有被捕获。`run_check` 以 traceback 和退出码 1 结束，`execution.json` 不写（`:80-86` 被跳过）。这样不会成为 PASS（P9-Q4 接受为 fail-closed），但这次执行没有记录，违反 REQ-052 行为 6；组未被证明为空的原因也只留在 traceback 里。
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

修复 1 的复审（`b7a2988eb`）又发现四处。这是连续第二轮出现“组未被证明为空之后，记录或日志丢失或被改写”，所以修复 2 做一次设计修正，不逐条打补丁。根因：`run_check` 在一条直线上先后确定结果和制作证据，从 `execute()` 抛出异常到 `atomic_json` 之间的任何一步出错都会丢掉结果；CR 又承诺了同一用户的工具做不到的事。

6. **按名重开（PK10-R-200）。** 存活成员按文件名重新打开日志，仍可改写已发布的快照。同一用户的进程同样可以改写 `execution.json`。这是本 CR 的承诺过宽，不是代码能补上的缺陷；限制写在“未纳入”。
7. **日志路径上的 FIFO（PK10-R-201）。** 快照在 `fstat` 之前以阻塞方式打开日志（`b7a2988eb` 的 `run_check.py:55`），路径上是 FIFO 或指向 FIFO 的符号链接时一直等待写端。
8. **快照出错丢失结果（PK10-R-202）。** `mkstemp`、写入、`fsync`、`os.replace` 任一步出错，`execution.json` 都不写（`b7a2988eb` 的 `run_check.py:127`），一次性的错误也是如此。
9. **异常消息不可读（PK10-R-203）。** `str(exc)` 自身抛出异常时（如 `RuntimeError(10**5000)`），决定第 7 条的处理中途退出（`b7a2988eb` 的 `run_check.py:124`），没有记录。

修复 2 的红测在 `b7a2988eb` 加红测上运行，记录在 `.hoh-dev/self-tests/m4-preqa/pk10/fix2/`（`red.txt`、`red-*.log`）。

修复 2 的复审（`99312abbc`）又发现五处。它们有两个根因：“组是否被证明”是从异常转出的文字里推断的，读了不止一次，读不出时当作已证明；最后的输出通道是普通的带缓冲 `print` 和普通的 `unlink`，文字却承诺它们一定成功。五处都没有产生 PASS；前两处需要注入今天没有调用方会抛出的异常对象。

10. **note 不可读或只能读一次（PK10-R-300）。** note 读不出、第二次读取时变化，或被 `__str__` 清空时，未被证明的组走上普通日志路径，存活成员经继承的描述符写入就使记录的摘要失效；启动之后的其他异常则直接逃出，没有记录。
11. **类型名不可读（PK10-R-301）。** 读取 `type(exc).__name__` 时抛出异常，已确定的结果随之丢失，在途异常和制作证据各步的异常都是如此。
12. **stderr 管道写满（PK10-R-302）。** `print` 一直等待读端，SIGTERM 和 SIGINT 也不能结束它。
13. **stderr 写不进去（PK10-R-303）。** stderr 为 `/dev/full`、已关闭或读端已关闭时，`main()` 返回 124、130 或 1，但解释器退出时再次刷新缓冲失败，进程的实际退出码变成 120。
14. **删除失败（PK10-R-304）。** 临时文件或 `execution.json` 的删除失败一次就会残留，而输出的首行仍说没有 `execution.json`。

修复 3 的红测在 `99312abbc` 的 `run_check.py` 加红测上运行，记录在 `.hoh-dev/self-tests/m4-preqa/pk10/fix3/`（`red.txt`、`red-*.log`）。

## 决定（lead 裁定 CRB-1，选项 R1）

只改 `tools/run_check.py`。

1. **捕获 `GroupNotProved`。** 记录写法沿用既有代码路径：执行后重新校验候选、收集声明工件、`atomic_json` 写出 `execution.json`，`run_check` 返回非 0。
   - `started` 取真实值，即 `on_spawn` 通知的值。
   - `duration_seconds` 取真实时长。`execute()` 抛异常时不返回时长，所以从调用 `execute()` 之前开始计时。记录的时长因此与 `started_at`/`finished_at` 一致，满足 `tools/release_gate.py:175-176` 的一致性规则。
   - 退出码沿用既有含义。`execute()` 只在超时清理中、在截止时间或之后直接抛出 `GroupNotProved`，所以已启动且耗时不少于超时值时，判定为超时清理：`exit_code=124`、`timed_out=true`，`run_check` 返回 124。这一判定依赖一个前提：`execute()` 直接抛出 `GroupNotProved` 的地方只有超时清理（CR-069 第 7 节）。将来若有其他直接抛出的来源，耗时达到超时值并不能证明发生了超时清理，应由 `execute()` 传递超时来源（PK10-R-102，记入待办）。
   - 其他情况（今天的 `execute()` 不会产生）是“启动之后执行失败”，按启动之后的 `OSError` 那一行记录：`exit_code=127`、`started=true`、`timed_out=false`（`81c950dc5` 的 `run_check.py:67-68`，`tests/bundle/test_tools.py` 的 `test_052_04_io_failure_after_spawn_does_not_claim_not_started`）。`run_check` 按既有映射返回 1（`81c950dc5` 的 `run_check.py:91`）。`started=true` 使它不会被读成“未启动”（`release_gate.py:90-95` 的 `execution_start_consistent`；`scripts/product/traceability.py:403`）。
   - `stderr.log` 追加一行 `GroupNotProved: <消息>`，其后是该异常携带的每一条 note。例如超时清理之后、`execute()` 的外层处理之前记录到的信号，按 CR-069 A1-4 写为 `Terminated: <信号>`。按 CR-069 第 7 节，此时在途异常仍是结果，所以退出码仍为 124，不改为 130。
2. **信号路径。** 退出码不变：已启动为 130，未启动为 127。在途的 `KeyboardInterrupt`/`Terminated` 携带的每一条 note 都追加进 `stderr.log`。
3. **启动之后的 `OSError`。** 退出码不变（127，`started` 取真实值）。组由 P1 证明为空，或 P2、NO PIN 正常返回时，`stdout.log` 照旧清空，`stderr.log` 照旧先写 `str(exc)`，之后追加该异常的每一条 note。组未被证明为空时（修复 2，PK10-R-204），不再写原来的日志文件：两个日志按第 6 条发布快照，保留命令已有的输出；`OSError: <消息>` 与每一条 note 作为诊断写在 `stderr.log` 快照的末尾，存活成员经继承的描述符写入不能覆盖它们。lead 裁定 R1 的字面只点名信号路径；这一条是同一规则用于同一类缺陷，可单独撤回（一个代码块和一项测试）。
4. **格式。** 每条 note 单独成行，追加在原有内容之后；原有内容不以换行结尾时先补一个换行。以 UTF-8 写入（`backslashreplace`）。记录中 `stderr` 的 sha256 是追加之后的摘要；组未被证明为空时，是第 6 条快照发布之后的摘要。
5. **不改的内容。** `contracts/execution.schema.json` 不加字段，note 只写进记录已引用的 `stderr.log`；`tools/common.py`、检查计划、发布政策、`tools/release_gate.py`、`scripts/product/traceability.py` 都不改。
6. **快照（修复 1，lead 裁定 R1-a，PK10-R-100；修复 2，D2，PK10-R-201、R-202）。** 组未被证明为空的每条路径上（直接抛出 `GroupNotProved`，或在途异常带着 `GroupNotProved` note），`run_check` 在任何 `ref_for` 之前发布两个日志的快照，先 `stdout.log`，后 `stderr.log`。
   - 读取：以 `O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC` 打开，`fstat` 确认是普通文件后读一次，以那一刻看到的大小为界，不等待仍在写的进程给出 EOF。日志不存在时按空日志处理。其他情况（符号链接、FIFO、目录、无权读取）或读取出错时，整个内容省略，原因作为一条诊断：`<日志名>: content omitted: <原因>`。
   - 发布：写进同一目录下的新临时文件，flush、fsync 之后用 `os.replace()` 放到日志路径上。存活成员继续写的是旧的、已解除链接的 inode，经继承的描述符不能再改变记录引用的文件。目录项随后由 `atomic_json` 写 `execution.json` 时对同一目录的 fsync 落盘。快照文件的权限是 `mkstemp` 的 0600，与 `execution.json` 相同。
   - 出错：创建、写入、fsync 或 replace 失败时重试一次，只写诊断，不再复制内容。失败的那次的临时文件随即删除，删除失败时再试一次；只要文件系统接受删除，就不留临时文件，否则诊断写明留下的是哪个文件（修复 3，A4，PK10-R-304）。仍然失败时按第 8 条处理，记录绝不引用旧的 inode。
   - 读取期间日志被截短时，快照保留截短之前已读到的前缀，不另作说明：这符合“以那一刻看到的大小为界”。
   - 诊断的位置：`stderr.log` 的末尾依次是结果的诊断（第 1、2、3、7 条）、`stdout.log` 发布中的问题、它自己发布中的问题。`stdout.log` 只在自己的内容被省略时写上自己的问题，所以记录里的空 `stdout.log` 表示命令没有输出（或日志文件已不存在）。
   - 没有出现 `GroupNotProved` 的路径不变，记录和两个日志与修复前逐字节相同：有 note 时原地追加（第 2、3 条）。
7. **其他在途异常（修复 1，lead 裁定 R1-b，PK10-R-101）。** 启动之后逃出 `execute()` 的任何 `Exception`（不是其他 `BaseException`），只要带着 `GroupNotProved` note（或按第 9 条判为未被证明）：按第 6 条发布快照，`stderr.log` 先追加一行 `<异常类型名>: <消息>`，再追加它的每一条 note；异常或 note 转成文字时自身出错的，以固定文字 `message unavailable` 代替消息（修复 2，D1，PK10-R-203；第 1、3 条的消息同样处理），类型名也读不出时整行是固定文字 `exception text unavailable`（修复 3，A2，PK10-R-301；第 6、8 条的错误文字同样处理）；记 `exit_code=127`、`started=true`、`timed_out=false`，`duration_seconds` 取真实时长（同第 1 条）；照常打印记录引用，`run_check` 返回 1。`KeyboardInterrupt` 与 `Terminated` 仍按第 2 条记 130。按第 9 条不属于未被证明的异常不变：照旧逃出，`run_check` 以 traceback 和退出码 1 结束，没有记录（见“未纳入”）。
8. **先确定结果，证据不完整时明说（修复 2，D1、D3，PK10-R-202）。** 各个异常处理只确定退出码、`timed_out`、`started`、时长和诊断行，不做 I/O，也不做可能抛出异常的转换。之后若第 6 条的重试、任何一次摘要或 `atomic_json` 仍然失败，`run_check` 在自己的 stderr 上写出一整块：首行只有 `EVIDENCE INCOMPLETE`，其后是 `check_id`、`exit_code`、`timed_out`、`started`、`duration_seconds`、每一条诊断和错误，末行说明仍然留下的 `execution.json` 不是完整记录、不得使用。`atomic_json` 留下的 `execution.json` 及其临时文件随之删除，删除失败时再试一次；只要文件系统接受删除，就不留下它们，否则诊断写明留下的是哪个文件（修复 3，A4，PK10-R-304）。返回该结果的非 0 退出码（124、130 或 1）。不返回 0，也不以 traceback 代替结果。这只用于组未被证明为空的执行；其他执行的记录写不出时照旧以 traceback 结束。
9. **组的状态只读一次，读不出即未证明（修复 3，A1，PK10-R-300）。** 一个函数在任何文字转换之前读一次异常的 note，同时给出状态和诊断，之后不再读异常，也不从转换后的文字推断状态。下列任一成立即为未被证明：异常是 `GroupNotProved`；任何一条 note 带有 `GroupNotProved:` 标记；异常的 `__context__` 是 `GroupNotProved`；命令启动之后 note 读不出（包括 `__notes__` 不是列表，或其中有不是字符串的项），此时诊断为 `notes unavailable` 或各条 note 的文字。读取的是异常自己的列表，不经过其类型或列表子类改写的读取方法。在途异常拒绝附加 note 时，`execute()` 里的 `add_note` 自己失败，逃出的是另一个异常，它的 `__context__` 就是那个 `GroupNotProved`；其文字作为一条 `GroupNotProved:` 诊断补进 `stderr.log`，结果按逃出的那个异常确定（PK10-F3-1）。启动之前 note 读不出的其他异常照旧逃出。
10. **`run_check` 自己的 stderr（修复 3，A3，PK10-R-302、R-303）。** 组未被证明为空时，第 8 条的整块和其他消息（候选已改变、缺少声明工件、以 root 运行）都直接写描述符 2，不经过 Python 的缓冲：每次至多 `PIPE_BUF` 字节，只在 `poll` 报告可写之后写，全部加起来至多等待 5 秒（`STDERR_LIMIT`），之后放弃并返回。写出记录时，这些消息在记录引用之后一次写出。所以 stderr 写满、已关闭、为 `/dev/full` 或读端已关闭时，进程的实际退出码仍是该结果的 124、130 或 1。组被证明为空时，这些消息照旧用 `print`。

## 故障模型（修复 3，A5）

第 1～10 条在下列故障下成立：
- `execute()` 能抛出的异常，消息和 note 任意，包括拒绝附加 note 的异常（第 9 条）。
- `run_check` 在这条路径上的任何文件操作出现操作系统错误，一次或持续。
- `run_check` 的 stderr 写满、已关闭或损坏。
- 存活成员经继承的描述符写入。

不在其内：
- 同一用户按文件名访问（D4，见“未纳入”）。
- 一直阻塞的文件系统。
- `run_check` 在 stdout 上打印的最后一行 JSON（记录引用）：组是否被证明为空，它都与以前相同。

## 这样写出的记录不会成为 PASS

- `tools/release_gate.py`：`:171` `need(not execution['timed_out'], '…: command timed out')` 拒绝超时记录；`:172` `need(execution['exit_code']==0 or check['status']=='DEGRADED', '…: command failed')` 拒绝 124、127、130；`:153` 要求检查状态为 PASS（只有 degradable 检查可为 DEGRADED，而 DEGRADED 仍要求诊断与原因）。
- `scripts/product/traceability.py` 的 `outcome()`：先判断记录是否有效，无效为 INVALID（`:377-378`）；有效的记录中，`timed_out` 为 FAIL/TIMED_OUT（`:380-381`），先于其余各条。其余情况先判断合规的 DEGRADED（`:388-391`：检查在政策中 `degradable`，有带依据的 DEGRADED 行，没有 FAIL 行，日志或工件非空，记录完整），成立时结果为 DEGRADED，仍不是 PASS；否则 130 为 FAIL/INTERRUPTED（`:405-406`），已启动的 127 为 FAIL（`:409`）。`exit_code` 非 0 的记录不会进入 PASS 分支（`:392-399`）。
- `run_check` 自己的退出码非 0（124、130 或 1），证据不完整时（第 8 条）也是如此；那时没有记录，即证据缺失，同样不是 PASS。文件系统不接受删除时，可能留下一份 `execution.json`：它的退出码仍是 124、127 或 130，同样不是 PASS。
- 改动之前，直接抛出的 `GroupNotProved`（超时清理）和带 `GroupNotProved` note 的其他在途异常（第 7 条）没有记录（证据缺失，同样不是 PASS）；信号路径与启动之后的 `OSError` 路径原来就有记录，缺的是 note。改动之后都是可见的非 PASS 记录，原因写在 `stderr.log` 里；证据确实写不出时，由第 8 条的输出说明结果。没有删除、跳过或放宽任何 AC、TEST、阈值、检查或门禁，只是加严。

## 受锁文件与不变内容

受锁文件只改 `tools/run_check.py`。需求、AC、TEST、映射、检查计划、发布政策、阈值、门禁、证据规则、schema 和 CONTRACT 的架构与交互决定都不变。新增的测试是 `tests/bundle/test_tools_pk9.py` 的 `RunCheckRecord`（二十六项：最初四项，修复 1 加四项，修复 2 加十一项，修复 3 加七项）。已有的断言改了两处，都改得更严：`test_pk10_run_check_keeps_the_notes_of_a_failed_execution` 原来要求 `stderr.log` 以异常消息开头，现在要求整行 `OSError: <消息>`（第 3 条）；修复 3 起，辅助函数 `assert_incomplete` 还要求整块的首行恰为 `EVIDENCE INCOMPLETE`（第 8 条）。修复 1 给两个测试辅助函数各加了一个可选参数，默认行为不变：`member_leader_argv` 的 `member`（组成员的脚本，默认 `MEMBER`），`RunCheckRecord.runcheck` 的 `before_hash`（`run_check` 每次调用 `ref_for` 之前运行的同步点，不作判定依据）。修复 2 给 `runcheck` 加了可选参数 `out`（证据目录名，默认不变），并保留 `run_check` 自己的 stderr 供断言。修复 3 起，这份 stderr 也包含直接写到描述符 2 的内容；故障注入 `fault` 增加了 `unlink` 和自定异常。

## 是否属于 CR-003 D1

是。本 CR 补齐受锁工具缺失的执行记录与原因（REQ-052 行为 6），满足 D1 的四条：
1. 修正规格与实现之间的不一致。
2. 不删除需求或 AC，不改 required/degradable，也不改 release_targets。
3. 不放宽任何门禁、检查或证据规则，只加严。
4. 不改变 CONTRACT 的架构与交互决定。

本 CR 服务于 REQ-052（冻结候选与证据）；与 REQ-069（交付真实性：未通过绝不称完成）一致。

## 验证与批准

- **红测：** 见“问题”，在 `ce47e73ac`（`81c950dc5` 加红测）上运行。
- **修复后应满足（结果见 PK10 报告与审查记录）：**
  - `RunCheckRecord` 二十六项通过，各连续运行 20 次。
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
  - 修复 2：去掉 `O_NONBLOCK`、去掉普通文件判断：`test_pk10_fix2_r201_a_fifo_at_the_log_path_never_blocks_the_snapshot`。
  - 修复 2：去掉 `O_NOFOLLOW`：`test_pk10_fix2_d2_a_source_that_is_no_readable_regular_file_is_omitted_with_its_reason`。
  - 修复 2：去掉重试、先发布 `stderr.log`：`test_pk10_fix2_r202_a_publication_that_fails_once_keeps_the_record`。
  - 修复 2：证据不完整时返回 0：`test_pk10_fix2_r202_a_publication_that_keeps_failing_is_said_aloud`、`test_pk10_fix2_d3_a_hash_or_record_that_fails_is_said_aloud_with_the_outcome`。
  - 修复 2：消息直接用 `str(exc)`：`test_pk10_fix2_r203_an_exception_without_a_readable_message_keeps_the_outcome`。
  - 修复 2（复审的变异，PK10-R-205）：去掉第 7 条的“已启动”判断（E）：`test_pk10_fix2_r205_an_unproved_group_before_the_spawn_notice_escapes`；只对 130 发布快照（G）、只看第一条 note（H）：`test_pk10_fix2_r204_r205_late_writes_through_an_inherited_descriptor_change_no_outcome`；去掉 flush 与 fsync（I）：`test_pk10_fix2_r205_a_snapshot_is_synced_before_it_is_published`。
  - 修复 3：note 读不出时当作已证明、第二次读取决定状态：`test_pk10_fix3_r300_a_survivor_changes_no_record_when_the_notes_are_hard_to_read`；从转换后的文字推断状态：`test_pk10_fix3_r300_what_the_notes_say_is_decided_before_they_become_text`。
  - 修复 3：类型名不加保护：`test_pk10_fix3_r301_a_type_name_that_cannot_be_read_costs_no_outcome`。
  - 修复 3：去掉 `poll`、去掉时限：`test_pk10_fix3_r302_a_full_stderr_pipe_holds_no_outcome_back`；用 `print` 代替 `os.write`：`test_pk10_fix3_r303_a_broken_stderr_changes_no_exit_status`；其他消息仍用 `print`：`test_pk10_fix3_a3_another_message_after_an_unproved_group_holds_no_outcome_back`。
  - 修复 3：去掉删除的重试、恢复旧的首行：`test_pk10_fix3_r304_a_removal_that_fails_is_retried_and_what_stays_is_named`。
- **本分支：** 保留 DRAFT 和原锁，bundle 只报告 `tools/run_check.py` 的基线摘要不符。
- **重锁实验：** 只在临时副本里模拟批准，依次运行 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-070-run-check-unproved-group-record.md`、`python3 tools/baseline.py verify`，再跑完整 bundle，随后按确切路径删除副本。该实验和开发自测都不构成批准或验收。
- **审查与批准：** 本 CR 改动检查进程的记录路径，属于进程生命周期变更。由两名互补的非 Claude 审查者独立审查，之后由 lead 在审查记录提交中批准并重锁（第 49 版；若 CR-068 先合入则为第 50 版）。

## 未纳入

- 正常结束后组里留下的成员（COMMON-TERMGROUP-NORMAL，CRB-3）与每个检查命令一个 cgroup（COMMON-TERMGROUP-CGROUP，CRB-4）：按 lead 裁定记为限制。
- 启动之后的 `OSError` 路径把 `stdout.log` 清空、用 `str(exc)` 覆盖 `stderr.log`（组未被证明为空时除外，见第 3 条）；信号与 `OSError` 记录的 `duration_seconds` 记 0。两者都是既有行为，本 CR 不改。
- **快照的限制（第 6 条）。** 组未被证明为空时，记录引用的日志是写记录时取的快照：快照之后存活成员的输出不在其中，它写进旧的、已解除链接的 inode，成员结束后随之释放。快照以读取那一刻看到的大小为界，那一刻正在进行的写入可能只有一部分在其中。这样的记录本来就不是 PASS；结束这类成员属于 COMMON-TERMGROUP-NORMAL/-CGROUP，不在本 CR 内。
- **保证的边界（D4，PK10-R-200）。** 快照只防存活成员经它**继承的描述符**写入。同一用户的进程按文件名打开日志就能改写它，和它能改写 `execution.json` 一样；同一用户的工具都防不住这一点。摘要之后的改写由 `verify_ref` 查出；发布与摘要之间的改写查不出（把日志换成 FIFO 还会让摘要一直等待）。两种情况下记录都不是 PASS。
- **note 可读且不带 `GroupNotProved` 的其他在途异常（第 7、9 条之外）。** 照旧逃出 `main()`，没有记录，与本 CR 之前相同。
- **PK10-R-102（待办）。** 第 1 条把已启动且耗时不少于超时值的直接 `GroupNotProved` 判为超时，依赖“直接抛出的只有超时清理”这一前提。

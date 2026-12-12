# CR-061 · live 闭包检查的实现身份、扩展自有根与 E-live 的 PATH（S2-d run 2 根因）

ID：CR-061
状态：APPROVED
批准人：lead（CTO）依 CR-003 D1 于 2026-12-12 在记录提交批准。实现与本 CR 经三轮互补审查（Pi 半 A、agy 半 B，编号 S2D1-R-100..699，每轮两段互不重叠），第 3 轮无 critical/high，其 medium R-500 由 Pi 先红后绿修复、lead 核查；记录见 `reports/reviews/M4-T11-S2d1.md`。其中两项放宽是所有者 2026-12-11 的决定（见“依据”），本 CR 只把它们写进 ADR-045 并实现，不扩大
日期：2026-12-11
基线：起草于 `task/M4-T11-s2d1`，分支起点 low 包 11 的头（当时审查中）；low 11 合并后分支 rebase 到 main，补丁不变（range-diff 见审查记录）。只改 `docs/adr/ADR-045.md` 的决定 1、决定 2、决定 6 第 7 项、判定表的 detail 与移交表的两行；不改受锁文件，不改 `tests/check-plan.json`、release-policy 与任何门禁或阈值，不 relock（先例 CR-057、CR-059）。

## 问题

S2-d run 2（2026-12-10）是 TEST-014-05 的第一次 live 运行，publicstreams 的闭包判 FAIL。根因报告（`.hoh-dev/m4t11/s2d2-rca/final.txt`，S2D2-RCA-001..011）的结论是：每个原因都在检查的驱动、分类器或环境里，不在产品里。

- **S2D2-RCA-001（high）**：Pi 1.8.0 的 `cli-runtime.js` 在 `main` 之前执行 `setupCli(){process.title=APP_NAME,…}`，把整个参数区清零，所以 `/proc/<pid>/cmdline` 变成 `pi` 加一串 NUL。驱动只在第一个 K1 样本上读一次 cmdline，而样本由 250 ms 节拍的跟随循环取，取到时 Pi 已经改过名，argv[1] 读成 `""`，于是误报 `implementation_outside_snapshot`。S2-b 的离线探测在每次 exec 处用 ptrace 停住进程再记录，所以没有这个问题。
- **S2D2-RCA-008（medium）**：同样的节拍会漏掉短进程。Pi 至少导入了四次 jsonschema，rpds 只被采到一次；Codex 的 `rg` 一次也没采到。
- **S2D2-RCA-003 / -005（medium / low）**：pi-lens 扩展从它自己的目录 `~/.pi-lens/bin` 启动 helper（marksman、typos-lsp、opengrep）。类别表里没有扩展自有的根，这些 helper 落到 K4b。.NET 的 `/memfd:doublemapper (deleted)` 被当成路径处理，也落到 K4b。
- **S2D2-RCA-002（medium）**：开发 shell 的 `.hoh-dev/env.sh` 把仓库的 venv 放在 PATH 最前面，`adapter-live.sh` 在 C' 之后原样保留了它。结果 Agent 工具回合里的 `python`/`python3` 用了 venv 自己的 jsonschema 和 rpds，被判为 K4b。
- **S2D2-RCA-007（medium）**：K4a 的记录缺少 ADR-045 ④ 行已经要求的 sha256、派生链、argv[0] 和配置目录；而且每个样本记一行（4430 行），放在每个回合下面，而不是 `observations.processes.user_config_derived` 里。所有映像都没有记 ppid 和 argv[0]，派生链无法从证据核对。
- **S2D2-RCA-010（low）**：maps 解析在第一个空格处截断路径，并丢掉 ` (deleted)`。带空格的路径因此被错分类；已删除的库则按它路径上现在的内容计算哈希。
- **S2D2-RCA-006（high，只涉及驱动代码，不改 ADR 文字）**：闭包修好后，Pi 回合下一步会落到 (g) 行 `turn_not_observed`。原因是没有故障时，`attempt_cancel` 和“unsettled”的判断都用驱动最后一次看到的状态，这个状态已经过时（RUNNING）；产品事实是终态在 seq 596，驱动的 CancelRun 在 seq 838。DC-S2-EVIDENCE (6) 本来就要求按产品事实定序，现在没有故障时也按同样的方式定序。

## 依据

- 所有者 2026-12-11 的决定 1（S2D2-RCA-001，原话选项“监视优先+闸门记录兜底（推荐）”）：每个 Attempt 起一个 exec 时监视，由它给出严格的内核证明（E2-kernel）；监视输给 Pi 的改名时，用 E2′。E2′ 是闸门的 verified E2 记录与 C' 文件的 dev/ino/ctime 交叉核对，加上改名形状且长度足够的 cmdline，加上 `NODE_OPTIONS`/`NODE_PATH` 两个名字都不在。判定写明成立的是哪一种证明。E2′ 是所有者批准的放宽。
- 所有者 2026-12-11 的决定 2（S2D2-RCA-003/005，“登记为 K4a（推荐）”）：`~/.pi-lens` 登记为 pi 家的扩展自有根，类别 K4a（`user_config_derived`，记录路径、sha256、派生链和 argv[0]，不判 FAIL）。匿名可执行映射（memfd）按所属进程的类别判定：作为某个进程的 exe，或者在 K1 进程里（登记之前），都判 FAIL。
- 所有者 2026-12-11 对 S2D2-RCA-004（`ty`）的决定：门禁不变，`ty` 仍是 K4b。由所有者在检查机上关闭 pi-lens 的 python LSP 或卸载 `ty`，本 CR 不涉及。
- lead 2026-12-10 22:56 UTC 的裁决：RCA-002 采用 B2（lead 决定），RCA-006、-007、-010 修复，RCA-008 由监视提高采样率，并在 ADR 写明采样的极限。

## 决定（ADR-045 的修订）

1. **决定 1 ① 行，E2**：live Pi 的实现身份是 **E2-kernel 或 E2′**，判定记录写明成立的是 `E1`、`E2-kernel` 还是 `E2-gate-record`，并保留两种证明的输入（身份样本的 exe、argv[0]、argv[1]、cmdline 长度与形状，闸门记录，驱动自己的 stat）。
   - E2-kernel 就是原来的 E2，判据不变：内核所见的 exe 是 `<C'>/<node.relpath>`，argv[1] 是 `<C'>/<implementation_relpath>`。
   - E2′ 要求下列各项全部成立：
     - ① 取样的根是 `attempts.pid`，起始时间与驱动第一次看到它时相同，exe 是 `<C'>/<node.relpath>`；
     - ② cmdline 呈改名形状：首字段非空，其后每个字节都是 NUL，总长不小于 len(node)+1+len(实现)+1；
     - ③ `gate.jsonl` 里恰有一条 `verified` 记录，其 `plan` 是 `E2`，`implementation.path` 是 `<C'>/<implementation_relpath>`；文件中没有 `exec_failed` 记录，每一行都是记录；该记录的 dev/ino/ctime_sec/ctime_nsec 等于驱动自己对 C' 只读文件的 stat；
     - ④ 根进程在 K1 样本上读到过环境变量名，且其中没有 `NODE_OPTIONS`、`NODE_PATH`。
   - 三种证明都不成立时，判 `implementation_outside_snapshot`，detail 列出 E2′ 不成立的子句。E1 不变。
2. **决定 1 的观察方式**：从 `attempts.pid` 已知起，每个 Attempt 一个线程，从一开始就每约 20 ms 采样一次观察集合；在第一次出现 K1 exe 之前，它另外每约 1 ms 读一次 `/proc/<pid>/{exe,cmdline,stat}`，在第一次 K1 exe 时取身份。
   - 身份只从完整的参数区取（S2D1-R-101）：首字段非空；pi 另需 argv[1] 非空，或者 cmdline 是覆盖整个 `[node, 实现]` 参数区的改名形状。
   - cmdline 读出为空是 execve 的瞬间：内核已换上新 exe，还没设好新的参数区。这样的读数和其他不完整的读数都不取，下一次再读。
   - 线程运行到被叫停，或根进程（pid 加起始时间，僵尸也算）消失为止，结束时置结束标志（S2D1-R-103）。
   - 线程只读 `/proc`，不用 ptrace，不发信号。
   - **采样的极限**：闭包 PASS 只表示没有观察到逃逸，不证明逃逸不存在。
3. **决定 1 ④ 行**：加入“声明给某一家的扩展自有根”。这一项只有 pi 家的 `~/.pi-lens`，只对 pi 家的回合有效，与 ④ 一样排在 K0、K3 之后；`$HOME` 下不加别的目录。④ 的记录改为每个 (家, 路径, sha256) 一行，带 sha256、`deleted`、所属配置目录，以及进程表（pid、ppid、argv[0]、到 `attempts.pid` 的派生链）。记录放在 `observations.processes.user_config_derived.<家>`。每个被分类映像所在的进程都记录 ppid、argv[0] 和派生链。派生链不终止于 `attempts.pid` 时（扫描里缺父进程或成环），不当作完整的链，记为观察的问题 `process_observation`（S2D1-R-202）。
4. **匿名可执行映射**：`/memfd:<name>` 按所属进程判定。作为某个进程的 exe 时 FAIL；在 K1 进程里时 FAIL，直到登记（移交表新增一行）；其他情况取所属进程 exe 的类别。
5. **maps 的路径**：路径取 inode 之后的整段，含空格。` (deleted)` 单独记为 `deleted`；标为 deleted 的映像不做 realpath，也不按路径计算哈希，sha256 记为 `deleted: not hashed`。
   - maps 按字节读取和解析，非 UTF-8 的路径与 memfd 名按字节保留（S2D1-R-200）。
   - 读取出错时，只有进程已消失才不记；其他错误记为 `process_observation`，不跳过。是否已消失按第 8 条的分类规则判断。
   - 不是绝对路径、或含 `.`/`..` 分量的路径，一律按 ⑥ K4b（S2D1-R-203）。
6. **决定 2，E-live 的 PATH**：`<C'>/bin`、`<C'>/node/bin` 之后接继承的 PATH，但先去掉仓库自己的 `.hoh-dev/{venv,runtime/node,tooling}/bin`：
   - 这三个目录按脚本所在仓库的根解析；脚本所在仓库是链接工作树时，还按它的主检出（`git rev-parse --path-format=absolute --git-common-dir` 的父目录）解析同样三个目录（S2D1-R-201）；
   - 去掉的是 realpath 与其中之一精确相等的绝对条目，只针对这几个确切目录，不按模式匹配；
   - 其余条目原样按序保留；
   - 去掉的条目按序记进 `agent-snapshot.json` 的 `path_removed`；
   - 去掉之后什么也不剩时，PATH 就是 `<C'>/bin:<C'>/node/bin`，末尾不接空条目（空条目即当前目录，S2D1-R-204）。
7. **决定 6 第 7 项、判定表 detail、移交表**：按上述各条同步。移交表“用户配置派生的进程”一行写明 `~/.pi-lens` 的登记和 `ty` 的处理；新增一行“K1 进程里的匿名可执行映射”。
8. **`/proc` 读取的分类与产品状态的轮询**（审查修复轮 2，lead 的 DC-S2D1-PROCREAD；S2D1-R-300、R-301、R-400、R-401、R-402）。ADR-045 决定 1 “`/proc` 读取的分类”“产品自己推进的状态要轮询”“记录里的路径”三条写明细节。
   - live 检查里每一次决定判定的 `/proc` 读取都经过同一个分类器：只有 ENOENT、ESRCH，或读取之后的 stat 显示另一个起始时间，才算进程已消失。EACCES、EPERM、EIO 等错误即使随后进程退出也记为问题；“该 pid 已不是进程”不再算已消失。
   - 根进程仍在运行时 environ 为空记为问题。argv[0] 读不出时记 `unreadable: <种类>`，并记问题。
   - 泄漏检查与遗留检查读不出的进程记为问题，除非它可证明不是回合的进程（真实 uid 不同，或起始早于本测试）。读不全的检查什么也不证明，轮询时下一次再看；清理采样没有在 16 s 内得到完整的“已消失”证明时，失败的检查记为 `left_after_look`（FAIL），有证明时只记录。
   - 故障取消的 run 的终态改为轮询，driver 在 host 停止前先等它。
   - 记录里的路径有损转换为字符串。

## E2′ 不再证明什么

E2′ 不再证明内核看到的 argv[1] 是 `<C'>/<implementation_relpath>`。它信任的是：闸门执行的就是它在 verified 记录里写下的 `plan.implementation`。这一点目前只由闸门的单元测试钉住（`crates/hoh-app/src/gate.rs` 的 `Verified::record` 与 `invocation`）。如果闸门有缺陷，记录一条路径却执行另一条，这个缺陷在 live 里会通过。长度条件只界定参数区的大小，不能识别路径。监视取到身份时（E2-kernel），这一项照旧由内核证明。

## 不放宽

以下各项与今天同样严格：
- 类别表的其余各行和顺序；
- K3、K0、K4b 一律判 FAIL；
- 闸门映像在首个 K1 exe 之后再出现即 FAIL，没有样本即 FAIL；
- Claude 的两个开关、Pi 的 `PI_MANAGED_INSTALL_ROOT`；
- E1 与 E2-kernel 的判据；
- `ty` 与任何别的 `$HOME` 目录。

E2′ 的每一条都是必要条件，每条单独不成立都有自己的测试。没有故障时 CancelRun 的定序与有故障时规则相同：产品事实无法定序时按“被取消覆盖”处理，并附说明。这在过去依据过时状态判为 AfterEnd 的情形下更严，不是放宽。

唯一的例外是没有故障、驱动的 CancelRun 也没有留下 `run.cancel_requested` 事件的情形（S2D1-R-102）：例如 run 已经终态，命令被拒；或者请求失败。这时 CancelRun 没有取消任何东西，已结束且未被标记（`cancel_requested` 为 0）的 Attempt 按 AfterEnd 判定，并附说明。基线原本按观察到的 SETTLED/FAILED 也判为 AfterEnd；现在改按产品事实判定。未结束或已被标记的 Attempt 仍按“被覆盖”处理。

修复轮 1 另外加了几道失败即关闭（fail-closed）的防线：
- maps 读取出错且进程仍在时记为问题（S2D1-R-200；修复轮 2 起“已消失”只按第 8 条的分类判断）；
- 派生链不终止于根时记为问题（S2D1-R-202）；
- 含 `.`/`..` 的路径判 K4b（S2D1-R-203）；
- 身份只从完整的参数区取（S2D1-R-101）。

修复轮 2（第 8 条）又加了几道：
- 读不出的 exe、cmdline、environ、stat、`/proc` 列表记为问题；
- 泄漏检查与遗留检查中，读不出且可能属于回合的进程记为问题；
- 清理采样中失败的检查不算 clear，没有后来的证明时记为 `left_after_look`；
- 监视线程读不出根进程 stat 时带着问题结束；
- K1 只在取到身份时才算见到。

故障取消的 run 的终态改为轮询，只消除误判 FAIL，仍要求 CANCELLED。泄漏检查与遗留检查的候选收窄（审计表附注 A：真实 uid 不同、或起始早于本测试的进程不算候选）只排除可证明不属于回合的进程。

这些都只会让检查更严。

## 验证

- 每一项先写测试，确认失败原因正确，再实现。测试名、红绿记录与变异见 `.hoh-dev/self-tests/m4t11/s2d1/items.md`，审查修复轮 1 的见 `.hoh-dev/self-tests/m4t11/s2d1/fix1/items.md`，修复轮 2 的见 `.hoh-dev/self-tests/m4t11/s2d1/fix2/items.md`，`/proc` 读取与产品状态读取的逐行清单见同目录的 `proc-reads.md`。
- E2′ 读取的 `gate.jsonl` 由 DC-S2C-E2E 的端到端测试在产品真实写出的文件上核对，包括记录的路径、计划以及与驱动 stat 的一致性。
- live 验证是 S2-d run 3（本 CR 之后、所有者处理 `ty` 之后）。在此之前，本 CR 只有自测，不是验收。

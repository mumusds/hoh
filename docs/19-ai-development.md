# AI自主开发执行手册

你现在开发的是 HoH 本身，不是另一个示例产品。阅读顺序：CONTRACT（含 CR-001）→ 当前任务关联的需求（`contracts/requirements.json`，生成视图见 `docs/02-functional-spec.md`）→ 架构、数据 → 编排、算法 → 适配 → UX → 验收。按需读全文，不要一次把全部文档塞进上下文。

## 启动

在已选择的隔离 VM 中，以非 root 用户打开主开发会话（默认 Claude Code），粘贴 LAUNCH_PROMPT。该会话先执行 `bash scripts/bootstrap.sh --yolo`；之后每个新 Shell 先 `source .hoh-dev/env.sh`（也会加载可选的 `.env`），再运行包自测和 preflight；每台 VM 还要运行一次 `bash scripts/dev/test-infra.sh` 准备测试基础设施（CR-003 D3）。已有 CLI/模型配置保留；缺工具可以安装；缺真实认证这类只有用户能提供的条件，精确记录为阻塞。

## 自举编排（CR-001）

- **M0–M2：** 一个主开发会话（顶层，单写者）加独立 Review 会话。Review 通过 `python3 tools/agent_task.py --agent codex --role reviewer --prompt-file <渲染后的prompt>` 发起一个全新会话；Codex 提示“模型容量已满”（服务端临时拥挤，不是额度用完）时，先换模型重试 Codex（如 `--model gpt-6.1-sol`），仍不行再改用全新的 Claude 或 Grok 会话；需要时可让另一个 Agent 的全新会话在同一候选上并行做第二份独立 Review。四个 Agent（Codex、Claude、Pi、Grok）都是足额订阅（项目所有者，2026-11-05）。agy（Antigravity CLI，Gemini 4 Neon，项目所有者 2026-11-25 提供）与 Grok 一样是自举助手，可承担开发、Review 与 QA。Grok 与 agy 只用于自举阶段，不是产品 Agent，也不能在 run_check 检查内运行（`contracts/live-session.schema.json` 只接受 codex、claude、pi，桥会以 64 拒绝），检查内的会话用这三个 Agent。Review 只读冻结候选、不改代码。
- **v0.1 发布：** 在 M2 全部完成后（CR-003 D2）。QA 与 Review 必须是两个不同的独立会话，且都不同于开发会话（门禁会核对原生 attempt 记录中的 session_ids）。检查内的独立会话用 `agent_task.py --report-out "$HOH_EVIDENCE_DIR/independent-report.json"` 运行：Agent 在最后一条消息里给出 ```hoh-report 代码块，身份与哈希由桥在会话结束后填写。
- **M2 通过后：** 按产品默认团队接入 Codex 指挥与 Pi QA，并先用小任务与外部结果比对，不让未验证的 Runtime 自己签收自己。
- **防嵌套：** `agent_task.py` 给每个原生子进程设置 `HOH_BOOTSTRAP_PARENT`；带这个变量的会话不能再以 `--top-level` 或 `start.sh` 启动顶层会话。
- **会话身份：** `HOH_BOOTSTRAP_PARENT` 只表示“已在自举会话之内”，`start.sh` 启动的顶层会话自己也带它，不能单凭它判定为委派会话。委派会话带 `HOH_DELEGATED_TASK=<role>`（输入以 `[HOH_DELEGATED_TASK]` 开头），或其 `HOH_BOOTSTRAP_PARENT` 不等于顶层会话设置并向下继承的 `HOH_TOP_LEVEL_SESSION`；用户直接启动、没有这些标记的会话是顶层主会话（docs/22）。

## 执行节奏

```bash
python3 tools/taskboard.py list
python3 tools/taskboard.py next
python3 tools/taskboard.py claim M1-T01 --owner main-dev
# …TDD、实现、提交、冻结候选、独立 Review、修复…
python3 tools/taskboard.py set M1-T01 done --owner main-dev --note ".hoh-dev/evidence/… 与 review 报告路径"
```

一个任务的流程：引用任务的 `acceptance`（缺省为其需求的全部 AC）与 `checks` → 先写会失败的测试并确认失败原因（覆盖 TEST-NNN-MM 的测试名含 `test_NNN_MM`，检查脚本据此写出 `test-results.jsonl`）→ 最小实现 → 局部检查 → 提交 → `candidate.py freeze` → `run_check.py` 运行计划内的检查 → 独立 Review → 修复 → 推送、PR、CI 通过后合并 → 更新任务状态。依赖 outline 需求的任务会被 `claim` 拒绝：先完成该里程碑的 spec 任务（见 docs/08）；只细化不减范围的 CR 按 CR-003 D1 经独立 Review 后由 CTO 批准（docs/21）。每个任务完成后继续下一个，不等用户确认下个里程碑，也不在 v0.1 停下。

每次会话结束或压缩前按“恢复”一节的格式更新 `.hoh-dev/PROGRESS.md`。不要只留自由聊天记忆。RESUME_PROMPT 按事实重建现场，不能因为上次 Agent 说“完成”就相信。

## 持续推进与等待（只对顶层会话）

- 持续执行依靠原生能力（Claude Code 的 `/goal` 或用户的指令），不另造无限发送“继续”的外层循环，也不叠加功能重复的继续执行钩子；会话告警钩子（StopFailure/SessionEnd，docs/22）只记录与提醒，不是续跑机制。项目设置不在 Stop（一轮正常结束）上挂钩子，`/goal` 自带的判定除外。
- 长命令、检查与外部审查用 Claude 管理的后台任务（`run_in_background`；Codex 或 Pi 作顶层会话时用其原生的后台机制，没有时前台运行并设超时），在 PROGRESS 的“Current state”里记下原生 task ID、attempt 目录、候选、结果路径与收取条件；不用 `nohup`/`&` 后口头说“会等通知”。新环境先用一个无副作用的短任务验证“启动→可见→完成通知→读取结果→继续”。
- 每次准备结束回复前依次检查：已完成但未处理的结果（先消费）、可执行的任务（就执行）、真实等待项（必须有有效的托管任务及其唤醒条件）。没有任务、没有唤醒条件而目标未完成时，不得以“等待”结束；状态更新不是结束的理由。
- 委派的 Review/QA/Research 会话完成指定任务后正常结束，不适用本节。

## 审查收敛

- 每轮事先写明：候选（candidate_id、commit、tree）、diff 范围、REQ/AC、风险范围、通过条件（模板：范围审完且无 critical/high）；多个审查者事先分配不相交的编号段。
- 首轮完整审查；修复后的复审聚焦修复 diff、相关调用链与回归，有新证据才合理扩展范围。一般一个独立 reviewer；文件删除、进程生命周期、并发等高风险变更用两个互补的 reviewer（不同 Agent、不同侧重点）。
- getRun 读取路径的可信基（ADR-044 §0）：一个 diff 只要改动下列文件或项，或改动下列模块声明（包括它的属性、包住它的项和它周围的注释），就要两名互补的审查者：`crates/hoh-core/src/persistence/read_handle.rs`、`persistence/query_sql/read_sql.rs`、`persistence/query_sql.rs`、`persistence/query_sql/identities.rs`、`persistence/query_sql/readers.rs`、`persistence/mod.rs` 中的 `Reader::run_projection`、`crates/hoh-app/src/host/get_run_port.rs`；声明是 `persistence/mod.rs` 中的 `mod read_handle;` 与 `mod query_sql;`、`query_sql.rs` 中的 `pub(super) mod read_sql;`、`mod identities;`、`mod readers;`、hoh-app `host/mod.rs` 中的 `mod get_run_port;`，以及从 crate 根到这些声明的路径。`Cargo.lock` 中 `rusqlite` 或 `libsqlite3-sys` 的版本变化也按这条处理，审查时复核 G2 的 opcode 允许表（ADR-044 §13 第 3 条）。唯一的例外是只改 `read_sql.rs` 槽位的 diff：槽位里没有代码，文法由模板固定，每条文本由准入检查判定，并由 G3 与快照核对，所以按所在切片的规则审查；槽位之外多一个记号，模板就失败，这个 diff 就成了 TCB 的 diff（ADR-044 §0，DCT-RR3-554）。lead 分派审查时按 diff 涉及的路径、项与声明判定，并在审查任务书中写明这一条。（CR-053 §8）
- critical/high 必须修复并复审；medium 对照实际 AC 与用户可观察行为决定本轮修复或记录延期；low 与风格建议默认延期，不自动触发“修 low→完整重审”。延期的处置写进入库的审查记录（`reports/reviews/` 的该轮表格），PROGRESS 的 Follow-ups 只作指针。已解决项单独列出，不当作新发现；保留审查者给的等级，开发者可记下不同看法但不得自行降级。报告结论冲突时按证据裁决（可复现的缺陷优先），不按多数表决。
- 同一类问题连续两轮再现时，暂停在同一路径上叠补丁：复盘完整的不变量与资源生命周期，写一份简短的设计修正（必要时先让只读助手对抗性检查），验证后再恢复实现。这不是停工。
- 收敛与轮数上限（所有者 2026-11-21）：
  - 通过条件：本轮没有 critical/high，且本轮的 medium 都已处置（修复，或按 AC 与可观察行为记录延期）。low 一律记入待办，不阻塞通过。
  - 复审只看修复 diff 及其调用链与回归。复审在修复 diff 之外的新发现，只有 critical/high 阻塞；medium/low 记入待办，不扩大本轮范围。
  - 第 4 轮是上限。第 4 轮没有 critical/high 即通过；第 4 轮提出的 medium 由开发者修复（先红后绿），主会话核对测试与 diff 后合入，不再开新一轮审查。
  - 第 4 轮仍有 critical/high：停止在原路径上修补，主会话写根因与设计修正（必要时简化或缩小设计，不缩小需求范围）；修复后由一个全新会话做最后一轮（第 5 轮），只核对这些 critical/high。仍有 critical/high 时记为阻塞，报告所有者决定，不再循环。
  - 设计审查与实现审查各自按此上限计数；第 4 轮之后的设计修正不重置计数，只引出那一轮最后的复核。
  - low 待办写进入库的审查记录和 PROGRESS 的 Follow-ups；每个里程碑的 verify 任务之前，集中做一个“low 清理包”（一次实现加一轮轻审，按同一规则收敛）。

## 并行与分层验证

- 始终只有一个主写者。需要时最多并行 2～3 个只读助手，分别负责规格/影响分析、最小复现与测试设计、独立审查；每个子任务写明范围、输入版本（冻结的 commit 或 worktree）、输出与停止条件，不递归启动顶层会话。等待审查时主会话只做不修改受审候选的工作；下一版本若在另一 worktree 开发，必须独立冻结并取得自己的检查与审查证据。不为额度利用率制造任务。
- 验证分层：先最小复现与受影响测试，再计划内的完整检查，最后正式候选的 QA/Review。变异测试用来核实关键断言能变红，不为杀死率无限加变异。检查全部通过、版本未变且无新证据时，不机械重跑整套检查。新候选绝不沿用旧候选的验收（恢复时的核对见下一节）。
- 本机的重测试共用一个测试槽 `/home/ai/dev/.hoh-test-slot.lock`（文件锁）。`scripts/dev/pre-pr.sh` 自己取槽，不要再包一层 flock；冻结检查 `tools/run_check.py` 不取槽（受锁的门禁工具，正式环境没有这个槽），由调用方持槽运行：`flock /home/ai/dev/.hoh-test-slot.lock python3 tools/run_check.py …`。等待槽的时间因此不计入检查记录的时长。（BT-03，2026-11-25 所有者授权按主会话推荐处理：不改 run_check。）M4 起还有全机 D4 测量锁 `/run/lock/hoh-m4-measure.lock`（CR-028 §5.1 C1，由 `scripts/dev/test-infra.sh` 预置并按 boot 登记 inode）：普通 cargo/检查负载经 `python3 scripts/product/m4measure shared -- <命令>` 取共享锁：测试运行先取槽再取共享锁，构建与 lint 只取共享锁（pre-pr 的每个 cargo 步骤——static、build、各测试运行、fault matrix、deny、deployment——都已这样运行；运行 cargo 的入口 `scripts/product/cargo-tests.sh`、`tui-pty.sh`、`deployment.sh`、`recovery.sh`、`adapter-live.sh`、`static.sh`、`release-exe.sh`、`traceability.sh`（它的 cargo 产品步骤）、`scripts/check.sh --product`，以及启动真实 systemd 单元的包自测 `scripts/check.sh --bundle` 与 `--reports`（ADR-042 决定 4b 第 19 条；pre-pr 的 bundle 步骤调用前者）开头经 `scripts/product/m4shared.sh` 在共享锁下重新运行自己一次，已持有共享锁或处在已验证的独占测量上下文中时不再请求，也不取槽；无登记的主机如 CI 只记一条说明后照常运行）。正式测量由 `python3 scripts/product/m4measure exclusive --out <新目录> -- python3 tools/run_check.py …` 先独占槽、再独占测量锁，工作负载与每个测量阶段各在一个登记了 cgroup 与 inode 的临时 scope 中运行（`hoh-m4-work-<exec>.scope`、`hoh-m4-phase-<exec>-<阶段>.scope`，有 RuntimeMaxSec 上限），清理以 cgroup 为界并在证明成功后才释放（由 guardian 证明；guardian 死亡或超过清理期限时由包装器自己按同一清单清理并证明），证明不成立就一直持锁并逐轮记录、定期报告；包装器与 guardian 都死亡时锁文件随之空出，工作负载由其 scope 的 RuntimeMaxSec（3600 s）经用户管理器结束；同一用户无特权也能让工作负载的进程离开 work scope 而不被清理找到：自己启动而不登记的 `systemd-run --user` 单元（SA-F2-01），或把后代写进自己在用户管理器 `app.slice` 下新建的兄弟 cgroup（M4T03A-502）。被测运行自己启动的 transient 单元例外（ADR-042 决定 4a、4b）：首次看见时每个进程都是包装器后代的 scope，或 unit 环境带本次测量标记 `HOH_M4_ORIGIN` 的 service，由 guardian 登记并由收尾停掉；所以测试经 `systemd-run --user`（不带 `--scope`）启动 service 时，有 `HOH_M4_ORIGIN` 就原样传 `--setenv=HOH_M4_ORIGIN=…`。测量 CPU 隔离不是 m4measure 的一步：包装器只在两锁持有后与释放锁之前，从 cgroupfs 只读地记录测量之外各单元的 CPU（`wrapper.json` 的 `cpu_isolation`），噪声规则照旧；隔离由操作者在参考机第二步测量的前后执行（见下一条）。这无法阻止，属于 ADR-021 的同一用户余项：这样的进程可能在证明与释放之后仍存活；它运行期间噪声采样把它记为未登记负载（runner 的后代却不在任何登记的 cgroup 中），正式测量因此以 MEASUREMENT_NOISE（78）失败关闭，不会 PASS；锁忙或噪声时退出 78（MEASUREMENT_BUSY/MEASUREMENT_NOISE），不 PASS。
- 参考机第二步测量（ADR-042 决定 7 第二步，决定 4b 第 7、14、16 条）前后的 CPU 隔离由操作者执行，用 ADR-042 决定 7 第二步的那段 bash 脚本整段运行，不在交互 shell 里逐行粘贴。顺序固定：先 `python3 scripts/dev/measure_isolation.py status && … apply --note "<这次测量>" || exit 1`，两者任一失败就停，不在未隔离时测量。`status` 退出 0 表示没有意图文件、每个单元都可读、也没有单元的 `AllowedCPUs` 排除任一测量 CPU。`apply` 先把各单元及其原 `AllowedCPUs` 写成持久的意图文件，然后才经 `sudo -n systemctl set-property --runtime` 把 `system.slice` 与各登录会话 scope 限制在测量 CPU 之外；意图文件已存在、有残留限制或意图文件读不了时拒绝。然后跑第二步 `python3 scripts/product/m4measure exclusive --feasibility …`。之后由 EXIT trap 在每条路径上（`exclusive` 失败或被中断也一样）执行 `restore` 与 `status`，这段恢复一开始就忽略 INT、TERM、HUP，恢复期间再按 Ctrl-C 也不会打断它们：`restore` 按意图文件逐个设回原值并读回；全部读回、且没有尚未收齐的 set-property 进程组之后，才删除意图文件；否则意图文件保留，按提示等这些组结束或处理失败，再重跑 `restore`，直到 `status` 退出 0。工具的每次 sudo、systemctl 调用都在自己的进程组中运行，被中断或超时时先等整组结束（sudo 的 root 命令可能比 sudo 活得久）；没收齐的组一经判定就连同身份写入意图文件，写盘期间挡住这三路信号；之后的 `restore` 等这些组结束，pgid 已被别的进程组复用时不再等。`AllowedCPUs` 按 CPU 集合读取与比较，`systemctl show` 的空格分隔形式也一样。之后读 `wrapper.json` 的 `cpu_isolation`，核对 `at_admission` 与 `at_end` 中这些单元都是 `on_measured=false`。测试只经该工具的 `--tools`、`--cgroup-root`、`--intent` 接缝运行，从不碰本机。隔离不限制用户管理器的 `app.slice`（测量自己的单元在那里），也不限制用户管理器自己的 `init.scope`（它不能可靠地接受 `AllowedCPUs`，决定 4b 第 20 条；它的主进程可按决定 4b 第 22 条在 reference 的 `declared_cgroups` 中声明为 `/user.slice/user-<UID>.slice/user@<UID>.service/init.scope`，准入时绑定，`verdict --final` 时再读，变化即作废；最终裁决写出即冻结，之后收尾时再读到的变化只记在 `wrapper.json` 的 `cleanup.declared_rebind` 中；`init.scope` 中的其他进程仍计为负载）：第二步窗口内，任何会话都不启动 `systemd-run --user` 单元，不直接运行 `python3 -m unittest discover -s tests/bundle`（`check.sh --bundle` 与 pre-pr 会等独占测量结束，决定 4b 第 19 条）。
- 审查、QA 与实验用的仓库副本、worktree 和 `CARGO_TARGET_DIR` 放在 `/home/ai/dev` 下（`mktemp -d /home/ai/dev/<任务>-XXXXXX`），不放在 `/tmp` 或会话的 scratchpad（它也在 `/tmp` 里）。`/tmp` 是 tmpfs，每个用户的配额约 25 GiB（tmpfs 的 80%），由该用户的所有会话共用，一两个 cargo target 目录就能用完；此后各会话的测试与检查都以 EDQUOT（errno 122）失败、git 以 128 退出，看起来像随机失败（2026-11-17 包自测的 6 项失败即此，复现见 `.hoh-dev/evidence/bundleflake/edquot-repro.log`）。用完即删；派发审查、QA 或实验时把这一条写进 prompt。

## 恢复

先对账再行动：`python3 tools/taskboard.py list`、`git worktree list` 与各 worktree 的分支/dirty 状态、`gh pr list` 与 CI、仍在运行的进程、`.hoh-dev/attempts/` 中已结束但未处理的结果。running 任务先核实实际 owner；旧会话确已结束才按台账规则接管。台账以 taskboard 为准，不新增第二套台账。核对历史证据的候选、规格与环境，引用时标明是历史结果。`.hoh-dev/PROGRESS.md` 顶部只写最新现场：主分支与工作区、当前任务/owner、候选、已收/待收结果（含托管任务 ID）、阻塞、下一条具体动作（`## Next`，SessionStart 钩子读取它）；旧轮次移到历史区并保留证据链接。

## 自举限制

原生 CLI 可能因服务、token 或实现限制而终止；本包不假称一个提示词能强迫 Agent 无限持续。依靠底座原生的长任务和续会话能力，加上明确的 checkpoint；不允许用 while true 空转追加“继续”。

允许自主做小范围实现决策，并留下 ADR；不重复询问用户已采纳的架构与交互。实现细节未知时，先做源码研究或小实验。只有重大范围改变、降低门槛、改变 CONTRACT 决定、身份认证和外部费用授权才需要升级给用户；已授权与仍需询问的清单见 CLAUDE.md。

## 不能走的捷径

- 只交 MVP、v0.1 或架构文档就称完工。
- 用 mock 冒充三 Agent 集成；用 `--mode` 自报 live。现在 mode 只能来自冻结的检查计划。
- 删除 Web、插件、自定义角色或时间线。插件只能按 CR-001 带证据降级。
- 让开发者自己当唯一验收者；把 BUNDLE 自测当产品测试。
- 降低或跳过 required gate；编辑受锁文件而不写 CR。
- 捏造官方接口、执行结果、用量或模型名称。

## 提交与报告

小批提交，使用 feature branch（`task/<id>-<slug>`），commit 关联任务与 REQ；有 remote 就走 PR/CI（项目所有者已授权推送、开 PR，并在 CI 通过且独立 Review 无 critical/high 时 `gh pr merge --rebase`），没有就用本地候选。每个阶段按真实执行结果列出 PASS/FAIL/BLOCKED/NOT_RUN 与 mock/product/live。只有 release_gate 对 v1 profile 通过才能报告 COMPLETED（或 COMPLETED_DEGRADED）；否则如实报告 INCOMPLETE/BLOCKED 与恢复点。

## 子任务防串岗与基线状态

单次桥默认添加 `HOH_DELEGATED_TASK` 信封。所有原生 Agent 读取根 AGENTS 时，先按这个信封进入局部执行，不能因为项目总目标而自动接管整个工程。指定的 role 不是装饰标签：输出必须保留 task/attempt/role 身份，QA 与 Review 不得转成开发。

`contracts/` 下的需求、场景、policy 与 schema 受基线锁保护，不保存实现进度。实施进度写 `.hoh-dev` 台账与报告；产品上线后写 Runtime 投影。正式范围或验收修订走 CR 和新的基线锁。

正式 integration 只经 `m4measure exclusive`（formal integration only through m4measure exclusive）。
`cargo-tests.sh integration` 在未包装的开发运行中只执行 debug，随后把六个 release TEST 的非 FAIL 行记为
`SKIPPED/MEASUREMENT_NOISE`，退出 78；已有失败退出 1。包装运行的 debug 也经过 `phase`；退出路径先证明
release 组收尾，再冻结准入窗口、派生结果和收取三个工件。debug 成功但执行数为零时保留 `NO_TESTS` 的退出码 3；
cargo 本身失败优先于零测试判定。三份工件与自测均不是独立验收。

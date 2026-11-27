# ADR-042 setup 产品链实验（DC-ADR042a）

日期：2026-11-27。任务：M4-T03；关联：REQ-064。

本实验核对 `6a04aa9a:docs/adr/ADR-042.md` 决定 1 的 setup 表，开发基线为
`5a0bcf946405687a16dab8afce3fbdc00ffacee3`，分支为 `task/M4-T03-release-setup`。
测试入口是 `crates/hoh-app/tests/m4_setup.rs::m4_setup_reaches_developer_running`，没有验收 TEST id。
它启动当前 debug `hoh` 客户端，再由客户端的真实 `delegated_scope` 路径启动独立 host。
使用真实用户 manager、临时 HOME、仅含 fixture Claude 和必要工具的 PATH；不建立私有 manager，
不通过隐藏 `__host` 入口启动，不写 SQL，不调用 Runtime 私有写接口。

外部驱动只用 CLI、`POST /v1/commands`、`GET /v1/runs/{id}`、团队/任务查询和 `/v1/events` SSE。
CTO fixture 可以写入并提交用户项目中的 `docs/`；索引通过调试测试的专用入口调用产品
`hoh_core::specindex::generate_index`，该入口只读 Markdown、写 `index.json`。
批准命令采用 `world/approval.rs` 已有的同 uid、root-owned sudo 边界，使外层开发会话的身份
不会被误当作用户批准的来源。fixture 不访问真实 agent、凭据或用户安装。

结果类型为 **product+synthetic，自测，非验收**。录制协议帧中的版本、用量和成本只是 fixture 数据，
不是本次真实模型调用。这里不证明 release 性能、私有 manager 的 service/scope 双路径、
百万数据库、负载测量或第 15 步 acceptance；也不替代 M4-T04 的独立 QA/Review。

## 第 7 步的失败复现

起草模板的真实内容包括 `docs/spec/spec.md`。CTO 另写 `docs/spec/m4.md` 后，如果按旧表
只把 `m4.md` 交给索引生成器，再提交整个 `docs/`，收尾读取到的已提交 Markdown 集合就比
索引记录多一个文件。`crates/hoh-app/src/host/drafting.rs:823` 重新生成索引，`:834` 以
`committed docs/spec/index.json differs from the committed Markdown` 拒绝。

`setup-red-assertion.log` 的测试在 1.84 秒内退出 101；SSE seq 57 是
`task.protocol_correction`，而非断言要求的 `spec.draft_completed`。其完整载荷和清理记录在
`.hoh-dev/self-tests/m4t03/setup-red-assertion-artifacts/`。这是真实断言失败，未修改产品代码。
更早的 `setup-red.log` 同样记录了这一拒绝，但测试当时漏等 `task.protocol_correction`，
且清理命令漏写 `CancelRun.reason`；它只作为设施调试记录，不能冒充合格红灯。
该轮登记进程已按 PID/start_time 清理，记录为 `setup-red-cleanup.log`。

修正后的 fixture 枚举顶层全部 `.md`，要求恰为 `m4.md` 与 `spec.md`，一起生成索引并提交。
主测试再从实际 commit 读回文件集合、索引字节摘要以及相对初始提交的写集；只有真实
`spec.draft_completed` 的摘要一致且写集全部位于 `docs/` 才通过第 7 步。

## 证据位置与执行边界

本次原始记录保存在本 worktree 的 `.hoh-dev/self-tests/m4t03/setup-*`，属于诊断证据。
每个检查日志第一行保存实际 argv，末行保存 `exit_code`；每轮实验独立保存原始 SSE、
CLI stdout/stderr、HTTP 请求与响应、fixture prompt/TaskResult、提交规格以及清理记录。
所有实际执行测试的 cargo test 调用依次取得全机测试槽和共享测量锁；`pre-pr.sh` 自己取得测试槽，
其仅编译的 `--no-run` 步骤按既有脚本在槽外取得共享测量锁。
没有运行 `tools/run_check.py`、冻结 candidate、修改检查计划/基线或推进全局任务板。

基线 `drafting` 与 `spec_review` 共 29 项通过，见 `setup-baseline.log`，退出 0。
修正索引后的 `setup-chain-1.log` 已到第 8 步：seq 56 为真实 `spec.draft_completed`，
seq 65 为 `spec.changed{cause:approved}`。它在第 9 步退出 101，原因是测试附加了
`GET tasks` 的 `lease == null` 条件。`persistence/leases.rs:1` 说明槽记录永久保留，
`persistence/trace.rs:222` 的查询没有按租约有效性过滤；该字段非空不能说明 Attempt 仍活着。
修正只移除这项不在 setup 表内、语义错误的附加条件；仍严格要求 D 为 CANCELLED、
所有 Task/Attempt 终态，并核对已登记 fixture 进程的 PID/start_time 已不再存活。
该轮清理 PASS，后续步骤没有执行。

## 第 1–13 步的实证

下表引用 `setup-chain-2-artifacts/events.jsonl` 的全项目 `seq`，逐步断言载荷在同目录的
`steps.jsonl`，命令与响应分别在 `commands.jsonl`、`http.jsonl`。这轮第 1–13 步均通过，
测试最终退出 101 的唯一原因是随后执行的第 14 步 DELIVERED 探测失败；不能把整轮称作绿灯。
文件位置均相对本分支，`core/` 表示 `crates/hoh-core/src/`，`host/` 表示
`crates/hoh-app/src/host/`，`client/` 表示 `crates/hoh-client/src/`。

| 步 | 实际命令/API 与本分支落点 | 已观察事件与最后一列断言 |
| --- | --- | --- |
| 1 PASS | 写临时 `.hoh/config.toml`；`core/config.rs:14`、`host/http.rs:424`；通过 `GET /v1/runs/{D}/team` 读回 | 六角色全为 `claude`，`config_revision=1`；整个窗口没有 `config.invalid`。配置不会写真实 HOME。 |
| 2 PASS | host 自动运行兼容套件；`host/suites.rs:1` | seq 18 `compat.suite_completed{agent:claude,status:PASS}`；实际 manifest 的 `agents.claude.suite.status=PASS`；团队没有 `COMPAT_UNVERIFIED`。 |
| 3 PASS | `hoh -p 'm4 draft' --detach --output json --project <p>`；`client/prompt.rs:51`、`core/persistence/adoption.rs:62` | D 为 BUILD/BLOCKED；seq 12 `question.asked{reason:no_spec}`；投影恰一个开放问题。 |
| 4 PASS | `hoh -p draft --resume <D> --detach --output json --project <p>`；`core/persistence/drafting.rs:29` | seq 28 是唯一 `spec.draft_requested`；seq 29 `run.blocker_released{source:runtime:no_spec}`。 |
| 5 PASS | 无额外命令，`host/runner.rs:1035`、`:1056` 执行发现和基线 | seq 33 是 D 唯一 `run.baseline`，`test_commands=["unknown"]`；没有 `baseline_tests` 问题。 |
| 6 PASS | `host/runner.rs:1060`、`core/persistence/drafting.rs:142` 自动派发 CTO | seq 36 `spec.draft_dispatched` 的 lease 为 writer；CTO `attempt.moved` seq 37/43/60 依次 STARTING/RUNNING/SETTLED；fixture 身份头的 attempt_id 与事件一致。 |
| 7 PASS | CTO 写 `m4.md`，枚举全部顶层 Markdown 调 `core/specindex.rs:122`，`git add docs`、`git commit` 后写 COMPLETED；收尾 `host/drafting.rs:823`、`core/persistence/drafting.rs:386` | seq 56 是唯一真实 `spec.draft_completed`，seq 58 提 `spec_approval`。提交恰含 `docs/spec/index.json`、`docs/spec/m4.md`、`docs/spec/spec.md`；index.files 包含两份 Markdown，逐文件 hash 与提交一致；事件摘要等于已提交 index 字节摘要，diff 写集全在 `docs/`。 |
| 8 PASS | `hoh -p approve --resume <D> --detach --output json --project <p>`；`core/persistence/draft_approval.rs:91`、`:107`、`:190` | seq 65 是唯一 `spec.changed{cause:approved,spec_revision:1}`，command_id 以 `/spec-approval` 结尾；D 保持 PLAN。 |
| 9 PASS | `POST /v1/commands` 的 `CancelRun{reason}`，revision 从快照读取；`core/persistence/control.rs:603` | seq 71 `run.cancelled`；D 的 Task 为 ACCEPTED、CTO Attempt 为 SETTLED；SSE 已追至取消快照水位，登记的 D fixture 进程已退出。 |
| 10 PASS | `hoh -p 'm4 load' --detach --output json --project <p>`；`core/persistence/adoption.rs:25`、`:49` | seq 75 `spec.changed{cause:adopted}`，spec_id 与第 8 步批准的修订相同；L 为 BUILD，没有 no_spec 问题。实验始终订阅一条 SSE，不在此证明 release 的三流测量。 |
| 11 PASS | Commander 从唤醒头生成 `hoh-decisions`，提交 `create_tasks` 与 `transition_run`；`core/persistence/decide.rs:582`、`:614` | seq 112/114 分别移至 DISCOVERING/SPECIFYING；seq 115 `decision.applied{kind:create_tasks}` 和唯一 seq 116 `plan.imported`；seq 143 readiness 移至 READY，seq 164 是 Commander 的 READY→RUNNING 决定 APPLIED。没有直接调度命令。 |
| 12 PASS | host 打开审查，fixture reviewer 写 COMPLETED 与 `hoh-report`；`host/runner.rs:653`、`core/verification/spec_report.rs:70`、`core/persistence/spec_review.rs:501` | seq 121 `spec_review.opened`，seq 141 是唯一 `spec_review.reported{state:CURRENT,status:PASS,reasons:[]}`，spec_id 匹配；seq 143 `readiness.passed`。Developer 启动时所有 L Task 均非 BLOCKED。 |
| 13 PASS | `host/runner.rs:1074` 的 `schedule_round`；`core/persistence/runner.rs:1276` 登记 tracking | Developer seq 166/168 为 STARTING/RUNNING；seq 172 `attempt.tracking{tracking:cgroup}`。登记 cgroup 为 host cgroup 的严格子路径；agent 与 setsid 子进程的 PID/start_time、实际 cgroup 均匹配，子进程 session id 等于自身 PID，且当时存活。 |

第 12 步的异步审查先完成，第 11 步才最终到 RUNNING，因此 `steps.jsonl` 中 12 先于 11 输出。
这反映实际因果关系，不是绕过 readiness。

## 三个开放问题的回答

**READY→RUNNING 由 Commander 决定，Runtime 执行该决定。** Runtime 的 readiness 收敛只自动做
SPECIFYING→READY（`core/persistence/readiness.rs:568`）。本轮先在 seq 117 拒绝未满足 readiness
的 READY 请求，seq 118 拒绝后续过期 revision 请求；seq 119 的
`supervisor.retrigger{reason:STALE_REVISION,own_mistake:true}` 提供真实再次唤醒。
审查通过后 seq 143 为 `readiness.passed`，下一回合读到 READY，提交新的身份头/revision，
seq 164 `decision.applied` 的 `run` 明确为 `{"from":"READY","to":"RUNNING"}`。
这里的可用唤醒来自决定拒绝后的重触发；没有宣称 `spec_review.reported` 会唤醒 Commander，
也没有人为向 Commander 发送额外输入。所有被拒决定仍保留在证据中。

**fixture 审查报告能被规格审查入口接受。** reviewer 输出自身身份的 COMPLETED TaskResult，以及
`hoh-report` 中的 `role=reviewer,status=PASS,scope=[REQ-901],findings=[]`。不是由 fixture
直接插入报告；`verification/spec_report.rs:70` 的产品构建路径绑定 revision/hash/commit 和原始证据，
`:49` 的 native export 绑定 review/attempt；打开的审查与唯一 intake 关联 spec_id，并核对原生记录、
角色与会话独立性。seq 141 的 CURRENT/PASS、空 reasons 是实证。
各新 fixture 会话使用不同 UUID，恢复回合使用产品传来的 `--resume`。D 若提前打开审查，
其 fixture 等待被 D 取消，保证实际检验的是 L 的审查 intake。

**指向 Developer 的 STEER 没有送达当前 Claude Attempt。** `setup-chain-2-artifacts/http.jsonl`
记录 202；seq 174/175 为 `input.accepted`/`input.queued`。等待 60 秒期间，没有该输入的
`input.delivered` 或 `input.applied`。随后通过产品取消 L，seq 188 `input.rejected` 明确给出
`from=QUEUED,to=REJECTED,boundary=next_attempt,reason=run_ended,attempt_id=null`。
该终态事件是项目级事件（顶层 run_id 为 null，payload 内保留 L），不能被只看顶层 L 的过滤器漏掉。

这与源码吻合：`crates/hoh-agents/src/claude.rs:193` 明确一份 prompt 写完即关闭 stdin，
没有 `mid_turn_steer`；`host/inputs.rs:130` 只向具备该能力的唯一在途 Attempt 发送；
`core/persistence/inputs/routing.rs:173`、`:188` 把本输入留到 next_attempt。
给 fixture 增加读 stdin 的线程无法改变适配器已经关闭 stdin 的产品路径。

**阻塞 DC-ADR042a-01（high，设计）：ADR-042 第 14 步对本 Claude 路径的 DELIVERED/APPLIED
要求不能成立。** 第 1–13 步不存在 SQL 绕行阻塞；第 14 步必须由后续 ADR 明确处理适配器能力与
负载输入要求，不能把 202 或 QUEUED 改称送达。本任务没有修改适配器、能力声明、AC 或 gate。
第 15 步及完整 release 测量未运行。

默认测试现在严格止于所要求的第 1–13 步，然后取消 L 并清理。第 14 步的原始失败断言保留为
`HOH_M4_SETUP_PROBE_STEER=1` 可选探测，没有把期望改成 QUEUED 来制造送达绿灯。

## 绿灯运行与绑定

`setup-green.log`：1 passed，退出 0，10.66 秒；`setup-green-artifacts/steps.jsonl` 恰有
13 项 PASS，`cleanup.jsonl` 为 PASS。此轮 D 为 `e55dc2b2-2602-4507-bc4b-6db5597ba973`，
L 为 `46c47318-27a7-49b4-ba06-ef50a3c48181`。关键序列仍为 56 draft_completed、141
CURRENT/PASS、143 readiness.passed、164 READY→RUNNING、168 Developer RUNNING、172 tracking。
该轮的原始对象也完整保存在 `setup-green-artifacts/objects/`：规范化报告含 revision/hash/commit
与 raw/native 对象引用，native export 含 review_id/attempt_id；spec_id 由打开的审查及 intake
事件绑定，并非要求 fixture 的 `hoh-report` 自己伪造这些字段。

测试与夹具提交：`03059c68`（`M4-T03: DC-ADR042a prove product setup through developer running (REQ-064)`）。
没有为这个调试测试分配 TEST id；临时用户项目内部的 `TEST-901-01` 只是规格夹具的索引映射，
其 `m4-check` 在本实验没有运行，不贡献任何产品验收记录。

`setup-evidence-check.log` 退出 0：从归档对象重新核对报告/native/raw 摘要以及
review_id、attempt_id、spec_id、revision、spec_sha256、git_commit 的跨工件绑定；
13 项步骤齐全、cleanup PASS、所有登记 PID/start_time 均已结束。

## 检查命令与诊断结果

下表的日志位于 `.hoh-dev/self-tests/m4t03/`。所有命令由 `setup-run-command.sh` 记录完整 argv，
先 source `.hoh-dev/env.sh`，使用 `setup-tmp-root.txt` 登记的任务临时父目录。
`shared` 表示实际前缀 `python3 scripts/product/m4measure shared --`；所有 `cargo test` 的
外层实际前缀为 `flock /home/ai/dev/.hoh-test-slot.lock`。`pre-pr.sh` 自己取得槽，不重复包锁。

| 命令（上述前缀适用时省写） | 退出码 / 结果 | 日志 |
| --- | --- | --- |
| `cargo test -p hoh-app --locked --test drafting --test spec_review` | 0；29 passed 基线 | `setup-baseline.log` |
| `cargo test -p hoh-app --locked --test m4_setup -- --nocapture`，最初诊断 | 101；驱动漏等拒绝事件，清理 payload 缺 reason；不计合格红灯 | `setup-red.log` |
| 同命令，错误索引复现 | 101；正确因 index 与已提交 Markdown 不一致而失败；清理 PASS | `setup-red-assertion.log` |
| 同命令，首次修正索引 | 101；1–8 通过，附加 lease-null 断言误读 API | `setup-chain-1.log` |
| 同命令，链路加 STEER 探测 | 101；1–13 通过，第 14 步未 DELIVERED | `setup-chain-2.log` |
| `HOH_M4_SETUP_PROBE_STEER=1` 加上述测试命令，提交后显式探测 | 101；1–13 通过，60 秒未送达，70.72 秒结束；清理 PASS | `setup-steer-probe.log` |
| 同命令，默认 1–13 步测试 | 0；1 passed，10.66 秒，清理 PASS | `setup-green.log` |
| `cargo fmt --all` | 0 | `setup-fmt.log` |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | `setup-clippy.log` |
| `bash scripts/check.sh --bundle` | 0；737 项，3 项按既有条件 skipped | `setup-bundle.log` |
| `bash scripts/dev/pre-pr.sh`（脚本自行取锁） | 0；bundle/static/build/workspace/fault-matrix-db/fault-matrix-selftest/deny/deployment 全部通过 | `setup-pre-pr.log` |
| `python3 .hoh-dev/self-tests/m4t03/setup-verify-evidence.py` | 0；对象摘要/身份绑定/退出检查通过 | `setup-evidence-check.log` |
| `python3 .hoh-dev/self-tests/m4t03/setup-check-cleanup.py` | 0；全部实验登记进程已退出，三个 Load 实验的 host/Attempt cgroup 均已移除 | `setup-cleanup-check.log` |

失败记录未删除；最初失败轮的精确进程清理与临时目录清理另见 `setup-red-cleanup.log`、
`setup-red-root-cleanup.log`，均退出 0。缺少产品验收记录是预期边界：这些是自测，非验收。

提交后显式探测 `setup-steer-probe-artifacts/` 再现相同的 seq 175 QUEUED 与 seq 188
REJECTED/next_attempt；第 1–13 步均通过。该目录保留规范化对象及完整清理记录，
因此可直接按最终测试源码重现 DC-ADR042a-01，而无需恢复中间版本。

最终 `pre-pr.sh` 的 workspace 在 1348 秒后退出 0，其中本 setup 测试再次通过（9.61 秒）；
数据库故障矩阵 5 项、空间耗尽自测 1 项、部署与升级检查 14 项均通过，末行前明确记录
`== pre-pr: all ok`，包装日志记录 `exit_code=0`。pre-pr 内既有部署检查的 release 构建及私有
manager 安装/升级验证，不等于本任务已证明 ADR-042 的 release 测量链；setup 证明仍限于上文的 debug 路径。

# CR-030 · M5 证据、恢复与 Pi 插件需求细化（第 4 稿，r2 增量）

ID：CR-030
状态：APPROVED r2（2026-12-16，CTO 依 CR-003 D1；r1 已于 2026-11-21 批准）；尚未应用：在 M5-T01 领取时按当时的 main 重新核对后应用并 relock
批准人：r2：CTO 依 CR-003 D1 批准（2026-12-16）。增量审查第 1–4 轮（Codex）均 FAIL，四次修订后在上限轮之后由新会话做最后一轮（Codex），仍 FAIL（high CR030R2-R-400）。按所有者 2026-11-23 的常设指示（不弹窗，执行 lead 的建议并报告）由 lead 决定：写设计修正 DC-CR030-UNKNOWN 补充 1（U8–U10）并做 fix5；修订差异审查（Codex）RESOLVED R-400..R-404，又发现 high R-450 与 medium R-451；lead 写补充 2（U11、U12）并由非 Claude 写者（agy）做 fix6；lead 核对 fix6 PASS 后批准。审查记录 `reports/reviews/M5-T01-CR-030-r2.md`；升级处理与剩余风险已报告所有者。r1：r1：CTO 依 CR-003 D1 预授权批准（2026-11-22）：设计审查第 1 轮（Claude）FAIL、第 2 轮（Grok）FAIL、第 3 轮（Claude）FAIL，同一类问题（发布验证证据的成员归属）连续三轮后由 CTO 写设计修正 DC-1，第 4 稿实现，第 4 轮（Codex，新会话，轮次上限）PASS 无发现（审查收敛规则，所有者 2026-11-21）；Q1–Q7 已采纳。批准不是应用：本 CR 在 M5-T01 领取时（M4-T04 之后）按当时的 main 与已应用的 M4 规格重新核对后应用并 relock
日期：2026-11-22（沿用所引用 CTO/所有者决定的标注日期；执行日志保留实际 UTC 时间）；r2 增量：2026-12-15
原稿输入基线：`8d9ae599d30982fd431b950dec229786cdc15379`；本次修订起点：`f0c2ff12e8264b9ad8b92c349a88869bdade8282`；工作树 `/home/ai/dev/hoh-wt/m5-spec`；分支 `prep/M5-T01-spec`（以上为 r1 的历史）。r2 输入基线：main `bc4af00b`（锁 revision 43，31 个受锁文件；70 项需求、246 条 AC、51 项 detailed、73 个任务），r1 副本由 `eccf685e` 逐字节带入；分支 `prep/M5-T01-spec-r2`
适用任务：M5-T01 准备；正式应用仍须 M4-T04 完成、领取 M5-T01、独立审查通过及 CTO 按 CR-003 D1 批准

## r2 修订（2026-12-15）

r2 是 r1 之上的增量，不改 r1 已采纳的决定（Q1–Q7、DC-1），不缩小范围、不降低门禁、不改 CONTRACT。输入是主会话的刷新清单与 CTO 裁定（Q-A..Q-G，见“CTO 决定与剩余问题”）；每一条先对照 main `bc4af00b` 的源码、契约与任务核实，再写入。除下表与各处“r2”标注指出的位置外，规范文字与 r1 相同；被改的既有 AC 是 055-01..05、056-01、056-02、057-02 与 063-04，都只在原句之后追加子句。

结果：M5 九项需求 42 条 AC（r1 为 39），REQ-029 追加 1 条，共 43 条 AC、43 个场景；M5 十一个任务（r1 为十），其中九个 implement。新增四条 AC：AC-049-05（M5-T10）、AC-029-04（M5-T11）、AC-056-06（M6-T03）、AC-057-05（M6-T02）。应用到当前 main 后为 70 项需求、60 项 detailed、280 条 AC、80 个任务。

| 刷新项 | 改了什么 | CR 位置 | 核实依据（main `bc4af00b`） |
|---|---|---|---|
| 1 | 为 r1 之后的 docs/24 条目补吸收表：2–6 节 36 条逐条一行，第 5 节 39 行按归属分组 | docs/24 逐项吸收：r2 两张表 | docs/24 的“落地时机”点名 M5-T01 的新条目是 36 条，清单记 35 条，漏了 2.6 的延伸 |
| 2 | 新 AC-049-05：教训随任务简报与审查提示同行 | REQ-049；TEST-049-05；M5-T10 | docs/24 3.4；REQ-045 的四条 AC 没有这一行为 |
| 3 | AC-057-02 加 PTY 设备前提与子例 | REQ-057；M5-T08 | docs/24 6.13 |
| 4 | 新 AC-056-06：合并发布绑定最终 SHA | REQ-056；TEST-056-06；M6-T03 | main 上 AC-056-01 的前提是“请求COMPLETED或合并发布”，r1 只承接了前半；REQ-065 摘要含“merge后重新绑定最终SHA” |
| 5 | 新 AC-057-05：HoH 自身 Web 在全新 VM 上的浏览器流程 | REQ-057；M6-T02、M6-T04、M5-T04 | docs/03 的验收归属段；`web-e2e` 的交付者是 M6-T02 |
| 6 | 新 AC-029-04 与任务 M5-T11；M3-T08 写出显式 acceptance | 任务拆分：r2 段 | docs/00、docs/06 承诺选档步骤；归属规则要求每条 AC 只有一个 implement owner |
| 7 | plugin-live 驱动绑定 ADR-045/CR-061 的身份证明、分类与环境清理 | 共同约定 9；TEST-048-01；M5-T03 | ADR-045；`scripts/product/adapter_live.py` |
| 8 | 重做 T07 接线核对，evidence_scope 补丁改到当前 schema 上 | 共同约定之后的 r2 段 | CR-038 的 `started` 约束；`check.rs`、`evidence.rs`、`traceability.py` 的当前行号 |
| 9 | M5-T01.done_when 逐项写明 CR-018/020 的承接任务 | 任务拆分 | CR-018:25、28，CR-020:15–17、24–25 |
| 10 | 子例 `test_056_02_interrupted_check` | AC-056-02 | REQ-041-01 的 30 s 指到对账**开始** |
| 11 | 所有者确认项三行 | CTO 决定：所有者确认项 | docs/08 第 2 点 |
| 12 | “严重回归”的判定 | REQ-044 决定 | ADR-027；AC-042-05；T06 先于 T02，不能依赖 T02 |
| 13 | REQ-055 的补充：五条 AC 各加子句、二十八个子例（其中三个由 fix1、六个由 fix2、一个由 fix3、七个由 fix4、两个由 fix5、两个由 fix6 增加）、两条行为 | REQ-055；共同约定 10、11 | docs/24 2.9、2.13–2.16、2.20、6.5、6.7、6.9、6.11、6.12、6.14 |
| 14 | 应用清单补行 | 批准后应用清单 | CR-045/057/058/059、CR-060、CR-042、docs/19 |
| 15 | AC-057-02 引用 REQ-005 行为第 3 条，加子例 `_attach_window` | REQ-057 | CR-062 |
| 16 | M6-T03 复用 M5-T08 的 VM 设施 | M6-T03、M5-T08 | CR-028 D10；CR-031 的 A5-3 |
| 17 | 更新过期引用，写明“M5-T02”的对应 | 基线行、A1–A6、应用清单、验证方式 | 见各处 |
| 18 | 不改：AC-050-02 留在 plugin-live | — | 裁定 Q-G |
| 19 | 不改：`deployment-vm` 只作重规划选项 | — | 裁定 Q-F |
| 20 | AC-056-01 加“Run 状态不变、`hoh -p` 不以 0 退出”与子例 `_refusal_leaves_run` | REQ-056 | REQ-004 的退出码表 |
| 21 | AC-063-04 的维护动作经 `POST /v1/commands` | REQ-063 决定 | `contracts/openapi.json` 的 submitCommand |
| 22 | VM 镜像与工具条目写入 `.hoh-dev/environment.json` | M5-T08 | 该文件现在没有 VM 条目 |
| 补-1 | 门禁读取 ADR-042 的包装器记录（清单未列） | AC-056-01；M5-T07 | ADR-042“移交事项”点名由 M5 规格 CR 承接 |
| 补-2 | 已移动项目的采用与对账事件标识（清单未列） | AC-063-04；M5-T05 | ADR-042 的 R3B-002、R23-002 记给 REQ-063；`reconcile.rs` 的事件 id 只含 host_epoch |
| R-100（critical） | 低空间窗口只取消 PASS 与合规 DEGRADED 的满足资格；FAIL、INVALID 的优先级、历史与 regression Issue 不变；窗口记在 `execution.json` 的 `disk_space`，增量与发布读取者读同一字段；新增子例 `_low_space_fail_then_pass`、`_low_space_invalid`，扩充 `_low_space_window` 与 `test_056_01_low_space` | 共同约定 11；`execution.schema` 补丁段与 ADR-027 修订载体；AC-055-01、REQ-055 失败模式与决定；TEST-055-01、TEST-056-01；M5-T02、M5-T07；应用清单 | docs/24:451；ADR-027:81–95；`verification.rs` `conclude`:986（否决、FAIL 先于 PASS）；`traceability.py` `conclude`:466、`report`:497（只读执行记录，不读事件库）；`execution.schema.json` 的 `additionalProperties:false` |
| R-101（high） | 会话格式与 schema 不变；身份证明写进按 Attempt、原生会话与摘要绑定的单独判定工件；Rust 采样判定、Python 汇总；真实 Pi 只接受 E2-kernel 或 E2-gate-record；E-live 保留 `PI_CODING_AGENT_DIR` | 共同约定 9；REQ-048 行为；TEST-048-01；M5-T03；应用清单 ADR-045 行 | `live-session.schema.json:6、17–33`；`release_gate.py:188–194`；ADR-045 决定 5（:173）；`observe.rs:843–897、1089–1094`；CR-061:23、30；`adapter_live.py:60–63、133–135`；ADR-045:134（E-live 保留用户的 `PI_CODING_AGENT_DIR`） |
| R-102（high） | AC-056-06 正例分别核对 git_commit=F、git_tree=F^{tree}、candidate_id=identity(冻结 F 的清单)，经同一发布事务关联 manifest、releases 行与 Run 结果；`run.result` 不加字段；同 tree 不同提交仍须重验 | AC-056-06、REQ-056 行为；TEST-056-06 | `candidate.schema.json:10–21`；`verification.rs` `identity`:138；`001_initial.sql` 的 candidates、releases；`protocol.schema.json` RunResult 的 `additionalProperties:false` |
| R-103（high） | 更正前提：M4 没有产品在线备份；M5-T05 交付在线备份、引用闭包与恢复，可复用的技术与校验逐项列名 | A2；REQ-063 行为 1；M5-T05；AC-063-01..04 的闭包行 | CR-042:25、67、80、128；ADR-042:865–867；`fixture_verify.py` `clones_step`:493；`sqlite-helper/src/main.rs` `backup`:587；`hoh-core/Cargo.toml:15` |
| R-104（high） | 新子例 `_wrapper_final_exit`：清理证明、释放、身份与摘要都正确而最终退出非零或 SKIPPED，两个判定器都拒绝；exec_id 与摘要不符分成两行；写明五项接受条件与预期摘要的来源 | AC-056-01、REQ-056 决定；TEST-056-01；M5-T07；应用清单补-1 行 | `wrapper.py:269–272、587–611`（`bc4af00b`）；`test_m4measure.py:571、959、1504–1510`；ADR-042:1307–1314、2425–2428；`collect.py:230` |
| R-105（medium） | 两种待收取读取者分成两行：扁平索引 `pending_candidates` 与按证据路径收取的 `pending`，各写当前事实与所需改动 | 共同约定之后的 r2 接线表；M5-T07；应用清单 check.rs 行 | `check.rs:1296–1314`、`1788–1853`；`runner.rs:628、996`；`control.rs:663` |
| R-106（medium） | M3-T08、M6-T02、M6-T03 的 done_when 首句改为“本任务 acceptance 所列的AC”；“不改后续任务”改为只说 M6-T01 的前置依赖不变；M3-T08 保持 done | 任务拆分首段；M5 之外的契约改动；三个任务对象 | docs/08:5 |
| R-107（medium） | vA、vB 为两个可区分的冻结包，安装、升级、回滚后 Web 与 CLI 各自等于预期的 vA、vB、vA；新增反例 `test_057_05_no_effect` | AC-057-05、REQ-057 失败模式；TEST-057-05；M6-T02 | 原文只比较两侧彼此相等，升级无效时三次对照仍相等 |
| R-108（medium） | 授权的 -p 把档写到磁盘，本 Run 按记录的选择实例化，重开后保持；并发修改须重读并再次确认；新增子例 `_reopen_keeps`、`_concurrent_change` | AC-029-04、REQ-029 行为与失败模式；TEST-029-04；M5-T11 | `persistence/drafting.rs:341–354`（只读启动快照）；`config/ui_save.rs`（CAS 只写 ui 键） |
| R-109（low） | Then 写明任务简报、Reviewer、QA 三份文本；预算不足时省略教训并留记录的例外保留 | AC-049-05 | TEST-049-05 的 `_brief_and_review_carry` 与 `_not_authority` |
| R-110（medium） | 统一运行入口与采信前检索各得一个可观察子例：`test_055_03_single_run_entry`、`test_049_05_wrapper_lookup`，不移交教训 CR | AC-055-03、AC-049-05、REQ-049 行为；TEST-055-03、TEST-049-05；M5-T02、M5-T10；docs/24 表 6.8 行 | docs/24:479–482；`check.rs:786–833`；`hoh-agents/src/process.rs:427、498` |
| R-150（high） | `LOW_SPACE` 加入各层共用的唯一无结论集合；ADR-028、ADR-029 列入修订载体与 M5-T02；五种历史在逐 TEST、检查级、轮次关闭、发布四层的结果列表固定；新增子例 `_low_space_no_test_rows`、`_low_space_degraded`、`test_056_01_low_space_history`，原有三个低空间子例补检查级与轮次断言 | 共同约定 11；ADR-028/029 修订载体；AC-055-01、AC-056-01；TEST-055-01、TEST-056-01；M5-T02；应用清单 | `acceptance.rs:199–206、232–241`；`closing.rs:1059–1061、1105`；ADR-028:234；ADR-029:108 |
| R-151（high） | 待收取记录先于对象写入，至多 256 KiB，不经保留空间预检；封存被拒为 `seal_deferred`，未了结时轮次等待、V 不能提交、该检查不重跑；空间恢复后以原身份收取一次；连待收取记录也写不进去为 `evidence_unwritable`，验收 BLOCKED；空间不足的补收失败不使候选置 STALE；新增子例 `_seal_deferred`、`_seal_deferred_tampered`、`_evidence_unwritable`、`test_056_02_seal_deferred` | 共同约定 11；r2 接线表的 `pending_candidates` 行；ADR-027、ADR-028 修订载体；AC-055-01、AC-056-02、REQ-055 失败模式与决定；TEST-055-01、TEST-056-02；M5-T02、M5-T07；应用清单 | `check.rs:1015–1063、1079–1082、1821`；`space.rs:102–123`；CR-028:247；ADR-027:165；ADR-028:133、219、222、286 |
| R-154（medium） | 阈值须在 16–1024 MiB 之内并等于该次执行的生效阈值；产品驱动在启动命令前写启动事实，`tools/run_check.py` 用固定 32 MiB；越界或不符为 `RECORD_INVALID`；新增子例 `_low_space_threshold`，`test_056_01_low_space` 加两行 | 共同约定 11；`disk_space` 的 schema 补丁段；AC-055-01、AC-056-01；TEST-055-01、TEST-056-01；M5-T02、M5-T07 | `contracts/requirements.json:1284`；`config.rs:1421–1425`；`host/mod.rs:198`（阈值取自宿主启动时的配置） |
| R-152（high） | 候选包 vB 保留全新安装加一次用户操作，并在两个 OS 的升级序列中于 vB 阶段另提交一次独立操作；每次操作都核对宿主恰好接受这一次与结果状态；vA→vB→vA 的身份断言与“没有生效”反例不变；新增子例 `_candidate_install`、`_candidate_write_lost` | AC-057-05、REQ-057 失败模式；TEST-057-05；M6-T02；AC-057-05 的闭包行 | 修复前唯一的用户操作在 vA 上提交；`65d5541e` 的 AC-057-05 以候选包全新安装并操作 |
| R-153（medium） | 交互与 -p 各两种冲突（改档、只改其它键）逐行核对本 Run 的选择与来源、`templates.instantiated`、实际文档集、磁盘与重开；`_concurrent_change` 扩为四行并断言总行数 | AC-029-04、REQ-029 失败模式；TEST-029-04；M5-T11 | `persistence/drafting.rs:341–354`（选择取自启动快照，可与磁盘不一致） |
| R-155（medium） | 结果行中的判定工件引用放在最前并断言不被截断；工件列入对应 AC 的 `raw_evidence`；收取与发布时都复核路径与 sha256；`_live_closure_identity` 增加截断与汇总后篡改反例，新增子例 `test_056_01_identity_artifact` | 共同约定 9；REQ-048 行为；AC-056-01；TEST-048-01、TEST-056-01；M5-T03、M5-T07；应用清单 ADR-045 行 | `adapter_live.py:700–702`；`release_gate.py:107–118、224–234` |
| R-156（low） | 受锁门禁的改动逐文件列出并写明交付任务；三个文件的补丁在实施时以新的已批准 CR 重锁；应用清单补 `tools/run_check.py` 一行 | 批准后应用清单与其后的汇总表；ADR-027 修订载体；M5-T02、M5-T07 | `tools/baseline.py:20–31`；`contracts/baseline-lock.json` 的 files |
| R-200（high） | 结果写不进去（`evidence_unwritable`）的执行在同一候选上永不解除：腾出空间不结束阻塞，同一候选上这项检查的 PASS 不满足门禁，换 V 也一样；出口只有新的冻结候选，或由已封存且摘要相符的工件恢复原结果；候选按现有的 `evidence_unrecoverable` 处置（fix3 在这里还以结束标记分出可重跑的执行，fix4 已撤销，见 R-300）；`tools/run_check.py` 也写启动事实，`traceability.py` 才认得出它丢失的结果；新增子例 `_evidence_unwritable_rerun`，`_evidence_unwritable` 与 `test_056_02_seal_deferred` 补断言 | 共同约定 11；ADR-027、ADR-028 修订载体；AC-055-01、AC-056-02、REQ-055 失败模式与决定；TEST-055-01、TEST-056-02；M5-T02、M5-T07；应用清单与受锁门禁汇总表 | ADR-028:219、222、250（永久失败第一次即判定；重新冻结要求新提交）；`closing.rs:2002–2101`；`candidates.rs:162`；`traceability.py` `find`:236（只认 `execution.json`）；`tools/run_check.py:86` |
| R-201（low） | 阈值越界、不等于生效阈值或无从核对时，只拒绝该记录（`RECORD_INVALID`），候选保持原状态，不引用 ADR-027 规则 1；拒绝不抹掉记录里明确的 FAIL 行；`_low_space_threshold` 补候选状态与重跑断言，加一行含 FAIL 行的对照 | 共同约定 11；`disk_space` 的 schema 补丁段；ADR-027 修订载体；AC-055-01、REQ-055 决定；TEST-055-01；M5-T02 | ADR-027:39（规则 1 的效果是否决）、`:156`（决定 5：否决使候选置 INVALID） |
| R-300（high） | 有启动事实而没有留下结果的执行一律为 `RESULT_UNKNOWN`，处理与 `evidence_unwritable` 相同；撤销 fix3 由“标记仍为运行中”推出可重跑的规则，结束标记只作诊断；唯一的重跑证据是重启后的对账看到该执行的 systemd scope 以记录的 InvocationID 仍活动、命令主进程仍在其中，先写下 INTERRUPTED 事实，再停止它；新增子例 `_result_unknown_after_exit`、`_result_unknown_marker`、`_interrupted_unit`、`_interrupted_unproven`、`_interrupted_unwritable`、`_check_unit`、`test_056_02_interrupted_unit_gone`，`_evidence_unwritable_rerun` 与 `test_056_02_interrupted_check` 改写对照组与前提 | 共同约定 11（第 5、6 项与“唯一的重跑证据”）；ADR-027、ADR-028 修订载体；AC-055-01、AC-056-02、REQ-055 与 REQ-056 失败模式和决定；TEST-055-01、TEST-056-02；M5-T02；应用清单与受锁门禁汇总表 | `check.rs:865–882`（取得退出码）与 `:1079–1082`（第一次持久写入）之间没有任何记录；`tools/run_check.py:66–86` 同样；`process.rs:524`（输出经宿主的管道）；第 4 轮的协议实验 `marker_probe.log`；本机 systemd 259 的 user scope 实测：启动者被 SIGKILL 后 scope 仍活动，同名重建换 InvocationID，命令已以 1 退出而留有子进程时 scope 仍活动 |
| R-301（high） | 每个候选一本只追加、逐行链接摘要的执行账本，两个驱动在命令启动前写启动行，写不进去就不启动，之后追加终态行；产品的 V 提交与 `tools/release_gate.py --manifest` 都读完整本账本，清单没有列出的丢失结果同样拒绝；发布清单记下账本的 head；新增子例 `_ledger_append`、`test_056_01_unlisted_lost_result`、`test_056_01_ledger_chain` | 共同约定 11（“执行账本”）；ADR-027 修订载体；AC-055-01、AC-056-01、REQ-056 失败模式与决定；TEST-055-01、TEST-056-01；M5-T02、M5-T07；应用清单与受锁门禁汇总表 | ADR-027:106（发布清单之外的成员，门禁不看）；`tools/release_gate.py:150–156`（每项检查只核对清单列出的一份执行）；`tools/run_check.py:45–46`（同一候选可另选证据目录）；`tools/candidate.py:19–32`；`contracts/release.schema.json`（封闭对象，没有账本字段） |
| R-302（medium） | 写明恢复原结果的出口目前两个驱动都没有启用，以及启用之前必须通过的正向子例；账本里的 `recovered` 行在启用之前不被承认，`test_056_01_ledger_chain` 有一行断言它被拒绝 | 共同约定 11 第 5 项；AC-055-01、REQ-055 失败模式；TEST-056-01；M5-T02 | 产品驱动先写待收取记录再写对象，`tools/run_check.py` 没有封存阶段；二者都不在命令结束时持久记下封存产物的摘要 |
| R-400（high） | 执行账本按字节只追加：撤销 fix4 让下一个追加者去掉残缺末行的规则，只有写者能在同一进程内、仍持锁时撤销自己刚失败的追加；别人发现的残行、不能解析或接不上前一行的行一律为 `ledger_broken`，整个候选 BLOCKED，在同一候选上永不解除，写者拒绝追加，命令不启动；恢复备份也不覆盖现场的账本；新增子例 `test_055_01_ledger_broken_tail`、`test_056_01_ledger_broken_tail`，`_ledger_append`、`_ledger_chain` 改写断言 | 共同约定 11（“执行账本”第 1–3、6、7 项）；ADR-027、ADR-028 修订载体；AC-055-01、AC-056-01、REQ-055 与 REQ-056 失败模式和决定；TEST-055-01、TEST-056-01；M5-T02、M5-T07；应用清单与受锁门禁汇总表 | 第 5 轮的字节模型 `ledger_model.log`：先清理再追加所得的账本，与从未丢失结果的账本逐字节相同；`tools/run_check.py:66–86`（取得退出码到唯一一次收尾写入之间没有记录）；`contracts/release-policy.json:55–56、87–88`（build 为 required） |
| R-401（medium） | INTERRUPTED 事实暂时写不进去的执行处于等待再次对账的状态：照样阻断，但不写终态；之后成为 INTERRUPTED（主进程仍在运行时写成）或 RESULT_UNKNOWN（命令先结束、unit 已不在或其它条件不成立）；新增子例 `test_056_02_pending_then_interrupted`、`test_056_02_pending_then_unknown`，`_interrupted_unwritable` 增加一行并补断言 | 共同约定 11 第 5 项与“唯一的重跑证据”第 2、5 项；ADR-028 修订载体；AC-055-01、AC-056-02、REQ-055 与 REQ-056 失败模式；TEST-055-01、TEST-056-02；M5-T02、M5-T07 | fix4 的 AC-056-02 把“没有写成”直接归入 RESULT_UNKNOWN，而共同约定写明之后再试；每次执行至多一条终态，写早了就不能再取证 |
| R-402（medium） | 判定不区分是哪个驱动丢失了结果：`tools/run_check.py` 丢失的结果同样阻断产品读取者与两道发布门禁，产品驱动随后的 PASS 补不上；产品的对账只为自己驱动的执行写终态；工具的记录不充当产品的独立验收证据；新增子例 `test_055_01_cross_driver_lost_result`、`test_056_01_cross_driver_lost_result` | 共同约定 11（“执行账本”第 5–7 项）；AC-055-01、AC-056-01；TEST-055-01、TEST-056-01；M5-T02、M5-T07 | `tools/run_check.py:80`（producer_attempt_id 就是它自己的 record_id）；`persistence/evidence.rs:115–133`（没有该生产者即拒绝入库，PRODUCER_MISSING） |
| R-403（low） | 规格批准来源的出处由 REQ-026 更正为 CR-026 与 REQ-008 的 AC-008-05；403 与 `attempt_cgroup` 的断言不变 | ADR-028 等修订载体的最后一项；TEST-055-01 的 `_check_unit`（未改） | `contracts/requirements.json:508、521、531、577–585`；REQ-026 是 Pi 原生接口 |
| R-404（low） | 受锁门禁汇总表补齐需求与场景两个契约：引用需求对象与场景对象的主表，单列 M5-T02 对 REQ-043 那句决定的重锁 | 批准后应用清单后的汇总表及其说明；M5-T02 | `contracts/baseline-lock.json` 的 files；`contracts/requirements.json` 的 REQ-043 决定 |
| R-450（high） | 账本的字节与它绑定的记录决定判定，驱动的退出报告不决定判定（DC-CR030-UNKNOWN 补充 2，U11）：写 `recorded` 终态行之前，执行记录须先已持久落盘；完整、可解析、接链且摘要与可读执行记录相符的 `recorded` 行就是该执行的终态，不论写者 `fsync` 报了什么（完整 `interrupted` 行同理，重跑仍须等到 unit 停止）；写者不能确认落盘时以诊断原因 `ledger_unconfirmed` 非零退出、绝不报 `evidence_unwritable` 也不承诺阻断，撤销 fix5 第 1 项中令终态追加失败报 `evidence_unwritable` 的说法；`evidence_unwritable` 仅限结果本身写不进去的情形；未同步的终态行若随后因崩溃消失，则按无终态阻断；按审查者四行表加崩溃丢行新增子例 `test_055_01_terminal_unconfirmed`、`test_056_01_terminal_unconfirmed`，同步更新 `_ledger_append`、`_interrupted_unwritable` 与 `test_056_02_pending_then_interrupted` | 修订表 70；共同约定 11（“执行账本”第 2、5–7 项与“唯一的重跑证据”第 2 项）；ADR-027、ADR-028 修订载体；AC-055-01、AC-056-01、AC-056-02、REQ-055 与 REQ-056 失败模式和决定；TEST-055-01、TEST-056-01、TEST-056-02；M5-T02、M5-T07；应用清单与受锁门禁汇总表 | 第 6 轮的字节模型 `terminal_probe.log`（正常追加与完整写入后 `fsync` 和撤销双失败产生逐字节相同的账本，sha256 `393890b7…`）；`tools/common.py:26–39`（`atomic_json` 先 fsync 文件与父目录）；`tools/run_check.py:66–89`；`tools/release_gate.py:150–205`；`scripts/product/traceability.py:236–261、412–538`；`crates/hoh-core/src/persistence/evidence.rs:97–316` |
| R-451（medium） | 每种断链形状都有两个驱动直接尝试追加的写者拒绝断言（U12），不止缺换行：对末行换行完整但中间行 JSON 无法解析、中间行摘要接不上前一行两种输入，分别让产品驱动与 `tools/run_check.py` 尝试追加，断言 `ledger_broken`、命令未启动、账本字节不变，并复核两个读取者与两道门禁；新增子例 `test_055_01_ledger_broken_middle`、`test_056_01_ledger_broken_middle` | 修订表 71；共同约定 11（“执行账本”第 3 项）；AC-055-01、AC-056-01、REQ-055 与 REQ-056 失败模式和决定；TEST-055-01、TEST-056-01；M5-T02、M5-T07；受锁门禁汇总表 | 第 6 轮的变异对照 `writer_coverage.log`（仅检查末尾换行的写者变体在两种中间行损坏输入上仍允许追加） |

R-100..R-110 是 r2 独立增量审查第 1 轮（Codex，2026-12-15，FAIL：1 critical、4 high、5 medium、1 low）的发现 CR030R2-R-100..110，逐条在 main 上核实后由 fix1 修正。R-150..R-156 是第 2 轮（Codex，2026-12-15，只审 fix1 的 diff，FAIL：3 high、3 medium、1 low）的发现，由 fix2 修正；其中 R-150、R-151、R-154 与 R-100 同属“低空间窗口的可靠性”一类，先由主会话写出设计修正 DC-LOWSPACE，再按它修改。R-200、R-201 是第 3 轮（Grok，2026-12-15，只审 fix2 的 diff，FAIL：1 high、1 low）的发现，由 fix3 按主会话的裁定修正。R-300..R-302 是第 4 轮（Codex，2026-12-15，只审 fix3 的 diff，FAIL：2 high、1 medium）的发现；第 4 轮是上限，所以先由主会话写出根因设计修正 DC-CR030-UNKNOWN，再由 fix4 按它修改。R-400..R-404 是第 5 轮（最终复核，Codex，2026-12-15，只审 fix4 的 diff，FAIL：1 high、2 medium、2 low）的发现；R-400 与 R-300、R-301 同类，都是丢失的结果因为能证明它的事实被移走或没有被读到而看不见，所以主会话给 DC-CR030-UNKNOWN 加了补充 1（U8–U10），再由 fix5 按它修改。R-450、R-451 是第 6 轮（fix5 修复差异复核，Codex，2026-12-15，只审 `36089585..db52be82` 的 diff，FAIL：1 high、1 medium；R-400..R-404 均判为已闭合）的发现；R-450 源于 fix5 第 1 项对不能持久化的写者失败报告承诺了门禁阻断，主会话依所有者 2026-11-23 常设指示给 DC-CR030-UNKNOWN 加补充 2（U11–U12），由非 Claude 写者按它做 fix6，之后由主会话核对并按 CR-003 D1 批准、上报所有者，不再自动开启新一轮复审。前面各行与正文在同一处冲突时，以最后一次修正的文字为准。

与刷新清单或裁定文字不同的地方：

1. AC-049-05 归 M5-T10，不归 M5-T09：T09 已有 8 条 AC，再加即违反 docs/08 的上限。
2. 表与矩阵的规模不写进 check-plan：`check-plan.schema.json` 不接受新字段。规模改写在驱动的必需子例清单里，由总数断言守住。
3. 中断发布检查的 30 s 上限是“kill 到对账开始”，不是到对账完成（AC-041-01）。
4. ADR-045 的子例放在 TEST-048-01，不放 REQ-051：REQ-051 的五个场景都是 product 检查，没有真实会话。
5. AC-029-04 中，空授权表的 `-p` 沿用缺省 full 起草，不是“无授权即不起草”：AC-029-03 已锁定前者。交互 Run 未确认时不起草，与裁定一致。
6. M5-T04 有两行 NOT_RUN（AC-057-05 与 AC-056-06），不是一行：裁定 Q-B 写“唯一一行”，而 Q-C 又把 AC-056-06 交给 M6-T03。两行都写明 owner，除此之外不允许。
7. CR-031 已把 REQ-065 交给它的 M6-T06。当前 main 上还没有该任务，所以 AC-056-06 先归 M6-T03，由 M6-T01 随 REQ-065 一起移动。
8. M6-T02 与 M6-T03 在 M6-T01 之前分别列 5 项与 3 项需求，超过每任务 2 项。它们是尚未细化的占位拆分（main 上 M6-T02 已有 4 项），docs/08 的上限由 M6-T01 拆分时落实；M5 的九个 implement 任务都在上限之内。

## 背景与授权边界

本稿只提交这份 CR，不改真实工作树的受锁文件、产品源码、检查计划、任务板或全局 PROGRESS，不 relock、不运行 live Agent、不推送。下文是可机械应用的提案，43 条新细化 AC（r1 为 39 条）的产品行为均未在本次实现。输入没有 Runtime 身份头或 TaskResult 输出文件；文档诊断证据按本轮委派保存在主仓库指定目录，不虚构 run_id/attempt_id/role_epoch/candidate_id 或 TaskResult。唯一写权限由委派载荷授予，起始工作区干净。

九项需求现在均为 M5/P1/outline，每项一条占位 AC。保留每个对象的 id、category、priority、milestone、title、required_release、release_class、release_targets、summary，保留全部旧 AC/TEST 标识及其行为范围；新增 behavior/failure_modes/decisions/doc_refs 和可判定场景。只有 REQ-048/049/050 仍为 degradable，其余 required；全部仍含 v1。既有70项需求、14项检查、72h/20轮、三Agent、Web、Pi插件、独立QA/Review和证据规则均不降低。细化是否符合 D1 由 CTO 与独立审查判定；发现需要改 CONTRACT 架构或删范围时停止对应应用并升级，草案不能替代决定。 r2 另给已为 detailed 的 REQ-029（M3）追加一条 AC，原有三条与其任务的完成状态不变。

依据为 CONTRACT（含 CR-001）、goal、CLAUDE、docs/02、06、07 §6、10、19、21、24、CR-026/018/020/024、ADR-007/009/016/018/021/027/028/029/031/032、当前 requirements/scenarios/development-tasks/check-plan/release-policy。CR-026 提供对象/场景/逐AC依赖闭包格式。本稿读取它的“所有者已定的事项”“应用时的更正”，不以旧记忆替代当前契约。

### 已有决定，不重新询问

- CONTRACT 的 Rust 单体、原生 Agent、单写者、冻结候选、CLI 面、TUI/Web、插件职责不变。Pi Commander 按 CR-024 禁扩展，插件只在其它 Pi 职位加载。
- CR-026 O1–O6/C22：只有用户批准产品规格；无人值守仅用已授权默认，方向/范围/非目标不能假设；用户未提交改动先阻塞、发现不自动构建；Markdown 为语义权威；Skill不写原生用户目录；任何规格修订令全部旧验收失效，新候选重验；首规格起草受既有 spec_draft 规则约束。
- CLAUDE/docs/19 的所有者审查收敛决定、只追加已推送历史与隔离VM非root规则仍适用。本任务明确不push。
- CR-028 的已绑定 CTO 指令作为 M4 前提：单check owner/verify无acceptance、真实进度而非todo计数、公开流、证据对象引用保护、低空间明确失败、脱离不取消、真实终端/容量测量不降门槛；不重新讨论终端键位或宽度方案。

### 未应用或尚未实施规格的假设（应用时逐项重核）

| ID | 精确输入与假设 | M5 消费方 / 重核条件 |
|---|---|---|
| A1 | （r2）CR-028 已应用于 main；M4-T04 仍是最终 verify，直接依赖 T02、T03 与 T05..T12（含 T09 和 verify 类的 T12）；M4 在 M5 前落地 | 全部任务通过 M5-T01→M4-T04 取得前置；应用时重新读取实际 main 的 CR、任务图、实现/验收，不凭本表宣称能力已存在 |
| A2 | （r2：以下能力的规格见 main 的 CR-028 与任务表；应用时按各任务的完成记录核对，不以 prep 分支为据）CR-028 M4-T03 提供不可变对象、证据引用/GC保护、低空间及查询；T09 提供公开流/活动身份，T08 提供设置 CAS/原子写，T02/T06 提供Workspace/Focus/真实进度；（fix1，R-103）M4 没有交付产品的在线备份：CR-042 把 CR-028 的“产品一致性备份克隆”换成了测量 helper `m4-sqlite`（`scripts/product/m4measure/sqlite-helper`），它以 `immutable=1` 打开静止副本、不打开 WAL，`hoh-core` 的 rusqlite 也没有启用 `backup` 特性 | T05交付产品在线备份、引用闭包、备份pin与恢复，只复用 REQ-063 行为第 1 条列出的技术与校验，T06恢复，T03插件设置，T10映射，T08真实PTY；若实际接口/保护边界不同先修AC/ADR再审 |
| A3 | （r2）main 已有迁移 001–006（CR-026 的 002，M4 的 003–006）；M4 完成前还可能增加 | backup/migration测试选应用时实际最新迁移及真实旧binary，不固化猜测的后续编号；检查全量Rust契约测试 |
| A4 | CR-026规范已应用；M3-T02/06/09/04/07/10/08行为通过M3-T05提供，不能借已APPROVED文字当产品PASS | STEER投递、规格失效、追踪、停滞、四层Prompt均在依赖闭包；M3A-01/02在本稿补齐 |
| A5 | M6/CR-031与M7/CR-032已由CTO批准、尚未应用（r2 复核：两者仍在各自的 prep 分支，写于 M3/M4 落地之前，应用前由 M6-T01/M7-T01 刷新；CR-031 把 REQ-065 归 M6-T06、把 M6-T02 拆成两个任务）（本轮重核各分支状态行及CTO来源）；M6负责HoH自身Web GUI与Git/文档，M7负责v1检查profile切换及真实soak/最终发布；本稿不假设它们提前实现；所有者2026-11-22已批准CR-031 C1（静态外壳无token、Host/Origin校验、每个/v1有token且不进日志/Referer），不再视为待定/阻塞 | REQ-057采用Q1目标项目解释；REQ-056用product判定器测试，最终HoH验收仍M7。任何后续CR改此分工，须重核M5依赖，无先签后补 |
| A6 | M6/M7规格必须把本文件当前DRAFT作为未批准输入（r2 批准前同样如此；r1 内容已批准）；本M5稿不反向依赖尚未应用的M6/M7规格。config/plugins.json的版本是本仓库锁定值，并非“上游最新/兼容”结论 | 后续草案记录本稿commit/hash；应用时重新对照M5最终AC/task/检查owner。插件接口及hook须实现时读取精确安装版本并真实验证，不能以草案或本次离线检查证明 |

（r2）CR-028 的已应用版本是 main 的 `docs/cr/CR-028-m4-detailed-spec.md`，`bc4af00b` 上的 sha256 为 `47fabcc0f7232441547c9f935241f5ba0cc799cf84bd3d3790987ce5044cea7f`；本段其余文字是 r1 的来源记录。

CR-028 来源分支 HEAD：`dde5109f43a2081b5d5e5c507b91a14b12c62143`；所读文件 sha256：`e442f111eb14227ba2fc5496dafe812e8eca1ee070b3ee7208f9c3ca560e1800`。本次机械应用以输入基线独立模拟 M5，未声称把 CR-028 的所有需求/OpenAPI/SQL先行实施；另有仅任务图的 A1 闭包探针，结果见验证方式。最终 M4+M5 合并应用仍须完整重验。

## docs/24 逐项吸收与范围

| 条目 | 本稿处置 | AC / 责任 |
|---|---|---|
| 1.1 机器完成标准 | 中间里程碑、模型claim、v0.1不能冒充完整发布 | 056-01/02/05 |
| 1.2 恢复点与外部阻塞 | 活动工作、精确身份、预算、下一动作、唤醒条件并按实时状态对账 | 044-02/03；原REQ-042等待/额度规则不改 |
| 1.3 完成通知丢失 | M3的no_progress仍保留；恢复清单核对真实活动，不靠摘要或pgrep模式循环 | 044-03；不另造全局循环 |
| 2.1 角色分离/只读审查 | 候选外缓存、证据根、前后hash、污染否决 | 055-03、056-02 |
| 2.2 互补审查 | 不相交编号、来源保留、冲突按复现证据 | 055-04、056-04 |
| 2.3 收敛（CR-026 M3A-01） | 连续两轮同类复发即设计修正，不依赖净进展；四轮/第五轮上限与low包，不豁免AC | 055-04，M5-T02；发布继续严格056-01 |
| 2.4 provider失败分类 | provider_content_filter显式诊断，非能力不足；缺认证/额度/503沿用REQ-020/027/042 | 051-04；不修改底座适配器协议或自动切换额度耗尽者 |
| 2.5 消息交叉 | M2去重/回执与M4未确认指令已负责，M5补代码目标而不复制全局队列 | 044-04/05 |
| 2.6 资源归属 | 只删登记精确路径/只停带启动身份进程 | 055-03、051-03、049-03 |
| 2.7 版本绑定（CR-026 M3A-02） | 入队固定code_target，HCP携带，过期拒收及重启不重绑 | 044-04/05，M5-T06 |
| 3.1 持久委派说明 | M3 Prompt持久引用已有范围；恢复清单补候选与下一动作 | 044-03，不改REQ-045 |
| 3.2 结构化结论 | 沿用受锁报告与原生会话验证，不从聊天猜PASS | 056-01/02 |
| 3.3 压缩摘要会过期 | Runtime/Git核对后继续，重复事件幂等 | 048-02 |
| 4.1 分类记忆与时效 | source/project/confidence/validity/时间/分类；撤回活动召回，不删证据 | 049-01/02/04 |
| 4.2 进度与任务板 | 局部todo不造全局领取与accepted；映射活动、候选、证据、下一动作 | 050-01/02/03 |
| 5 临时盘/低空间、systemd环境 | M4 REQ-064与REQ-006已有范围；M5副本在项目盘，备份/安装也测低空间 | 063-03、051-03、057-03；不重写doctor全范围 |
| 5 Python跨版本 | 回归矩阵及路径边界，不用单机结果盖过矩阵失败 | 055-02 |
| 5 打包旧binary、Git强推 | 原REQ-069/M7与REQ-065/M6保留；M5校验发布物/构建hash但不抢交付实现 | 056-05、057-01；A5 |
| 5 信号与内外证据串扰 | 默认信号与检查变量隔离、按归属清理 | 055-03 |
| 5 schema与Rust枚举漏测 | 正式应用跑完整cargo test --workspace --locked，并核对应源码；本次仅文档；T07的scope字段同步schema/源码及完整回归 | M5-T01 done_when与应用清单 |

### r2：r1 之后新增的 docs/24 条目

归属三类（裁定 Q-A）：改变 M5 任务自身行为的，落到本 CR 的 AC、子例或 done_when；对应 M6/M7 需求的，由 CR-031（M6-T01 刷新）或 CR-032（M7-T01 刷新）吸收；对应已完成的 M2–M4 需求的，进入 M5-T01 落地时另提的**教训 CR**（编号届时分配，逐条写明 AC 与 owner 任务，先例 M2-T20；因为给已完成需求加 AC，由所有者批准）。一条可以有多个归属，没有一条被丢弃。

| docs/24 条目 | 本 CR（M5） | CR-031 / CR-032 | 教训 CR 的目标需求 |
|---|---|---|---|
| 1.4 汇报截止由监督者触发 | — | — | REQ-021、040、041、042 |
| 2.6 延伸：特权实验与 PID 身份 | AC-055-03（宿主视图核对、拒绝 pid≤1） | — | REQ-036、043、045、054 |
| 2.8 场景测试挡不住同类复发 | AC-055-04（两轮即设计修正，唯一出口加守卫） | — | REQ-021、040、054 |
| 2.8 延伸：生命周期边界 | 同上 | — | REQ-021、054、064 |
| 2.9 开发者放宽断言 | TEST-055-04 `_relaxed_assertion` | — | REQ-052、054 |
| 2.10 说明文字泄漏进产品代码 | — | CR-032：REQ-069 | REQ-045 |
| 2.11 简报自相矛盾 | — | — | REQ-045、054 |
| 2.12 已发布编号不改写 | — | — | REQ-045、054 |
| 2.13 实验变成先红测试 | REQ-055 行为；共同约定 10 | — | REQ-054 |
| 2.14 处理者清单挡不住同类 | REQ-055 行为；AC-055-04 | — | REQ-054 |
| 2.15 派生量的第二本账 | REQ-055 行为（单一来源、逐行等价） | — | REQ-045、054 |
| 2.16 表驱动停在第一行红 | TEST-055-02 `_table_reports_all_rows` | — | REQ-054 |
| 2.17 位置清单是变相文本守卫 | TEST-055-04 `_guard_required` | — | REQ-021、054、064 |
| 2.18 决定性收尾进原语、单一账本 | — | — | REQ-021、036、041、064 |
| 2.19 保留设计证明补丁 | — | — | REQ-033、052、054 |
| 2.20 夹具由生产者构造 | REQ-055 行为 | — | REQ-045、053 |
| 2.21 同一状态的单一派生 | REQ-055 行为（与 2.15 同一条） | — | REQ-013、021 |
| 2.22 优先用类型可见性 | REQ-055 行为 | — | REQ-021、054 |
| 2.23 可见性收窄到最小子模块 | REQ-055 行为 | — | REQ-021、054 |
| 2.24 派修前检索主干与队列 | — | CR-031：REQ-065 | REQ-021、038 |
| 2.25 共享外部阻塞单人修复 | — | CR-031：REQ-065；CR-032：REQ-070 | REQ-021、038 |
| 3.4 教训随简报与审查提示同行 | AC-049-05 | — | REQ-039、045、054（组装规则之外的部分） |
| 6.1 整树门禁分支尽快合入 | — | CR-031：REQ-065 | REQ-038 |
| 6.2 重测试先实测耗时 | 共同约定 12 | CR-031：REQ-065；CR-032：REQ-068 | REQ-064 |
| 6.3 独占资源的公平队列 | — | — | REQ-014、038、042、064 |
| 6.4 持锁粒度按整次运行 | — | — | REQ-038、042、064 |
| 6.5 磁盘空间与满盘期结果 | TEST-055-01、TEST-056-01 与 TEST-056-02 的低空间和封存子例 | — | REQ-006、052、053、064（监控与回收） |
| 6.6 磁盘预算计入审查副本 | — | — | REQ-037、042、064 |
| 6.7 长分支按切片跑平台矩阵 | TEST-055-02 `_host_prerequisites` | CR-031：REQ-065；CR-032：REQ-069 | REQ-052（测试与摘要绑定源码分离） |
| 6.8 包装器复用统一运行原语 | AC-055-03（子例 `_single_run_entry`）；采信前检索由 AC-049-05（子例 `_wrapper_lookup`） | — | REQ-043、053 |
| 6.9 复现对齐时间线 | TEST-055-05 `_reproduction_timeline` | — | REQ-054、064（探针带身份） |
| 6.10 先核对潜在合并提交父节点 | —（相关判定见 AC-056-06） | CR-031：REQ-065 | REQ-052 |
| 6.11 未建模语法即拒绝 | REQ-055 行为 | — | REQ-033、052 |
| 6.12 拆分作业先列隐含前提 | M5-T08（干净环境自测）；TEST-055-02 `_host_prerequisites` | — | REQ-052、062 |
| 6.13 观察 PTY 的从设备本身 | TEST-057-02 `_pty_device_precondition` | — | REQ-015、052 |
| 6.14 信号处置继承与被杀的测试 | TEST-055-03 `_killed_check_no_process` | — | REQ-006、014、052 |

第 5 节在 r1 之后新增 39 行，都没有写落地时机，按“产品对应”分组归属；一行列出多项需求时在各组分别出现：

| 归属 | 第 5 节的行（按现象辨认） |
|---|---|
| 本 CR：REQ-055 | 负载被当成产品缺陷；期望值由被测函数算出；草案未重锁掩盖失败；防护只覆盖上次出事的语言；输出守卫只用伪造输出验证；去敏的分块边界；测量生命周期缺陷两轮与三轮复发；跑了零个测试也算通过；手写分词器门禁；偶发失败实为产品缺陷；僵尸进程与非原子结果文件 |
| CR-031：REQ-065 | 合并结果未被测过；摘到新 main 后编译失败；GitHub 变基合并的提交数上限 |
| CR-032：REQ-068、069、070 | 预算测试只数返回行；预算写进 CR 前未量可行性；查询访问路径；测量二进制与交付不是同一份；版本白名单过时 |
| 教训 CR：REQ-006、020、021、023、025、026、027、030、033、036、037、038、041、042、043、052、053、054、062、064 与 REQ-011、013、014 | 终结证明扫描未同步修正；测试槽与槽内时长；加锁后改 CR；Agent 后台任务时限；断电恢复两行；“未启动”标记可伪造；帧上限；缺口记录缺身份；清理证明的依赖顺序与按进程组采样；一个会话两个切片；子 Agent 意见冒充审查；同一设计链两次不过；停止条件写成替代指标；读模型依赖生产者事件；共用构建目录；共用冻结检出；“没有生产者”未查宿主事件；以及上面各行中不属于 M5–M7 的部分 |

## 共同约定与已采纳默认的细化方案

1. **证据层次。** `given/when/then`是拟议产品标准。下文每AC一个scenario与现有check id。原TEST-*-01保留原check；新增检查映射不新增/删减release-policy检查。任务的`checks`只表示维护者，执行者通过依赖使用。unit/integration=M0-T03、recovery=M2-T05、deployment=M2-T14、tui-pty=M1-T08、independent/traceability=M2-T10均不变；plugin-live唯一维护者仍M5-T03。
2. **product/mock/live。** 本地registry/FakeAgent/合成发布输入只是product测试内的故障夹具，不能记成真实Agent/插件/发布。`plugin-live`必须有真实Pi原生session与已加载plugin列表。认证/临时故障不是插件兼容性的替身。只对上游不可用/不兼容/无法安装按CR-001降级，execution与AC引用的diagnostic/upstream_ref均需合法。检查结局DEGRADED时引用它的AC不能是PASS；每AC按docs/10与test-result规则产出匹配的降级行，原始PASS子例可保留，不能伪称整个组合通过。REQ-051在product检查中始终required。
3. **未运行的表达。** `contracts/test-result.schema.json`行状态只有PASS/FAIL/DEGRADED/SKIPPED，不能写NOT_RUN/BLOCKED/FLAKY冒充合法test行。这些词是执行/汇总状态；未运行缺项在汇总中明确、不能进入满足集合。每个场景的多个子例用同TEST id但不同name，全部通过才满足；缺设施非零且不能全行PASS。 本稿场景的steps/pass_criteria逐一列必需 test_NNN_MM_<suffix>；实现任务在各现有检查驱动内维护对应清单并核对运行结果，少一个子例/矩阵格必须有该TEST的FAIL覆盖行且检查非零（删除一个子例验证此断言），不能利用“至少一行”的既有证据规则漏测。它是测试完整性断言，不改schema或gate。序列子例内部复用同一库/候选/栅栏，只有相互独立的子例使用独立项目。
4. **审查系列（Q3）。** 分别持久设计/实现review series、轮号、候选与spec、finding来源、缺陷family、处置和设计修正ArtifactRef；重启、修正或新提交不清同系列轮号，范围正式变更须明确记录新系列与原因，不能为逃避上限重置。连续两轮同family有可核对发现即在继续修复前要求设计修正，即使别的AC增长。初审全范围，复审聚焦修复diff及调用链/回归；范围外新medium/low记待办，不扩本轮；critical/high仍阻断。前3轮无critical/high且medium已处置可收敛；第4轮无critical/high时medium须修复并红绿、Runtime核对证据+只读Commander决定，low入包，不另开完整审查；第4轮仍critical/high先设计修正，只再开一次新会话第5轮核这些项，仍有即BLOCKED。任何required AC FAIL或发布门禁不满足仍阻断，审查收敛不篡改已有报告、不免独立验收。low包在verify前完成或按AC记有证据的延期。缺陷family由持久分类及证据支撑，不能单靠模型声称“不同问题”重置。 series的一轮是一次约定范围的独立审查及其有版本处置记录，设计/实现分别编号；ADR-028 verification round是每次冻结自动建立的QA/Review义务，二者以series_id/series_round与verification_round_id显式关联，互不替代。一轮处置可产生多个修复候选，每个候选仍完整走新验证轮次和Candidate Gate；重验不据此重开全范围设计讨论，缺独立Review/QA仍不能accepted。第4轮medium修复后的独立Review只核修复diff/调用链/回归并属于该轮处置，不构成第5轮全量设计审查；Runtime核对red/green与绑定，Commander只读决定收敛，Developer持唯一写租约。
5. **STEER（Q2，已采纳）。** code_target是受理时的来源，不是要求投递时HEAD逐字相等的锁：仅绑定发给当前repo写者（Developer或执行spec_draft的CTO等持写租约职位）的STEER；Commander、QA/Reviewer/Research等只读职位不加此绑定，仍遵守既有epoch/spec及QA/Review冻结候选交接。来源包含run/task、branch、lineage_generation、git_commit、tree_sha256、candidate_id或null，unborn时git_commit=null/unborn=true并记录只读工作区摘要。受理/写者提交登记/派发在安全点串行，任何异步等待后重核；允许原版本，或同Task同分支同generation且由Runtime登记的写者提交组成的后继链（含起草任务的首提交），不能仅凭Git祖先关系认后继。恢复（虽为追加提交）、切换分支、其它Task线或未知外部提交都使旧来源失效，原始来源不改写；外部未提交编辑仍先停写。HCP envelope携带投递时真实当前candidate，正文引用保留source code_target与证明链，REQ-022当前目标校验保持严格；无candidate不造id。支持turn者按turn投递，不支持的Claude/Pi按next_attempt投递，本写者完成C2不会单凭hash变化拒绝；跨Task意图须新指令，不能暗转。拒绝为CANDIDATE_MISMATCH并留expected/actual；role/spec按原原因码；不可确认原生投递只令Attempt/effect UNKNOWN_EFFECT，input_queue保持DELIVERED。客户端显示受理来源及生效边界，不声称保护受理前的旧用户视图；无新增SendInput外部字段。
6. **恢复/备份（Q7）。** 每次维护动作operation_id绑定项目/Run/Attempt/epoch、登记资源、effect阶段与manifest；完成仅原子提交后可见。备份固定DB快照与引用闭包，复制期pin对象防GC；恢复独占项目锁、停派发并收尾所有Attempt，再校验/原子替换/reconcile。维护从现有交互/诊断入口接入；不加Shell子命令。不可恢复外部效果不盲重放。
7. **全范围发布验证（Q6 与绑定设计修正 DC-1）。** 发布与增量的成员归属、读取和判定统一按以下模型；本条替换前三稿的发布成员方案。
   - **两个互斥的 scope。** 对候选 C，`inc(C)` 是现有增量验证成员（ADR-027 决定10的既有语义不变）；`rel(C,V)` 是发布验证 V（`release_validation_id`）产生的检查执行记录。每个 V 自成 scope，不合并同 C 的不同 V。增量记录保留原布局；发布记录根为 `.hoh/evidence/<candidate>/release/<V>/<check>/<record>/`。记录永不在 scope 间移动、复制充数或改名。
   - **scope 是驱动输入及执行事实。** Runtime 在建立 V 时持久绑定 run/spec/C/environment/test_plan/profile、发布义务、两个独立只读 Attempt 与实际送达确认集；请求幂等键和当前身份 CAS 保证同请求只有一个活动义务。检查驱动从启动执行的持久生产者（增量验证轮次或发布义务）确定唯一 scope，设置 `HOH_EVIDENCE_SCOPE=incremental` 或 `HOH_EVIDENCE_SCOPE=release:<V>`，并原样记入 `execution.json` 的可选 `evidence_scope` 字段；字段缺省为 incremental，旧记录含义不变。它是既有六个检查环境变量之外的输入，不改变冻结计划 argv 的任何字节。不得信任调用者/模型自报的 scope，不得用目录、`round_of_task` 猜发布归属；生产者缺发布关联、双重关联或记录与持久归属不一致均拒绝。既有合法非轮次记录保留原路径与 incremental 缺省，不能借此进入发布 scope。
   - **每个读取者只读一个 scope。** `members(scope)` 仅返回声明 C 且记录的 scope 与所选值相同的成员，沿用原有损坏记录、完整性、outcome 和逐 TEST 结论规则；不能因其他字段不合法把本 scope 的损坏成员滤掉。增量 traceability、QA、Review 只读 `inc(C)`；发布 traceability、QA、Review 只读 `rel(C,V)`。另一 scope 的普通 PASS/FAIL 对本次判定不可见，既不能补齐缺项，也不能污染它。发布 QA/Review 的 `judgement.json`、Prompt 引用与收取均绑定 C、V 和各自读取时的发布成员，原生会话独立性校验保留。
   - **一个发布判定、一个投影。** V 的 required AC/check 结论仅由 `rel(C,V)` 推出。发布义务负责排序：其他 required 发布检查的记录（含独立 QA/Review）入库后才运行该 V 的 traceability，沿用增量轮次的 traceability 最后执行规则。发布投影展示的判定输入成员必须与此次发布 traceability 实际判定的成员逐项相同；发布 verdict 保存这份有序清单（path/record_id/记录摘要/scope）及其 hash，不能重新扫描成另一集合。traceability 本次自测行仍按决定10判，命令退出后才封装的自身 execution 另按原规则核验，不伪称它已在自身运行期间被扫描。收尾新增或变化的判定输入不得静默替换已绑定清单，须重新验证后才能提交发布。
   - **全局 INVALID 否决不变。** `record_evidence` 按真实持久生产者分路；发布行/报告以 V 写入独立发布投影，不写增量 `acceptance_results`。无论来自哪个 scope，完整性 INVALID 都在该记录入库的同一事务按 ADR-027 决定5将 C（含 ACCEPTED）置 INVALID、写 `integrity_violation` 并唤醒 Commander；任何发布判定还须核对这个全局否决。普通发布 FAIL 只使 V 失败并登记有归属/证据的 Issue，C 保持 ACCEPTED、源 Task 与增量验收行不变；普通 PASS 同样不回写增量状态。这是 CR-018“不迁移”的边界，不能把 scope 隔离当成完整性豁免；INVALID 候选不得新增 PASS/DEGRADED 行。
   - **历史不能洗白。** V 在创建时绑定 C 及其义务，scope 不可重命名。重新执行发布验证创建新 V，旧 scope/记录/verdict 全部保留为历史，不把旧记录迁移到新 V，也不将多个 V 的通过项拼成一次发布。换 id 不清除 C 的 INVALID 或未解决 Run Issue；普通 FAIL 的返工仍由 Commander 经既有写任务路径产生新候选，INVALID 只允许新提交/新候选及完整 Candidate Gate 后重新发布。无结论可在同 C 建新 V 重验，幂等收取仍按 V/record_id。换 spec/candidate 后旧义务只作历史；取消停止派发和结果推进并保全证据；身份不明或无法恢复保持 BLOCKED。
   - **收取与最终提交。** 发布 QA/Review 复用完整性与原生身份验证器，普通报告失败阻断 V 并登记 Issue，完整性违规走同一全局否决。遗留 Issue 的确认/`issues::settle_all` 沿 CR-020 同事务规则；导出时直接在读快照求 Issue 状态。manifest/releases/run.result 提交前再 CAS 当前身份、成员清单/hash、产物和 Issue 快照；不得凭增量 accepted 或某脚本 exit 0 代替发布判定。M5-T07 交付上述接线，不能留到 M7 才补成员模型。
8. **真实部署范围（Q1）。** M5的浏览器测试是HoH验证受控工程目标的实际浏览器流程，目标fixture有真实进程、DOM/网络、数据与升级回滚断言。它不冒充HoH尚未完成的M6 Web GUI。HoH自身完整Web仍由M6 web-e2e及M7全量验收。Q1已于2026-11-22采纳，不再阻塞本稿应用；实现/验收仍必须有双OS真实记录。
9. **真实会话的身份（r2，ADR-045、CR-061；fix1 按 R-101 改写）。** 适用于 048-01..04、049-01..04、050-01..03。
   - **会话格式不变。** `live-sessions.json` 仍只写 `contracts/live-session.schema.json` 允许的五个会话字段（agent、cli_version、session_id、resolved_model、plugins；ADR-045 决定 5）。该 schema 是封闭对象，`release_gate.py` 强制校验，所以身份证明不写在这里，schema 也不改。
   - **证明写在单独的判定工件里。** plugin-live 的 Rust 测试为每个场景写一份身份判定工件，每个真实会话一项：attempt_id、原生 session_id、该会话原始流的 sha256、成立的证明与两种证明的全部输入、进程分类和各扩展根。工件写在 `HOH_EVIDENCE_DIR` 之内，它的相对路径与 sha256 写进该 TEST 结果行的 `detail`；`test-results.jsonl` 是计划已声明的工件，随 `execution.json` 绑定，因此 check-plan 不改。引用放在 `detail` 的最前面，写入前断言它完整落在 4096 字符之内，否则该 TEST 为 FAIL：`scripts/product/adapter_live.py:702` 会截掉 4096 字符之后的内容（fix2，R-155）。
   - **分工。** 采样与判定只在 Rust 一侧，复用 `crates/hoh-app/tests/public_streams_live/observe.rs`（`proof`:843、`identity_json`:888、`Proof::as_str`:1089）。Python 驱动复用 `scripts/product/adapter_live.py`，只汇总与核对：`live-sessions.json` 的每个会话恰有一项判定，session_id 相同、摘要相符，否则该 TEST 为 FAIL。
   - **汇总之后仍要核对（fix2，R-155）。** 汇总后替换或删除判定工件，不会改变两个已声明工件的摘要，而门禁读结果行时只取状态。所以判定工件同时列入对应 AC 的 `raw_evidence`（路径与 sha256）。收取时，产品的证据判定与 `traceability.py` 按结果行中的引用重读工件并重算 sha256，缺失或不符按工件被改处理（ADR-027 规则 7，INVALID）；发布时 `release_gate.py` 用现有的 raw_evidence 核对（`tools/release_gate.py:224–234`）再核一次路径与 sha256，不为此增加门禁代码。
   - **真实 Pi 只接受 E2。** 这些会话都是 Pi，成立的证明只能是 `E2-kernel`，或者监视输给 Pi 改名时的 `E2-gate-record`（E2′，CR-061 决定 1 的四项条件全部成立）。E1 只适用于 Claude 与 Codex 的 ELF 实现，Pi 会话写 E1 即 FAIL；两种 E2 都不成立为 `implementation_outside_snapshot`。
   - **进程、PATH 与环境。** 采样到的进程按 K1、K0、K3、K4a、K2、K4b 的次序分类；K0、K3、K4b 为 FAIL，`~/.pi-lens` 只对 pi 按 K4a 记录。E-live 的 PATH 去掉仓库与主检出的工具目录，并在 `agent-snapshot.json` 记 `path_removed`。清理的继承变量是 NODE_PATH、NODE_OPTIONS、LD_PRELOAD、LD_LIBRARY_PATH、CODEX_MANAGED_* 与 PI_*，其中 `PI_CODING_AGENT_DIR` 保留用户的值（`adapter_live.py` 的 `REMOVED_EXACT`:62、`KEPT`:63、`removed_names`:133）。
   - **插件目录。** HoH 锁定插件目录须以 sha256 登记为单独的根，由 M5-T03 修订 ADR-045 的根表；未登记时按 K4b 失败。PASS 只表示没有观察到越界。
10. **判据与宿主前提（r2）。** 每条声明的子句有一个在它为假时失败的断言；审查者的复现先转成在修复前变红的测试。表驱动与矩阵检查一次列出全部不一致的行并断言总行数。规模写在驱动的必需子例清单里（第 3 条），check-plan 不增加字段。不允许 skip 的子例写明宿主前提并先核对；VM 等新设施在空缓存、新目录中自测一次。
11. **低空间窗口（r2；fix1 按 R-100 改写，fix2 按设计修正 DC-LOWSPACE 补全）。** 检查执行期间，证据根或工作树所在文件系统的可用空间低于 `observability.min_free_bytes`（缺省 32 MiB，REQ-064），这次执行就处在低空间窗口内。窗口只有一个作用：取消该结果满足门禁的资格。它从不减轻失败。
   - **先判失败，再看窗口。** 判定次序沿用 ADR-027：INVALID 的否决最先，其次是明确的 FAIL 行，窗口不改变这两步。窗口内的 INVALID 照样在同一事务否决候选，空间恢复后的重跑不能解除；窗口内的 FAIL 照样写 FAIL 验收行、照常打开 regression Issue，并留在同候选的历史聚合里，随后的 PASS 使它成为 FLAKY。发布验证的 FAIL 同样按没有窗口时处理：它使该 V 失败并登记 Issue，同一 V 内补上的 PASS 为 FLAKY，换一个 V 也不清除这个 Issue（共同约定 7）。
   - **只取消资格。** 本来会得到 PASS 或合规 DEGRADED 的窗口内记录，与 ADR-027 的“不完整”记录同样处理：outcome 为 FAIL，原因 `LOW_SPACE`（不是测试失败），结论为无结论，不写 PASS/DEGRADED 验收行，也不打开 regression Issue。空间恢复后在同一候选上重跑可以补上，此时没有 FAIL 历史，投影为 PASS 而不是 FLAKY。没有 TEST 行的 required 检查（如 build）按 outcome 同样不满足。
   - **一个无结论集合，各层共用（fix2，R-150）。** `LOW_SPACE` 加入各层已经共用的那一个无结论原因集合，任何一层不另列清单：ADR-027 原则一的“不完整”原因、ADR-028 决定 11 的检查级维度、ADR-029 决定 4 的历史聚合，在代码里是 `acceptance::INCONCLUSIVE`（`crates/hoh-core/src/verification/acceptance.rs:200`，现有五个原因，加入后为六个）。轮次关闭（`crates/hoh-core/src/persistence/closing.rs:1059–1061` 的检查维度、`:1105` 的失败项）、汇合与发布投影都经它判定，`traceability.py` 与 `release_gate.py` 得出相同结论。五种情形在每一层的结果固定如下；“历史”指同一检查在同一候选上的记录，发布时指同一 V 内的记录，汇合读候选的全部历史，结论同“检查级”一列：

     | 历史 | 逐 TEST | 检查级 | 轮次关闭 | 发布 |
     |---|---|---|---|---|
     | (a) 窗口内本来会 PASS，没有 FAIL 行；随后正常 PASS | 先无结论，后 PASS，不是 FLAKY | 先 UNKNOWN，后 PASS | 先未定，后通过；不登记失败项，不开返工 Issue | 先缺项，后满足 |
     | (b) 窗口内有明确 FAIL 行；随后正常 PASS | FLAKY | FLAKY | 失败，登记失败项 | FLAKY，不能发布 |
     | (c) 窗口内 INVALID；随后正常 PASS | INVALID | INVALID | 入库的同一事务否决候选，之后的 PASS 不解除 | 全局否决，换 V 也不解除 |
     | (d) 没有 TEST 行的 required 检查（如 build），窗口内退出 0；随后正常 PASS | 不适用 | 先 UNKNOWN，后 PASS | 不登记 `check-fail` 项 | 先缺项，后满足 |
     | (e) 窗口内本来是合规 DEGRADED；随后正常的合规 DEGRADED | 先无结论，后 DEGRADED | 先 UNKNOWN，后 DEGRADED | 先未定，后通过；不登记失败项 | 先缺项，后按 policy 满足 |

     (d) 的检查在窗口内以非零退出且原因为空时，仍是有结论的 FAIL（ADR-027 outcome 第 7 条），随后的 PASS 使它成为 FLAKY。没有留下结果的执行（`evidence_unwritable` 与 `RESULT_UNKNOWN`）不在这五种之内：它在四层都是阻断，随后的 PASS 补不上（见下一条第 5 项）。
   - **收取义务先于对象写入（fix2，R-151）。** 现在的驱动先把 stdout、stderr、工件与执行记录存为对象（`crates/hoh-app/src/verify/check.rs:1015–1063`），之后才写待收取记录与 `execution.json`（`:1079–1082`）。新对象要通过保留空间预检（CR-028 §5），所以低空间持续到封存时，写对象先失败，这次执行连同它的 FAIL 到不了任何读取者。改为：
     1. 命令结束、后核对与最后一次采样之后，驱动**先写待收取记录** `.hoh/pending/<record_id>.json`：执行身份、检查、候选、scope、含 `disk_space` 的完整执行记录，以及各原始产物的路径和命令结束时的 sha256。它是有界元数据，最大 256 KiB，不经保留空间预检；预检对新对象的要求不变。完整性差异清单放不下时只留前若干项与总数；计划自身（argv、工件名）就会超限的检查，启动命令前即拒绝。
     2. 之后任何一次对象写入因预检或 ENOSPC 被拒，驱动停止封存，原始产物留在原处，把待收取记录标为 `seal_deferred`。标记本身写不进去不改变义务：凡是没有证据行的待收取记录，都按未了结的收取处理。
     3. 义务未了结期间：它属于 inc(C) 时，该候选的增量轮次等待，不关闭；它属于任何 scope 时，以该候选发布的 V 都不能提交，因为它可能是全局否决；同一候选上不启动这项检查的重跑（现有的“先对账、后运行”规则本来就挡住该候选的全部检查，ADR-027 决定 8，不放宽）。
     4. 空间允许后，对账以**原身份**补收：record_id、scope、起止时间和 `disk_space` 都是原值，按 record_id 幂等，只入库一次。判定仍按原来的 `disk_space`：FAIL 行仍是 FAIL，窗口内本来的 PASS 是 LOW_SPACE。原始产物的 sha256 与待收取记录不符时按完整性规则判 INVALID，不当作空间问题。因空间不足而失败的补收只是继续等待，不计入 ADR-028 决定 11 的“至少 3 次且持续 10 分钟”，候选不因它置 STALE。
     5. 连待收取记录也写不进去时，这次检查以非零结束，原因为 `evidence_unwritable`：结果已经产生却没有留下来，而它可能是 FAIL。所以该候选的验收为 BLOCKED，并且**在同一候选上永不解除**（fix3，R-200）：腾出空间不结束它；同一候选上这项检查的 PASS 与合规 DEGRADED 都不满足门禁，不论先后，也不论 scope 或 V。两个读取者（产品与 `traceability.py`）都把这项检查报为 BLOCKED，优先于 PASS 与 DEGRADED，明确的 FAIL 与 INVALID 仍先于它；增量轮次不能以通过关闭，以该候选发布的 V 都不能提交；已是 ACCEPTED 的候选状态不变，与普通发布失败相同（共同约定 7）。出口只有两个：
        - 冻结新的候选，在它上面重新执行这项检查；
        - 恢复原结果：原始产物已经封存，各自的 sha256 在命令结束时已持久记下，对账逐一核对相符后以原身份收取，判定规则同第 4 项。留在原处而没有持久摘要的文件不能用来恢复。**这个出口现在没有启用（fix4，R-302）**：两个驱动都不在命令结束时封存原始产物并持久记下摘要，产生不了它需要的输入，所以目前只有前一个出口。一个驱动要启用它，须先通过下列子例：身份与 scope 都是原值；每个摘要都相符；恰收取一次；原来的 FAIL 仍是 FAIL；任何一个摘要不符即拒绝。在那之前，判定函数只能经受守卫的显式接缝单独测试（REQ-055 行为），账本里的 `recovered` 行不被任何读取者承认。

        缺少的记录从不读成“还没有运行”，也从不读成“没有产生结果”（fix4，R-300；取代 fix3 的结束标记规则）。一次执行有启动事实，却既没有证据行也没有待收取记录，就是结果缺失的执行，状态为 `RESULT_UNKNOWN`，不论驱动死在哪一步。它的处理与 `evidence_unwritable` 完全相同，即本项全文：同一候选上永不解除，两个读取者都报告它。两种执行还没有定论：收尾仍在进行、记录锁未释放的，与等待再次对账的（见“唯一的重跑证据”第 5 项，fix5）。它们同样阻断、不满足门禁，只是不写终态。原因是：从命令结束到第一次持久写入总有一段时间，驱动死在其中时，盘上的内容与命令仍在运行时完全相同；把写入提前、加 fsync 或重试都消除不了这段时间。所以“没有看到结束”不能证明“没有结束”，能证明后者的只有下面“唯一的重跑证据”一条。宿主重启后由对账认出这种执行并写下终态，它的启动事实不清除。不新增 Run 的 BlockedReason（CR-028 §5）。
     6. `tools/run_check.py` 没有对象库，也没有待收取阶段，`execution.json` 是它唯一的收尾写入；写不进去时同样以非零退出并报 `evidence_unwritable`，第 5 项对它同样成立。它也没有对账：有启动事实而没有写出 `execution.json` 的执行（例如命令运行中它被 SIGKILL）在该候选上就是 `RESULT_UNKNOWN`。它自己收到 SIGINT、SIGTERM 或 SIGHUP 后写出的 130 记录是留下的结果，规则不变。`traceability.py` 现在只认得有 `execution.json` 的目录（`find`:236），所以它从执行账本认出这些执行（fix3，R-200；fix4）。
   - **每个候选一本执行账本（fix4，DC-CR030-UNKNOWN，R-300、R-301）。** 启动事实与终态都写在这里，不另存一份。
     1. **位置与格式。** 路径是 `<项目根>/.hoh/ledger/<candidate_id>.jsonl`，两个驱动用同一个；`tools/run_check.py` 新建 `.hoh/` 时先写内容为 `*` 的 `.hoh/.gitignore`，与产品相同（ADR-027 决定 3）。每行一个 JSON 对象，最大 4 KiB，含前一行字节的 sha256；首行以 candidate_id 的 sha256 代替。追加时持有该候选的账本锁，先核对整条链，再写入并 fsync，之后才返回。读取者持共享锁读取，不改文件。账本同待收取记录一样是有界元数据，不经保留空间预检。
     2. **按字节只追加，且由账本字节与所绑定记录决定判定（fix5，R-400；取代 fix4 去掉残缺末行的规则；fix6，DC-CR030-UNKNOWN 补充 2，R-450）。** 取得锁时已经在盘上的字节，读取者与后来的写者都不删除、不截短、不改写。唯一允许的截短，是写者撤销自己刚失败的追加：在同一进程内，锁仍未释放，截回写入之前在锁内量得的长度。**账本的字节与它绑定的记录决定判定，驱动的退出报告不决定任何判定**；作为前置次序，写 `recorded` 终态行之前，执行记录本身必须先已持久落盘（`tools/run_check.py` 经 `tools/common.py:26–39` `atomic_json` 落盘并 `fsync` `execution.json` 及其父目录；产品驱动在 SQLite 提交证据行、对象与 `execution.json`，见 `crates/hoh-core/src/persistence/evidence.rs:315`）。撤销也失败时，字节原样留下：不完整的行（如缺换行、不能解析或摘要断链）就是断链（`ledger_broken`）；启动行完整而没有 `fsync` 的，不放行命令，这次执行没有终态，照样阻断；`recorded` 行完整、可解析、接上前一行且所含摘要与可读执行记录（`tools/run_check.py` 的 `execution.json`，产品的证据行与记录）相符的，不论写者的 `fsync` 报了什么，对所有读取者与两道门禁就是这次执行的 `recorded` 终态（执行记录先已持久落盘，真实结果可核验，不隐藏任何失败）；写者因不能确认落盘（`fsync` 与撤销都失败），以诊断原因（如 `ledger_unconfirmed`，绝不报 `evidence_unwritable`）非零退出，且不承诺阻断；若这行未同步的字节后来因崩溃消失，这次执行就没有终态，按 U1 作为结果缺失阻断（产品驱动的证据行已在库中，重启对账前仍按无终态阻断，对账后补写 `recorded`；`tools/run_check.py` 没有对账，永久阻断）；`interrupted` 行完整、可解析且接上前一行而 `fsync` 与撤销都失败时适用同一规则：对读取者与两道门禁它已是 `INTERRUPTED`（不阻断也不满足检查），写者以诊断原因 `ledger_unconfirmed` 报告而不承诺阻断，同时产品侧仍保持对 unit 的冻结、在 unit 停止之前不启动重跑（不变），下次对账先补做 `fsync` 再停止 unit；若这行未同步的字节在同步前因崩溃消失，重启对账按无终态从头判定（unit 已不在则为 `RESULT_UNKNOWN` 阻断）。恢复备份也是后来的写者：现场已有该候选的账本时保留现场的，只放回缺失的账本。
     3. **断链阻断整个候选（fix5，R-400；fix6，R-451）。** 末行没有换行、某一行不能解析，或它所含的摘要接不上前一行，都是断链。它的来源分辨不出来：一次没有返回的追加，与一条完整的启动行后来只失去换行，留下的字节完全相同，所以不推断“没有命令据它启动”。两个增量读取者与两道发布门禁都把该候选报为 BLOCKED，原因为 `ledger_broken`；处理同上面收取义务的第 5 项：同一候选上永不解除，换 scope 或 V 也一样，优先于 PASS 与 DEGRADED，明确的 FAIL 与 INVALID 仍先于它。写者在每次追加之前必须核对整条链，不只是检查末尾换行：对每一种断链形状（末行缺换行、中间行不能解析、中间行摘要接不上前一行），产品驱动与 `tools/run_check.py` 发现后都拒绝追加，不再有命令启动，盘上账本字节不变，检查以非零结束并报同一原因 `ledger_broken`（检查与候选的原因，不是新的 Run BlockedReason）。产品的对账也不追加，只停止 InvocationID 与可读启动行相符的 unit。出口只有新的冻结候选：HoH 不提供修复账本的途径，盘上的字节不再变化，这个判定也就一直成立。代价是没有命令启动过的残行也要换候选。
     4. **启动行就是启动事实。** 它在命令启动之前追加，写明 record_id、检查、候选、scope、`runner.tool`、生效阈值（见下面“阈值绑定到这次执行”）与执行单元（见下一条）。追加失败或被拒绝，命令就不启动，也不写执行记录。
     5. **终态行（fix6，R-450 改写）。** 每次执行至多一条：`recorded`（带 `execution.json` 的相对路径与 sha256；产品驱动同时有库中对应的证据行）、`interrupted`、`result_unknown`（带原因，`evidence_unwritable` 是其中之一）、`recovered`（未启用）。`interrupted` 的执行不阻断门禁，也不满足任何检查。前置次序：写 `recorded` 行之前，执行记录本身必须先已持久落盘（产品在 SQLite 提交证据行之后再追加 `recorded`；`tools/run_check.py` 先经 `atomic_json` 落盘并 `fsync` `execution.json` 及父目录，之后再追加 `recorded`）。`evidence_unwritable` **仅用于结果本身写不进去的情形**（产品写不进待收取记录、无可读证据行；`tools/run_check.py` 写不进 `execution.json`）。产品证据入库后追加 `recorded` 失败或不能确认落盘的，记为诊断原因 `ledger_unconfirmed`（绝不报 `evidence_unwritable`）：撤销成功或中途崩溃致账本无终态行时，由对账补写 `recorded`；完整可解析、接链且摘要与证据行/记录相符的 `recorded` 行即终态，对账不重复追加第二条终态行；半行留盘则按 `ledger_broken` 阻断。驱动活着时，取消与超时的执行照常留下执行记录，终态同样是 `recorded`。`tools/run_check.py` 落盘并 `fsync` `execution.json` 后追加 `recorded`：因账本已断链被拒绝的以 `ledger_broken` 非零退出、字节不变；其余追加失败或不能确认落盘（不论撤销成功与否：包括 `fsync` 失败且撤销成功、半行写入且撤销失败、完整写入且 `fsync` 与撤销都失败）均以诊断原因 `ledger_unconfirmed` 非零退出（绝不报 `evidence_unwritable`），它不承诺阻断，后续判定完全由盘上账本字节与所绑定 `execution.json` 决定（撤销成功致无终态 -> 阻断；半行留盘 -> `ledger_broken` 阻断；完整可解析接链且摘要与可读 `execution.json` 相符 -> 就是 `recorded` 终态，后续崩溃若令该未同步行消失 -> 无终态阻断）。终态由产生该执行的驱动写：产品的对账只为产品驱动的执行补写，不代写 `tools/run_check.py` 的，也不等待它；判定时它仍没有终态，就按结果缺失处置（fix5，R-402）。没有终态行的执行，每个读取者都按结果缺失阻断；只有读取者自己所在的这次执行（`HOH_CHECK_RECORD_ID`）除外。
     6. **增量读取者。** 产品的证据判定与 `traceability.py`（`independent.py` 共用它的判定）只按本候选的账本字节与所绑定可读执行记录判定，不依赖驱动的退出报告（fix6，R-450）：某项检查有 `result_unknown` 或没有终态的执行，即为 BLOCKED；对相关检查的每条 `recorded` 行核对所绑定的执行记录可读且 sha256 相符（产品读取者对产品驱动执行同时核对库中证据行），不可读或摘要不符即拒绝/阻断；完整、可解析、接链且摘要与可读执行记录相符的 `recorded` 行就是终态，完整、可解析且接链的 `interrupted` 行就是 `INTERRUPTED`。判定不区分是哪个驱动：`tools/run_check.py` 丢失了结果，产品读取者同样把该检查报为 BLOCKED，产品驱动随后得到的 PASS 补不上（fix5，R-402）。共用一本账本不改变验收资格：`tools/run_check.py` 以自己的 record_id 作生产者（`tools/run_check.py:80`），产品拒绝它入库（`crates/hoh-core/src/persistence/evidence.rs:115–133`），所以它的 PASS 不是产品的独立验收证据。候选已有本规则落地之后的记录而账本缺失，或其中某条记录在账本里没有启动行，与断链同样处理（fix5）；落地之前的旧记录没有 `disk_space`，原结论不变。
     7. **两道发布门禁读完整本账本，与清单列了什么无关。** 产品的 V 提交与 `tools/release_gate.py --manifest` 各自核对整条链，判定只以账本字节与所绑定可读执行记录为准、不以驱动的退出报告为准（fix6，R-450）。V 要求的检查是 profile 的 required 检查、清单列出的检查与范围内 AC 的场景检查；其中任何一次执行（不论 scope，也不论驱动）为 `result_unknown`（含结果未记录的 `evidence_unwritable`）或没有终态，又没有已启用的恢复，就拒绝。对 V 要求的检查的每条 `recorded` 行，均核对所绑定执行记录可读且 sha256 与该行摘要相同（产品 V 提交对产品驱动执行同时核对库中证据行），不可读或摘要不符即拒绝；完整、可解析、接链且相符的 `recorded` 行就是该执行的终态，不论写者 `fsync` 报了什么；完整、可解析且接链的 `interrupted` 行即 `INTERRUPTED`。清单列出的每次执行都须有 `recorded` 行，摘要与它的 `execution.json` 相同。发布清单记下账本的路径与当时的 head（末行的 sha256），`contracts/release.schema.json` 为此增加必填的 `ledger` 字段；账本缺失或断链（都报 `ledger_broken`），或者不延伸这个 head，门禁即拒绝。清单写成之后追加的行同样读取。产品在持有账本锁时完成读取、核对与提交。
     8. **边界。** 一本账本属于一个项目根，一次发布的检查与门禁须在同一个根里执行。另一个检出或克隆有自己的账本，那里丢失的结果在本根看不到，正如现有的搜索根看不到那里记录的 FAIL（ADR-027 决定 10）。账本落盘（fsync）之后整行或整本消失，即有人删除、截短账本，或用较早的备份替换它，不属于本规则处理的故障：崩溃与写入失败不会让已落盘的整行消失。本根的其他事实发现不了这种消失，所以它是声明的边界，与上面另一个检出的情形相同；对已有记录而缺启动行的情形，第 6 项仍按断链处理（lead 裁决，fix5 第 6 项）。
   - **唯一的重跑证据：执行单元仍在运行（fix4，DC-CR030-UNKNOWN，R-300）。**
     1. **执行单元。** 产品驱动让每条检查命令在它自己的瞬态 systemd scope 中运行。scope 归用户管理器，名字由 record_id 派生，不在宿主的 cgroup 里，所以宿主死后它仍在。启动门先进入 scope 停住；驱动把 unit 名、InvocationID、命令主进程的 pid 与启动时间写进启动行，落盘之后才放行，门在原处 exec 命令，pid 不变。宿主在放行之前死掉，门读到控制 socket 关闭即退出，命令没有启动；启动行若已落盘，仍按第 4 项判定。命令的输出直接写进记录文件，不经宿主的管道：现在经管道（`crates/hoh-agents/src/process.rs:524`），宿主一死，命令的下一次输出就会使它结束。命令得到的环境变量不因此改变。
     2. **判定。** 宿主重启后，对账对产品驱动的每个没有终态、证据行与待收取记录的执行依次做五步：确认 unit 活动且 InvocationID 与启动行相同；冻结它；确认主进程（pid 与启动时间）仍在其中且不是僵尸，结果文件里没有明确的 FAIL 行；写 `interrupted` 行；停止 unit。`interrupted` 行完整、可解析且接上前一行落盘时，对读取者它已是 INTERRUPTED（即使写者 `fsync` 未确认并记诊断 `ledger_unconfirmed`，见上面“执行账本”第 2 项，fix6，R-450）：主进程没有自己结束，也没有写下失败，所以没有产生结果，可以在同一候选上重跑（发布检查在同一 V 下，AC-056-02）。unit 停止之前不启动重跑（不变）；五步之中宿主再次被杀，下次对账从头判定，已有完整 `interrupted` 行的只补做 `fsync` 与停止，若该未同步行因崩溃消失则按无终态从头判定。
     3. **只看 unit 活动不够。** 命令已经以 1 退出时，它留下的子进程仍使 unit 保持活动，所以还要核对主进程。冻结用来挡住另一种情形：核对之后、写下事实之前，命令自己结束。
     4. **其余情形都是 `RESULT_UNKNOWN`。** 它们是：unit 不在、inactive 或 failed；InvocationID 不同；只剩子进程；已有明确的 FAIL 行；启动行没有 unit。判定之后，InvocationID 相符的 unit 照样停止，不相符的不动。
     5. **写不进去就不停止，也不下定论（fix5，R-401）。** `interrupted` 行写不进去而追加已经撤销，或查询、冻结失败时，对账解除冻结，让 unit 继续运行。这次执行**等待再次对账**：它没有终态行，不是 INTERRUPTED，也还不是 `RESULT_UNKNOWN`。它照样阻断：该检查为 BLOCKED，不启动它的重跑，以该候选发布的 V 不能提交。之后的对账从头判定，结局只有两种：主进程仍在运行时写下了 `interrupted` 行，再停止 unit，可以重跑；命令先自己结束、unit 已不在，或第 2 项的其它条件不成立，就写下 `result_unknown` 行，按第 4 项处理。
     6. **没有用户管理器时**（CR-011 的退化模式），检查照常运行，启动行的 unit 为 null，中断之后没有重跑资格。
     7. **结束标记只作诊断。** fix3 的结束标记不再属于启动事实，移到账本之外的 `.hoh/ledger/<record_id>.end`：启动时写“运行中”，驱动观察到命令结束后改写。没有读取者、对账或门禁读它；它的内容、缺失与读不出都不改变判定。
   - **阈值绑定到这次执行（fix2，R-154）。** `disk_space.min_free_bytes` 须同时满足两条：在合法区间 16777216–1073741824 之内（REQ-018 的决定，`contracts/requirements.json:1284`；`crates/hoh-core/src/config.rs:1421–1425`），并且等于这次执行的生效阈值。生效阈值对产品驱动是启动命令时宿主生效的项目配置值，对 `tools/run_check.py` 是固定缺省值 33554432。两个驱动都把该值写进**启动事实**，即执行账本的启动行，随执行记录长期保留。之后改配置或重启宿主都不改变它。读取者核对区间，并核对它等于启动行的值，对 `tools/run_check.py` 还须等于固定值；越界或不符，读取者都**拒绝这条记录**，原因为 `RECORD_INVALID`（在账本里没有启动行的记录按执行账本第 6 项处理，fix5）：它不当作窗口内或窗口外的结果，也不满足任何检查。例如两值都为 0，或实际生效 32 MiB 而记成 16 MiB，都被拒绝。拒绝只及于这条记录，不是对候选的否决：候选保持原状态，同一候选上阈值正确的重跑可以补上（fix3，R-201）。拒绝也不减轻失败：记录里明确的 FAIL 行仍按第一条处理。
   - **一条窗口记录，所有读取者共用。** 驱动在命令启动前、运行中周期性地、命令结束后写待收取记录之前各采样一次，把阈值与最低值写入 `execution.json` 的可选对象 `disk_space`（`min_free_bytes`、`lowest_available_bytes`；采样失败时后者为 null）。它随执行记录的 sha256 绑定，封存后不改写。读者一律用 `lowest_available_bytes < min_free_bytes` 判定窗口，不另存布尔值，也不从日志或事件推断；`evidence.recorded` 载荷里的同名对象只由它复制，供界面显示。增量读取者是产品的 `verification.rs` 与 `traceability.py`，发布读取者是同一组函数加发布投影与 `tools/release_gate.py`，它们读的都是这个字段。r2 原先只把窗口写进事件载荷，而两个 Python 读取者不读事件库，看不到它。
   - **缺观测。** 最低值为 null 时按处在窗口内处理。本规则落地前的旧记录没有整个字段，原结论不变。落地后的两个驱动（产品检查驱动与 `tools/run_check.py`，后者没有项目配置，取缺省阈值）总是写它，所以 `rel(C,V)` 的成员与 HoH 自身的发布执行记录缺该字段时不能满足门禁。
   - **分工。** M5-T02 交付字段、执行账本与两个驱动的追加、检查的 systemd scope 与重启后的判定、两个驱动的采样、收取义务与对账、共用无结论集合的新成员和两个增量读取者的判定，并修订 ADR-027、ADR-028、ADR-029；M5-T07 交付发布投影、`release_gate.py` 的拒绝，以及两道发布门禁对整本执行账本与未了结义务的核对（fix4）。
12. **检查时长与独占测量（r2）。** 给既有检查增加场景的任务，合入前先实测整个检查的耗时，再决定位置；时限与余量不变（integration 的工作阶段 3000 s、余量 600 s，CR-042 后的五阶段为 debug_integration、release_build、fixture_verify、backfill、measure）。正式 integration 经 `python3 scripts/product/m4measure exclusive` 运行（docs/19），没有包装时 release 测量不产生结论。

Q6/DC-1 的现有接线核对（修订起点 `f0c2ff12`，只读源码，不声称已实施）：`scripts/product/traceability.py` 的 `find()` 目前扫描 `.hoh-dev/` 与 `.hoh/evidence/`，`members(world)` 没有 scope 参数；`scripts/product/independent.py::judgement()` 直接复用它。`crates/hoh-app/src/verify/check.rs` 按 `<candidate>/<check>/<record>` 建目录，其 `record_id_reused`、`overlaps` 和 `pending()` 也按固定深度扫描；新 release 层级必须一并接入，不能只改输出路径。`crates/hoh-core/src/persistence/evidence.rs` 用生产者 Task 的 `round_of_task` 分流，非轮次会即时写 `acceptance_results`，随后同事务处理 INVALID、`evidence.recorded`、`integrity_violation` 和 `issues::settle_all`；`reports.rs::intake_in` 目前要求生产者属于验证轮次。T07 须把持久发布义务接入驱动、执行记录、生产者核对、报告收取和 reconcile；产品成员扫描与两个 Python 读取者共同实现 `members(scope)`。record_id 唯一性、目录不重叠、引用保护和 `verify/freeze.rs` 路径守卫覆盖所有 scope，不能因判定只读一个 scope 丢掉全局完整性校验。

**r2 接线复核（main `bc4af00b`，只读源码）。** 上一段是 r1 在 `f0c2ff12` 上的核对，其结论仍成立；行号与新增约束以本段为准，T07 领取时在当时的 main 上再核一次。

| 位置 | 当前事实 | 对 DC-1 的影响 |
|---|---|---|
| `scripts/product/traceability.py` `SEARCH`:33、`find`:236、`members`:412 | 仍扫描 `.hoh-dev` 与 `.hoh/evidence`，`members(world)` 没有 scope | `members(scope)` 与 release 目录层级在此接入 |
| `scripts/product/independent.py` `judgement`:55 | 已按 check_id 区分，并写明 traceability 在 QA 之后 | 加 V；次序沿用 |
| `crates/hoh-app/src/verify/check.rs` `check_env`:~312 | 仍恰为六个变量 | `HOH_EVIDENCE_SCOPE` 是第七个，文档与测试同步 |
| 同上 `record_id_reused`:435、`overlaps`:456 | 固定深度 `<candidate>/<check>/<record>` | 查重与不重叠覆盖 release 层级 |
| 同上 `pending_candidates`:1299–1314（待收取索引） | 只读扁平目录 `.hoh/pending/*.json`，不看证据目录；返回各文件 `record.candidate_id` 的集合，没有 scope，读不出的文件不计入。调用者是启动恢复（`runner.rs:628`）、调度循环（`runner.rs:996`，有待收取记录的候选先对账，轮次等待它）与取消收尾（`control.rs:663`） | 目录仍是扁平的，不受 release 层级影响；返回值要带 scope：增量轮次只等 inc(C) 的待收取记录，发布验证 V 运行时只等 rel(C,V) 的，提交前另查该候选全部 scope 的未了结义务（共同约定 11，fix2）；取消与启动恢复仍覆盖全部 scope，不能因 V 有残留而卡住增量轮次，也不能漏掉它 |
| 同上 `pending`:1788–1853（证据路径，由 `reconcile` 调用） | 按 `evidence/<candidate>/<check>/<record>` 三级遍历，再以记录目录名查 `.hoh/pending/<record_id>.json`；`release/<V>/<check>/<record>` 会被读成检查 `release`、记录 `<V>`，查不到待收取文件便跳过，于是发布记录永远收不到，而上一行仍把该候选报为待收取。旧事实缺 `started` 时补读为已启动（:1837–1845，CR-038） | 遍历先识别 release 层级，再按 scope、候选、检查与记录四者核对绑定；缺 `evidence_scope` 读作 incremental，与补读 `started` 是两件独立的事，各有断言；在发布检查提交前 kill，重启后该记录被收取一次 |
| `crates/hoh-core/src/persistence/evidence.rs` `record`:97 | 以 `round_of_task`（:206）分路，非轮次记录立即写 `acceptance_results`（:252），同事务 `settle_all`（:314）；`evidence.recorded` 载荷含 candidate_id 与 kind（CR-060） | 发布义务先于“非轮次即写验收表”判断；kind 区分 check 与 attempt，只有 check 类可成为发布成员 |
| `persistence/reports.rs` `intake_in`:75；`verification.rs` `round_of_task`:574 | 没有轮次即 IntegrityViolation；读取经类型化的 ReadSql | 发布报告走独立入口；新语句按 ADR-044 登记身份 |
| `crates/hoh-app/src/verify/freeze/frozen_diff.rs`、`freeze.rs`、`rundir.rs` | r1 之后新增或改动（CR-060 的冻结 diff 与引用保护） | 守卫、清扫与 GC 根一并覆盖 release 目录 |

`contracts/execution.schema.json` 现在要求 `started`，并规定 started=false 时 exit_code=127、timed_out=false、没有 artifacts、时长 ≤5 s（CR-038）。`evidence_scope` 补丁据此改为：在 `properties` 增加可选字符串，`pattern` 为 `^(incremental|release:[A-Za-z0-9][A-Za-z0-9._-]{0,159})$(?!\n)`（末段挡住 Python 的 `$` 会放过的结尾换行），不进 `required`，不改 `allOf`。未启动的发布记录同样带该字段。V 要作目录名，因此不含 `/`；HoH 的派生 id 可能含 `/`，T07 须另生成路径安全的 V；读者把字段与所选 scope 逐字比较，不做前缀或去空白匹配。r2 在临时目录用 jsonschema 验证了补丁的正反例（见验证方式），没有改真实 schema。

共同约定 11 的 `disk_space` 是同一 schema 的另一个可选字段，由 M5-T02 先行交付：对象，`additionalProperties=false`，必含 `min_free_bytes`（16777216–1073741824 的整数，两端都含；fix2，R-154）与 `lowest_available_bytes`（非负整数或 null）；同样不进 `required`，不改 `allOf`，旧记录不重写。schema 只挡住越界值，是否等于生效阈值由读取者按共同约定 11 核对；两种不合格都只拒绝该记录，只因阈值越界而不合 schema 的记录也不否决候选（fix3，R-201）。`execution.json` 现在是封闭对象，`artifacts` 又必须等于计划声明的集合（`release_gate.py`、`traceability.py` 的 `ARTIFACTS_DIFFER_FROM_PLAN`），所以窗口只能是受锁 schema 里的字段，不能写成旁置文件或额外工件。

**ADR-027 修订载体（正式应用时同步，代码由 M5-T07 交付）。** 决定10把“本候选全部成员”明确为所选 scope 的全部成员，并规定 scope、成员清单/hash 与本次 traceability 自测行的绑定；决定11的 QA/Review 上下文使用同一 `members(scope)`，发布上下文只引用 `rel(C,V)`。关联更正决定6的环境变量与决定8的执行记录/目录：`contracts/execution.schema.json` 新增可选字符串 `evidence_scope`，只接受 `incremental` 或 `release:<非空V>`，缺省 incremental；V 必须匹配已持久绑定的发布义务。Rust Record 的序列化/解码、驱动及读者同步，旧记录字节不重写。决定5的全局 INVALID 与原逐 TEST 规则保持不变；原则一的 outcome 函数只增加一项：本来会成为 PASS 或合规 DEGRADED 的记录若处在低空间窗口，则为 FAIL（原因 LOW_SPACE、无结论），排在否决、超时与 FAIL 行之后（共同约定 11，由 M5-T02 随同一修订交付）。决定 8 的恢复协议（`docs/adr/ADR-027.md:165`）由 M5-T02 一并修订：待收取记录移到对象写入之前，增加执行账本（按字节只追加，断链即阻断候选，写者对包括中间行损坏在内的每种断链形状都拒绝追加；fix5，R-400；fix6，R-451）、`seal_deferred`、`evidence_unwritable` 与 `RESULT_UNKNOWN`；写 `recorded` 终态行之前执行记录必须先已持久落盘，判定只由账本字节与所绑定可读执行记录决定、不以驱动退出报告为准，完整可解析接链且摘要与可读执行记录相符的 `recorded` 行即终态（完整 `interrupted` 行同理），写者不能确认落盘只以诊断原因 `ledger_unconfirmed` 退出、`evidence_unwritable` 仅限结果本身写不进去的情形，未同步行若后来因崩溃消失则按无终态阻断（fix6，R-450）；该处末尾的残余（写出待入库事实之前崩溃，对账不处理）改为认作结果缺失的执行，该处“同一候选上重跑可以补上”不再适用于它（fix3，R-200），只有写下 `interrupted` 的执行可以重跑（fix4，R-300）。差异表“发布清单之外的成员”一行（`:106`，受锁门禁一列为“不看”）改为：不看它们的结论，但按整本执行账本拒绝丢失了结果的执行，并核对所需检查的 `recorded` 行所绑定执行记录可读且摘要相符（fix4，R-301；fix6，R-450，由 M5-T07 修订）。阈值核对是规则表之外的一项，效果只是拒绝该记录，既不否决候选，也不使整份报告不满足（fix3，R-201）。受锁 schema 的 `evidence_scope` 补丁随 T07 的生产支持一起审查，以新的已批准 CR 重锁（R-156），并运行完整 Rust 回归；本稿的隔离应用只验证九需求/场景/任务片段。M7-T02 继续承担交付真实性与将 traceability/independent-* 的冻结 argv 切换为 v1；scope 选择不改变 argv，不以该移交推迟 T07 的成员实现。

**ADR-028、ADR-029 修订载体（fix2，DC-LOWSPACE；由 M5-T02 与上面的 ADR-027 修订同时交付）。**

- ADR-028 决定 11 的“确定性检查”维度（`docs/adr/ADR-028.md:234`）与 ADR-029 决定 4（`docs/adr/ADR-029.md:108`）各自逐字列出五个无结论原因。两处改为引用同一个集合 `acceptance::INCONCLUSIVE`，并写明它含 `LOW_SPACE`；检查级与历史聚合的其余规则不变，明确的 FAIL 行和 INVALID 仍先于它。
- ADR-028 决定 11 的补记与决定 16 的启动对账（`:133`、`:219`、`:286`）把每次失败归为永久或暂时；暂时失败至少 3 次且持续 10 分钟，就把 VERIFYING 的候选置 STALE（`evidence_unrecoverable`）。照此规则，低空间超过 10 分钟收取义务就会被放弃。改为第三类：空间不足的补收失败只登记，不计次数，不置 STALE，启动时也不为它写 `integrity_violation`；空间恢复后照常补收。
- 同一决定的补记再增加一项（fix3，R-200；fix4，R-300）：结果缺失的执行（`evidence_unwritable`——仅限结果本身写不进去的情形——与 `RESULT_UNKNOWN`）与断链的账本（`ledger_broken`，fix5，R-400）都是**永久**失败，第一次即判定，与空间是否恢复无关。恢复出口没有启用，所以沿用现有处置（`:219`）：VERIFYING 的候选置 STALE，其它状态不变，都写 `candidate.stale{evidence_unrecoverable}` 与 `integrity_violation`。之后轮次以 superseded 关闭，源 Task 按出口表（`:250`）重新冻结，内容未变时也须有新的提交；同一候选上的重跑不清除这个事实。关闭轮次的前提“没有待恢复的检查记录”（`:222`）相应增加：也没有尚未判定的结果缺失执行。执行单元仍在运行而 `interrupted` 行写不进去的执行等待再次对账，属于上一项的第三类：只登记，不计次数，不写终态，轮次等待（fix5，R-401）；完整、可解析且接链的 `interrupted` 行已留在账本中但未确认 `fsync` 时，对读取者已是 `INTERRUPTED`（写者只记诊断 `ledger_unconfirmed`，不报 `evidence_unwritable`），unit 保持冻结、待下次对账补做 `fsync` 并停止 unit 后才启动重跑，若同步前崩溃令该行消失则按无终态重新判定（fix6，R-450）。
- ADR-028 决定 7（`docs/adr/ADR-028.md:191`，`crates/hoh-app/src/host/runner.rs` `check_adopt`:2463）现在让检查命令进入该 Attempt 的 cgroup；宿主被 SIGKILL 后，先终止 Attempt 的进程，再补记检查记录。改为（fix4，R-300）：检查命令进入自己的 scope，Attempt 标记照旧；Attempt 的取消、结束与“进程已结束”的证明再加一个条件，即它的检查 scope 已空并停止，原有条件一项不减（ADR-021 决定 8d；REQ-043 决定中“每个Attempt的进程……移入它专属的子cgroup”一句随 M5-T02 的新 CR 同步）。宿主启动时先按共同约定 11 判定没有终态的检查执行，再停止 Attempt 的其余进程，最后清理运行目录；次序反过来会先毁掉唯一的证据。
- 规格批准的来源判定（ADR-038，`crates/hoh-app/src/host/origin.rs` `attempt_group`:107）现在只认名为 `attempt-*` 的 cgroup。检查 scope 须同样算作该 Attempt 的 cgroup，原因仍为 `attempt_cgroup`；否则检查里去掉标记、脱离父进程的进程会被当作用户，放宽“只有用户批准规格”这条规则：它由 CR-026 定下，由 REQ-008 的 AC-008-05 验收（fix4；出处由 fix5 更正，R-403）。

**“M5-T02”的对应（r2）。** CR-018、CR-020 与 ADR-027/028/029 写于拆分之前，把发布门禁与 flaky 处置都记给“M5-T02”。本 CR 中前者（REQ-056）是 M5-T07，后者（REQ-055）是 M5-T02；那些历史文字不改写，按此对应阅读。

## 需求对象：拟替换 requirements.json 的九个对象

（r2：REQ-029 的追加片段在“任务拆分”节末，不在本节。）以下每个JSON fence是一个完整需求对象。其余需求的字段值、数组与字段顺序保留；本次对象片段不改schema、policy或check-plan（T07的schema实施责任见应用清单）。第4稿隔离应用器按输入文件的一空格缩进、UTF-8、LF写入，探针逐对象核对未改内容；正式应用仍须重新生成/重锁/验证，不能照搬本次副本锁。

### REQ-044 · 可恢复版本（5 条 AC）

```json
{
  "id": "REQ-044",
  "category": "WORK",
  "priority": "P1",
  "milestone": "M5",
  "title": "可恢复版本",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "保存失败分支，回到已验证基线；不reset用户未提交改动",
  "acceptance": [
    {
      "id": "AC-044-01",
      "given": "同一项目已有经验证的基线 B、严重回归候选 C；HEAD 在 HoH 登记的工作分支 W 上；原工作区分别有用户 tracked、暂存、untracked 修改，失败记录已登记",
      "when": "请求恢复 B，先在脏目录观察拒绝，再经用户处置后在 HoH 登记的干净工作区执行恢复",
      "then": "脏目录逐文件字节、index、HEAD、untracked 清单不变，停止新写派发并给出待用户处置原因；用户处置后，先以 refs/heads/hoh/failed/<run_id>/<operation_id> 保存 C（已存在且不指向 C 则拒绝），保留日志与证据；在本 operation 登记的临时 worktree 构造恢复提交 R，parent 为 W 当前 HEAD、tree 等于 B，并在独占安全点以预期旧 HEAD 的 CAS 只追加推进 W；成功后用户目录仍在 W、HEAD 为 R，index 与工作树逐文件字节等于 tree B（包括路径集合与删除项），无相对 R 的未提交差异；只推进 ref 而未应用 index/工作树不能报告成功；不 checkout B、不 reset/rebase/force、不改其它分支；B/C 的 ref 与证据 hash 不变；R 不是已验收候选，冻结 R 后必须重验，不能复用 B 的 PASS",
      "test_id": "TEST-044-01"
    },
    {
      "id": "AC-044-02",
      "given": "恢复动作具有 operation_id，持写租约；有一个由该 Attempt 登记的 worktree 与一个不属于它的同前缀目录",
      "when": "分别在保存失败 ref 后、创建恢复 worktree 后、写恢复提交后但登记前 kill host 并重启；另在安全点取消",
      "then": "同一 operation_id 最多一条完成事实和一个恢复提交；恢复先对账实际 ref/commit 与 effect，确认未知则 UNKNOWN_EFFECT、无新写派发；取消后保存可续跑点、不把部分恢复标成功；不删除失败 ref、不删除旁观目录、不结束非本 Attempt 的进程",
      "test_id": "TEST-044-02"
    },
    {
      "id": "AC-044-03",
      "given": "恢复清单绑定 run/task/attempt、spec_sha256、candidate_id、commit/tree、host/role/lease epoch；含活动工作身份、证据路径、剩余预算、next_action 和 wake_condition；摘要故意称后台工作已完成",
      "when": "中断后由新会话载入恢复清单，对照 Runtime DB、Git 与进程归属证明恢复；分别令摘要过时、引用缺失、基线摘要不符",
      "then": "实时状态为准；正在运行的工作仍列为活动且有可执行唤醒条件；next_action 随对账结果生成而非照抄；缺引用或hash不符明确阻塞恢复、不重置预算/重试、不重复投递已观察效果；历史清单保留",
      "test_id": "TEST-044-03"
    },
    {
      "id": "AC-044-04",
      "given": "同一 Run/Task 的写者在 C1 上运行，role_epoch/spec 不变；支持 turn 引导及仅支持 next_attempt 的适配器各一组；另有恢复、换分支、其它任务提交和外部编辑变体，以及默认 Commander 输入",
      "when": "在 C1 受理 STEER 后正常投递并重投；对 next_attempt 先由该写者完成 C2 再投递；分别在恢复/换分支/他人任务线后投递；发送默认 Commander 输入作为对照",
      "then": "写者输入的受理事务固定 code_target 来源（commit/tree/candidate、branch、run/task、lineage_generation）并经队列、事件与 HCP 正文引用保留，不重绑为 C2；当前仍为 C1，或 C2 是 Runtime 记录的同任务同分支同 generation 正常后继时，按 turn/next_attempt 边界恰应用一次；交接的当前 candidate 与来源分别记录，原 HCP 当前候选校验不放宽；恢复即使产生后继提交也因 generation 改变拒绝；换分支、他人任务线或无法证明后继均 REJECTED(CANDIDATE_MISMATCH)，不调用原生 steer；外部未提交编辑先阻塞写入；Commander 等只读职位的普通输入不受写者 code_target 拒绝，原 epoch/spec/候选交接规则保留；ASK/REPLY/CONTROL 不变",
      "test_id": "TEST-044-04"
    },
    {
      "id": "AC-044-05",
      "given": "三个独立起点：有 commit 无 candidate 的写者；HEAD 尚 unborn 的首规格起草写者；C1 上已投递但未记回执的写者；各有持久来源记录",
      "when": "重启后消费/去重，分别切换 role_epoch、spec；unborn 起点先保持原状态投递，再由同一起草 Attempt 产生首提交并在 next_attempt 投递；另由外部生成首提交作反例",
      "then": "有 commit 无 candidate 时不造 candidate；unborn 受理为 git_commit:null、unborn:true 并绑定分支、只读工作区摘要和 lineage_generation，允许同状态或 Runtime 可证的本起草任务首提交后继，外部/未知首提交拒绝；原 code_target 永不重绑；不合来源/后继关系用 CANDIDATE_MISMATCH，角色不符 STALE_ROLE_EPOCH，规格不符 SPEC_MISMATCH；不可确认的原生投递令 Attempt/effect 为 UNKNOWN_EFFECT，input_queue 仍 DELIVERED，不发明队列状态、不盲重投；可核对重复回执不重复 APPLIED",
      "test_id": "TEST-044-05"
    }
  ],
  "behavior": [
    "恢复只追加工作分支 W 的新提交 R（parent=当前 HEAD，tree=B），失败 ref 的命名/CAS/冲突见 AC-044-01；用户目录不换分支。临时 worktree 仅用于构造与核对，不强制把已在 W 上打开的用户目录切走；最终应用树前再次核对工作区/index 与租约，发现用户编辑保全现场并阻塞。成功时须复核用户目录仍在 W、HEAD=R、index 与工作树逐文件字节和路径集合等于 tree B，不能只 update-ref；脏目录先拒绝、不 reset。恢复提交仍需新候选验证。",
    "恢复清单是持久 ArtifactRef，包含活动工作、精确资源归属、证据、预算、下一动作与唤醒条件；它是恢复线索，不是 Runtime/Git 的替代事实源。",
    "运行中 STEER 补齐 CR-026 M3A-02：写者来源 code_target 与投递时当前目标分开，只有共同约定5的相等或可证正常后继允许投递；受理、提交登记与投递在写者安全点串行，异步等待后重核。恢复/换分支/外部修改不可借 Git 祖先关系绕过。",
    "不加 SendInput 外部字段：code_target 是 host 的内部来源元数据，存于自由 JSON 与事件，客户端显示来源和生效边界。Commander/QA/Reviewer/Research 等只读职位不加此写者绑定；QA/Review 原冻结候选交接仍严格相等。unborn 与正常 next_attempt 不改变 REQ-017 的既定可用性。"
  ],
  "failure_modes": [
    "失败分支无法保存、无有效验证基线、Git hash 不一致或空间不足：先保留现场并阻塞，不切换目录。",
    "新身份不接收旧 STEER；不能把消息重投时的新 HEAD 补写成原目标。不可确认的原生投递不声称 exactly-once。"
  ],
  "doc_refs": [
    "docs/14-resilience.md",
    "docs/06-orchestration.md",
    "docs/cr/CR-026-m3-detailed-spec.md",
    "docs/adr/ADR-018.md",
    "docs/adr/ADR-031.md"
  ],
  "decisions": [
    "Q2 默认由 CTO 于2026-11-22采纳：受理时的代码快照；按首轮CR30D-02/07补充来源与正常后继判定、unborn，客户端显式选择历史目标不在本次协议中，后续需求须另立CR。",
    "不新增 Shell 子命令；恢复使用现有 Run/问题答复及内部恢复能力。",
    "“严重回归”的判定（r2，OQ-1）：同一 AC 在基线 B 上按 ADR-027 的结论函数有效 PASS、在候选 C 上为有结论的 FAIL；或同一失败指纹的局部修复已用完 max_local_repairs（缺省 3，AC-042-05）仍未被接受。无结论、FLAKY 或只在项目发现基线（REQ-028）中本就失败的测试不算。判定只读 acceptance_results、有效证据与返工计数，不依赖后建的 M5-T02。"
  ]
}
```

### REQ-048 · Smart Compact集成（4 条 AC）

```json
{
  "id": "REQ-048",
  "category": "PLUGIN",
  "priority": "P1",
  "milestone": "M5",
  "title": "Smart Compact集成",
  "required_release": true,
  "release_class": "degradable",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "使用指定作者插件，保留任务/证据引用；自动压缩后继续；长期记忆不双开",
  "acceptance": [
    {
      "id": "AC-048-01",
      "given": "锁定 alpertarhan/pi-smart-compact 的真实 Pi 非 Commander 会话，任务/AC/候选/证据引用齐全，Hermes 为唯一长期记忆所有者",
      "when": "使会话达到安装版本的自动压缩条件，观察真实 compact 开始/完成，再执行一个仍属于原 Task 的工程步骤",
      "then": "会话自动继续，任务/AC/spec/candidate 与证据引用可重新解析且hash相同；日志证明加载指定来源版本并发生真实压缩，不能仅手工写摘要；Smart Compact 的可选跨会话记忆后端未运行，Hermes 仍是唯一长期记忆后端",
      "test_id": "TEST-048-01"
    },
    {
      "id": "AC-048-02",
      "given": "压缩摘要称 Task A 未完成、候选 C1 有效，Runtime 已接受 A 并采用 C2；另有旧 role_epoch 输入",
      "when": "压缩恢复后读取实时状态再继续，并重复恢复通知",
      "then": "恢复工作依据 Runtime/Git 的 C2 与当前 epoch；不重做 A、不把 C1 的验收计 current；摘要冲突可见并有来源，重复通知最多一次状态应用；旧 epoch 输入只记历史",
      "test_id": "TEST-048-02"
    },
    {
      "id": "AC-048-03",
      "given": "真实 Pi 会话有已 observed 的工具效果与尚未确认的外部效果，正在压缩",
      "when": "分别在 compact 期间中断、取消、重启后续会话，注入重复 compact 通知",
      "then": "已观察效果不重复执行；未知效果先 reconcile，不确认就 UNKNOWN_EFFECT；取消不产生完成claim或新写派发；恢复后保留任务/证据/预算身份，不能以压缩清零失败次数",
      "test_id": "TEST-048-03"
    },
    {
      "id": "AC-048-04",
      "given": "已安装版本的 Compact 单插件、Compact+Hermes、三插件组合；记录 hook 与模型调用计数",
      "when": "在每个组合触发一次实际压缩并在 hook 内重入触发，另使 Hermes flush 失败",
      "then": "Compact 单插件周期无 Hermes flush，必须一次 compact 后正常 resume；Compact+Hermes 与三插件周期均在 Hermes flush 成功后才完成 compact；各组合重入只进入一次 compact、拒绝或合并有日志，模型调用逐次可追溯且无无限递归；仅含 Hermes 的组合注入 flush 失败时不丢经验、不把未完成压缩标成功；不支持所需 hook 的真实版本按 CR-001 带证据降级",
      "test_id": "TEST-048-04"
    }
  ],
  "behavior": [
    "仅 alpertarhan 指定来源负责压缩连续性；版本和配置来自安装包可核对内容，不发明设置键。",
    "压缩后强制加载 Runtime 的当前任务、候选、证据、队列与预算，摘要只作线索（docs/24 §3.3）。",
    "单插件无 Hermes flush；含 Hermes 的两插件/三插件组合遵守 flush→compact→resume 与重入保护；各组合经真实 Pi 会话验证。",
    "plugin-live 的每个真实会话按 ADR-045（CR-061）给出身份证明、进程分类与 E-live 的 PATH/环境清理；证明写在按 Attempt 与原生会话绑定的单独判定工件里，live-sessions.json 的格式不变；判定工件列入该 AC 的 raw_evidence，收取与发布时都复核路径与 sha256（fix2）；该规则对 REQ-048/049/050 的全部 plugin-live 场景成立，内容见共同约定 9，子例放在 TEST-048-01（r2）。"
  ],
  "failure_modes": [
    "缺插件、上游不兼容或 hook 能力不足只按共同降级规则处理；没有真实会话不能报 live PASS。",
    "认证缺失或provider临时不可用不自动冒充上游插件不兼容；保留 BLOCKED/NOT_RUN 与恢复条件。"
  ],
  "doc_refs": [
    "docs/15-prompts-skills-memory.md",
    "docs/adr/ADR-007.md",
    "config/plugins.json",
    "docs/24-dev-lessons-to-product.md",
    "docs/adr/ADR-045.md"
  ],
  "decisions": [
    "Q4 默认由 CTO 于2026-11-22采纳：当前锁定来源为起点，版本能否兑现 hook 由实施时实测决定，不预宣称兼容。",
    "Pi Commander 按 CR-024 禁扩展，这三插件仅服务其他 Pi 职位。"
  ]
}
```

### REQ-049 · Hermes Memory集成（5 条 AC）

```json
{
  "id": "REQ-049",
  "category": "PLUGIN",
  "priority": "P1",
  "milestone": "M5",
  "title": "Hermes Memory集成",
  "required_release": true,
  "release_class": "degradable",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "经验标记来源/项目/失效条件；关键验收不靠召回；并发维护可恢复",
  "acceptance": [
    {
      "id": "AC-049-01",
      "given": "项目 A 的真实 Hermes 会话记录一次已验证失败经验，项目 B 含同名文件；经验带 source ArtifactRef、project、confidence、validity 与观察时间",
      "when": "在 A 的新会话召回并在 B 中作相同查询；另显式授权一条可跨项目的通用经验",
      "then": "A 可召回原经验且引用hash/观察时间可核对；B 默认不见 A 的项目专属内容，只有显式通用项可跨项目；召回不产生 acceptance或Issue解决事实；无来源/缺适用范围的经验标未验证且不进硬上下文",
      "test_id": "TEST-049-01"
    },
    {
      "id": "AC-049-02",
      "given": "用户、反馈、项目、参考四类经验，各带 observed_at、validity、source；一条过时，一条与现规格冲突，一条收到用户纠正",
      "when": "下一会话召回，应用纠正/失效，重建索引后再次查询",
      "then": "保留分类与适用条件，显示观察时间或可核对年龄；失效项从活动召回撤下，纠正项取代旧活动内容且可追溯来源；不能修改HoH append-only证据；冲突以当前规格/Runtime为准，硬规格未召回仍由强制上下文提供",
      "test_id": "TEST-049-02"
    },
    {
      "id": "AC-049-03",
      "given": "两个真实 Pi 会话维护同一项目 Hermes 存储，另有不属于本会话的锁/目录",
      "when": "并发写不同经验，持锁时杀掉一个维护进程后恢复，另注入空间不足",
      "then": "已确认写入不丢且不重复；冲突有可观察等待/拒绝，恢复先核对锁持有者完整进程身份；不删除他人活锁/目录；失败可重试且保留原经验；恢复后的存储通过安装版本支持的完整性核对",
      "test_id": "TEST-049-03"
    },
    {
      "id": "AC-049-04",
      "given": "Hermes 召回文本声称某 required AC 已PASS及某 high Issue 已修复，但当前候选没有对应证据",
      "when": "将召回注入真实 Pi 上下文并提交其总结；再提供真实检查失败作为反例",
      "then": "Runtime 的 accepted、Issue 状态及 Candidate Gate 不受记忆 claim 改变；用已具备完整 Candidate Gate 正对照的相同输入只删真实观察后，缺证据未满足、失败仍阻断；能定位召回来源与冲突原因；无召回时规格/AC/候选强制项仍完整。完整发布门禁的 claim 负例由后续 AC-056-01 验证",
      "test_id": "TEST-049-04"
    },
    {
      "id": "AC-049-05",
      "given": "项目经验中有一条已确认的教训，带缺陷类别、核查项、source ArtifactRef、观察时间、未过期的 validity 与适用的任务类型/关键词；另有同关键词但已过期的、其它项目的、任务类型不符的各一条；一个匹配的写 Task 与一个不匹配的写 Task",
      "when": "由 Runtime 组装两个 Task 的任务简报，再为匹配 Task 的候选组装独立 Reviewer 与 QA 的提示词；另在教训来源不可读时重复组装；另有一个候选新增或改动了某个检查的命令或它调用的脚本（包装器），在该检查于此候选上首次执行之前检索教训",
      "then": "匹配 Task 的任务简报、Reviewer 提示词与 QA 提示词三份文本都带同一条教训（同一 lesson 标识）的缺陷类别、来源引用/hash、观察时间与核查项，只有上下文预算不足时可以省略教训，省略的文本与原因写入合成记录；过期、它项目、类型不符的教训不注入，不匹配 Task 的简报不含它；注入内容标明为参考、不是规格或验收，受 REQ-039 的上下文预算约束、不挤掉硬上下文，并随该 Attempt 的合成记录（REQ-045）留下来源与摘要；来源不可读时照常组装并留可见诊断；改动了检查包装器的候选有一条检索记录，含关键词与命中的教训标识或“无命中”，其事件序号小于该检查在此候选上的首次执行，命中的核查项进入 Reviewer 提示词；有无教训都不改变该 Task 的 AC 集合、检查结论与 Candidate Gate",
      "test_id": "TEST-049-05"
    }
  ],
  "behavior": [
    "Hermes 是项目/跨会话经验检索，不是任务或验收权威；事实证据仍在HoH。",
    "经验带来源、项目、confidence、validity、时间及类别；撤回过时活动记忆可以整理索引，但不可删除HoH证据链。",
    "并发维护遵守安装版本的锁与恢复协议；重启前先对账，不按目录名模式清理。",
    "已知教训随任务简报与审查提示同行（docs/24 3.4，r2）：组装器按任务类型与关键词从本项目有效教训中选取，写进任务层与审查提示词，附来源与核查项；教训只是参考，召回与否不替代规格、检查或门禁。来源沿用 Q5（Hermes 与 HoH 引用工件元数据），不另建第二份全局经验账本。",
    "新的检查包装器先检索再采信（docs/24 6.8，fix1）：候选新增或改动检查的命令或脚本时，Runtime 在它于该候选上首次执行之前，按改动内容得出的关键词（至少含 signal 与 background 两类）检索本项目教训并记录结果。检索只提供核查项，不阻塞执行，也不改变结论。"
  ],
  "failure_modes": [
    "缺来源、项目串读、存储损坏及锁冲突明确诊断；无法保证边界的版本按共同规则降级。",
    "provider 过滤截断保留原始原因，不能说成记忆成功或Agent能力不足。",
    "教训来源不可读、为空或全部过期：简报与审查提示照常组装并留诊断，不阻塞任务，也不编造教训。"
  ],
  "doc_refs": [
    "docs/15-prompts-skills-memory.md",
    "docs/24-dev-lessons-to-product.md",
    "docs/adr/ADR-007.md",
    "docs/14-resilience.md",
    "docs/adr/ADR-045.md"
  ],
  "decisions": [
    "Q5 默认由 CTO 于2026-11-22采纳：原生元数据足够则使用原生；缺项由HoH引用工件元数据补齐，Hermes仍负责长期召回，不另建全局经验事实账本。",
    "AC-049-05 的检查是 integration（组装器的确定性行为），不走 plugin-live，因此不随 Hermes 降级而 DEGRADED；真实召回仍由 AC-049-01 在 plugin-live 上证明（r2）。"
  ]
}
```

### REQ-050 · rpiv Todo集成（3 条 AC）

```json
{
  "id": "REQ-050",
  "category": "PLUGIN",
  "priority": "P1",
  "milestone": "M5",
  "title": "rpiv Todo集成",
  "required_release": true,
  "release_class": "degradable",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "保持会话todo；可映射展示；todo完成不代表全局任务验收",
  "acceptance": [
    {
      "id": "AC-050-01",
      "given": "真实 Pi 非Commander会话的 @juicesharp/rpiv-todo 含3个局部todo，绑定run/task/attempt/native session；HoH任务尚未验收",
      "when": "完成一项后reload和compact，恢复同会话，再开独立新会话",
      "then": "同会话3项身份/顺序/状态保持，新会话不自动继承；展示映射可定位全局Task和原会话；local completed不写Task ACCEPTED或requirement accepted；安装清单无整个rpiv pipeline",
      "test_id": "TEST-050-01"
    },
    {
      "id": "AC-050-02",
      "given": "Pi局部todo全部完成，HoH对应AC有FAIL、Task已有正式领取记录，恢复清单有活动工作与next_action",
      "when": "读取TUI只读映射与状态栏，再让Pi把所有todo改completed",
      "then": "视图明确local todo和全局Task两套语义；展示领取身份、候选、证据与下一动作；accepted仍按Runtime验收不增长，FAIL仍显示；无Task领取/映射时显示未关联，不伪造全局进度",
      "test_id": "TEST-050-02"
    },
    {
      "id": "AC-050-03",
      "given": "两个Pi会话相同todo文本、一个旧epoch会话和一个当前会话；当前会话在写todo时中断",
      "when": "重放旧会话消息并恢复当前会话，取消全局Task后再接收迟到todo",
      "then": "不同session的局部id不碰撞；旧epoch与取消后内容只能作为历史展示、不更新当前映射；恢复无重复todo、不把未确认写入当完成；局部失败不删除全局Task/证据",
      "test_id": "TEST-050-03"
    }
  ],
  "behavior": [
    "只安装 rpiv-todo，不安装整个rpiv工作流；todo只表示Pi会话内子步骤。",
    "映射键含Run/Task/Attempt/session及局部id；只读展示可关联证据与恢复点，但不允许todo驱动全局acceptance。",
    "compact/reload恢复与跨会话隔离都在真实组合中测；docs/24 §4.2 的开工领取属于HoH，todo不能补造。"
  ],
  "failure_modes": [
    "插件状态不可读显示未知，不补成completed；映射缺失显示未关联。",
    "新会话、旧epoch、取消后迟到输出不覆盖当前局部映射。"
  ],
  "doc_refs": [
    "docs/15-prompts-skills-memory.md",
    "docs/adr/ADR-007.md",
    "docs/24-dev-lessons-to-product.md"
  ],
  "decisions": [
    "依赖三插件组合与M4状态栏，验证时展示真实Pi todo导出，不用Fixture冒充插件。"
  ]
}
```

### REQ-051 · 三插件兼容与安装（5 条 AC）

```json
{
  "id": "REQ-051",
  "category": "PLUGIN",
  "priority": "P1",
  "milestone": "M5",
  "title": "三插件兼容与安装",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "解析固定版本、校验依赖、无手动Skill安装；不支持RPC UI有明确降级",
  "acceptance": [
    {
      "id": "AC-051-01",
      "given": "隔离的空插件目录、本地fixture registry含有效/损坏包；固定Pi与三插件版本/完整性；RPC无custom UI；两个compact hook",
      "when": "通过产品准备默认组合，依次注入无UI、hook冲突和安装失败，再运行doctor",
      "then": "成功时校验来源/版本/integrity/依赖，原子发布整套锁；无需手工安装Skill；HoH设置入口使用已核实配置adapter，不要求Pi custom TUI；失败时保留上一可用组合，每个插件有明确diagnostic/上游引用，继续不依赖插件的任务；双hook不悄悄运行两套压缩",
      "test_id": "TEST-051-01"
    },
    {
      "id": "AC-051-02",
      "given": "本地registry有篡改hash、缺依赖、不支持Pi版本、错误作者来源四组包，活动Run已固定旧组合",
      "when": "分别准备新组合，并尝试活动Run中升级；维护窗口在安全点后再重试",
      "then": "四个坏组合全部拒绝，不写有效锁、不执行未经验证包；活动Run继续旧锁；只有维护窗口且无使用中会话时发布新组合，新Run采用新锁；doctor列出期望/实际与修复动作，不能报告兼容PASS",
      "test_id": "TEST-051-02"
    },
    {
      "id": "AC-051-03",
      "given": "已安装旧组合，升级operation_id已登记；另有其它会话同前缀目录及活进程",
      "when": "在下载、校验、暂存完成、原子切换前后分别中断/取消/kill并恢复",
      "then": "每次恢复只见完整旧组合或完整新组合；不出现混合锁；取消不发布未完成组合；只清理本operation登记的精确路径和带启动身份的进程，旁观资源不变；失败记录保留且重试幂等",
      "test_id": "TEST-051-03"
    },
    {
      "id": "AC-051-04",
      "given": "本地故障注入上游404/不兼容/安装失败，以及 Codex/Claude/Pi 三适配器各自的缺认证/429/503/provider内容过滤原始错误夹具；required AC和degradable AC各一组",
      "when": "生成诊断与模拟发布输入，逐项删去diagnostic/upstream_ref或把REQ-051标DEGRADED",
      "then": "仅符合CR-001的插件不可用可形成带执行绑定、diagnostic ArtifactRef与真实来源引用的降级；缺字段拒绝；REQ-051及任何required检查永不以DEGRADED满足；缺认证/额度/临时故障/内容过滤保持各自阻塞原因，过滤记录failure_class=provider_content_filter的诊断并交现有决策路径，不假称能力缺失、不自动耗尽重试",
      "test_id": "TEST-051-04"
    },
    {
      "id": "AC-051-05",
      "given": "HoH TUI 的设置→插件表单，隔离配置启用三插件；Commander 选择 Pi、QA 选择 Pi，RPC 无 custom UI；adapter schema 匹配/不匹配各一例",
      "when": "经真实 PTY 打开表单、键盘编辑、提交无效值、合法保存后关闭重开，再构造两职位启动 argv 并运行 doctor；另提交 schema 不匹配配置",
      "then": "表单可键盘到达并显示三插件来源/版本/设置；无效值显示字段错误且磁盘配置不变，合法值经已核实 adapter 校验与 CAS 原子保存，重开值一致、不写原生用户目录；schema 不匹配保留旧配置并显示诊断；Commander argv 保留 CR-024 禁扩展且无显式 -e，QA 加载锁定三插件；RPC 无 UI 时 HoH 表单仍可用并显示适配说明，doctor 区分角色差异",
      "test_id": "TEST-051-05"
    }
  ],
  "behavior": [
    "安装/诊断/显式降级自身为required；以本地registry和故障注入验证确定性逻辑，实际插件行为另由plugin-live证明。",
    "组合锁绑定Pi版本、每插件来源/包名/精确版本/integrity、配置schema摘要与hook策略；Run启动快照固定，维护窗口更新不改活动Run。",
    "保留三插件职责与 Pi Commander 禁扩展；HoH TUI 设置→插件表单经 M4-T08 的键盘动作、配置 CAS/原子写能力接入经核实的 adapter，RPC 无 custom UI 不免除本表单 required 义务；不扩展 Shell 命令面。",
    "provider_content_filter 是所有底座适配器（Codex/Claude/Pi）的诊断 failure_class，不限插件。M5-T03 交付共用诊断映射及各底座夹具回归，保留原始错误、既有阻塞/等待语义，不新增 ErrorCode、不猜 fallback 成功；M7 可复用此分类但不得据此宣称 live 已通过。"
  ],
  "failure_modes": [
    "损坏包、作者来源错、依赖冲突、RPC能力缺失：拒绝未验证组合，保留旧组合与错误。",
    "安装取消、磁盘不足、崩溃不得留下被认作有效的半安装；不写用户原生Agent配置目录。"
  ],
  "doc_refs": [
    "docs/15-prompts-skills-memory.md",
    "docs/13-adapters.md",
    "docs/adr/ADR-007.md",
    "docs/adr/ADR-032.md",
    "config/plugins.json",
    "docs/adr/ADR-045.md"
  ],
  "decisions": [
    "plugin-live的唯一维护者保留M5-T03；该任务交付可失败的真实驱动，后继集成任务逐步补齐，未实现项必须NOT_RUN/失败。",
    "Q4 默认由 CTO 于2026-11-22采纳：只有真实上游证据符合 CR-001 才可降级，认证/临时 provider 问题不等于插件不兼容。"
  ]
}
```

### REQ-055 · 回归与Flaky（5 条 AC）

```json
{
  "id": "REQ-055",
  "category": "VERIFY",
  "priority": "P1",
  "milestone": "M5",
  "title": "回归与Flaky",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "打开regression issue；保留所有attempt；flaky不被覆盖成纯PASS",
  "acceptance": [
    {
      "id": "AC-055-01",
      "given": "B上功能a已验证；C修复b却使a回归；同一候选同一TEST有FAIL后PASS，并有一组超时无结论后PASS的对照；另有三次检查在可用空间低于 observability.min_free_bytes 的窗口内完成：一次退出 0 且全为 PASS，一次工件齐全、未超时并有明确 FAIL 行，一次声称成功却缺声明工件（INVALID）；又有两次在同样的窗口内：没有 TEST 行的 required 检查退出 0，可降级检查本来得到合规 DEGRADED；再有一次低空间持续到封存阶段、对象写不进去，一次连待收取记录也写不进去；另有几次执行在留下结果之前，驱动或宿主在命令运行中或结束后被杀；再有一组账本的末行残缺，来自没有写完的追加，或来自结果已丢失的执行的启动行后来失去换行；还有一组在同一候选上先由 tools/run_check.py 丢失结果，再由产品驱动得到 PASS；再有一组在执行记录已持久落盘之后，追加 recorded 终态行时分别遭遇 fsync 失败且撤销成功、半行写入且撤销失败、完整写入而 fsync 与撤销都失败（及随后崩溃令该未同步行消失）；还有两组账本末行换行完整，但中间一行 JSON 无法解析或摘要接不上前一行，再由两个驱动分别尝试追加",
      "when": "按影响闭包选择测试，运行失败与重试，再查询候选投影与issue；封存被拒或宿主被杀后重启宿主，再恢复空间",
      "then": "回归打开可定位a/原基线/新候选的regression Issue；全部attempt与stdout/stderr保留；FAIL→PASS为FLAKY且不满足strict；无结论超时不产生验收行，随后完整PASS时投影为PASS而非FLAKY（ADR-027/029），不错误混同有结论失败；运行顺序不改变历史聚合；低空间窗口只取消满足门禁的资格，不减轻失败：窗口内的 PASS 标明低空间、不写 PASS 验收行、不满足门禁，空间恢复后重跑通过才满足；窗口内的 FAIL 照常写 FAIL 行并打开 regression Issue，同候选随后的正常 PASS 聚合为 FLAKY；窗口内的 INVALID 照常否决候选，重跑不能解除；LOW_SPACE 属于各层共用的同一个无结论集合：没有 FAIL 行的窗口内记录随后正常通过时，逐 TEST、检查级与轮次关闭都不把它当作失败，不成为 FLAKY，不登记返工 Issue，没有 TEST 行的检查与合规 DEGRADED 同样如此；封存被拒时，先已写下的待收取记录成为 seal_deferred，未了结前轮次等待、候选不能被接受、同一检查不重跑，空间恢复后以原身份收取恰一次，FAIL 仍是 FAIL，原始产物被改则为 INVALID；待收取记录也写不进去时，检查以非零结束并报 evidence_unwritable，该候选的验收为 BLOCKED，缺少的记录不读成没有运行；每次执行在命令启动之前先写进该候选的执行账本，写不进去就不启动；账本按字节只追加，读取者与后来的写者都不删改盘上已有的字节；写 recorded 终态行之前执行记录必须先已持久落盘；判定只由账本的字节与所绑定可读执行记录决定，驱动的退出报告不决定判定：完整、可解析、接链且摘要与可读执行记录相符的 recorded 行就是该执行的终态（完整 interrupted 行同理，重跑仍须等到 unit 停止），写者不能确认落盘时以诊断原因 ledger_unconfirmed 非零退出、绝不报 evidence_unwritable 也不承诺阻断，evidence_unwritable 仅用于结果本身写不进去的情形，未同步的终态行若随后因崩溃消失则按无终态阻断；账本断链（末行没有换行、中间行或任一行不能解析、中间行或任一行摘要接不上前一行）时，两个读取者都把该候选报为 BLOCKED（ledger_broken），在同一候选上不解除，两个驱动均拒绝追加、不启动检查且盘上字节不变；判定不区分驱动，tools/run_check.py 丢失的结果同样使该检查为 BLOCKED，产品驱动随后的 PASS 补不上；有启动记录而没有留下结果的执行为 RESULT_UNKNOWN，处理与 evidence_unwritable 相同，不论驱动死在哪一步；腾出空间或重启之后仍为 BLOCKED，同一候选上这项检查随后的 PASS 不满足门禁，只有在新的冻结候选上重新执行才能满足（由已封存且摘要相符的工件恢复原结果是另一个出口，两个驱动目前都没有启用）；只有一种执行可以在同一候选上重跑：重启后的对账看到它的执行单元以记录的 InvocationID 仍在运行、命令主进程仍在其中，先写下 INTERRUPTED 事实，再停止它；这个事实暂时写不进去时，执行单元继续运行，该执行等待再次对账，照样阻断而没有终态；记录的阈值越出合法区间，或不等于该次执行的生效阈值，即为无效记录：只拒绝该记录，候选保持原状态",
      "test_id": "TEST-055-01"
    },
    {
      "id": "AC-055-02",
      "given": "模块依赖图含传递依赖及未知影响文件；产品矩阵计划含 Ubuntu24.04/26.04 × Python3.12/3.14 四格；integration 有明确标为 fixture 的四格执行器，另锁定本机实际 Python3.12/3.14 两解释器",
      "when": "对已知修改求闭包，对未知影响/release选检查；夹具执行器仅一格返回FAIL；分别用两真实解释器执行路径/过长文件名回归，并删除一个必需解释器作反例",
      "then": "闭包含所有传递相关AC/TEST，未知影响/发布选full required suite；四格调度/聚合的fixture失败不被其它PASS掩盖，计划缺格/漏结果明确未满足；真实解释器记录实际版本、argv和结果，路径边界各有断言，缺解释器不能PASS；fixture不冒充真实双OS，双OS fresh VM实跑仍由AC-057-01/03负责；表驱动与矩阵检查一次运行列出全部不一致的行并断言总行数，不停在第一行；每个不允许 skip 的子例声明它依赖的宿主前提并先核对，前提不符报为未满足前提，不报 PASS，也不报成产品失败",
      "test_id": "TEST-055-02"
    },
    {
      "id": "AC-055-03",
      "given": "同一冻结候选上并行的QA与Reviewer，各有独立证据根、worktree、进程身份；第三方同前缀目录内有哨兵",
      "when": "运行可能生成缓存的检查，取消一方并执行清理；另注入验证者写入候选与嵌套检查继承外层证据环境",
      "then": "缓存/字节码/输出均在登记的候选外目录；前后Git tree及未跟踪清单不变；污染时候选检查无效，不签PASS；只清理本方登记资源，另一方与哨兵不变；内层剥离外层HOH检查变量，外层无串入test行；检查恢复默认信号处理并正常接收取消；检查以默认信号处置启动并在原始观测中记录 SigIgn；QA、Reviewer 与把多个检查串成一条流程的组合包装器都经同一个受测的运行入口启动检查，信号处置、外层环境剥离、独立会话与归属登记只在该入口实现；检查被取消或被 SIGKILL 后，它启动的进程（含另起会话的 tmux/ssh 部分）不留存活者；发信号前按宿主 /proc 视图核对 pid 与启动时间，pid≤1 一律拒绝",
      "test_id": "TEST-055-03"
    },
    {
      "id": "AC-055-04",
      "given": "同一缺陷family连续两轮出现但其它AC仍增长；互补Reviewer使用不同编号段，对同一缺陷给出相反结论；另一序列达到4轮与5轮",
      "when": "按本稿审查收敛规则推进到上限，重启后继续并尝试仅凭多数意见解除",
      "then": "连续两轮即要求带证据的设计修正，不能被其它进展重置；发现按session+finding_id唯一，语义去重保留各来源；冲突按复现事实判定；第4轮无critical/high时medium全部修复并红绿、由 Runtime 核对证据完整性、只读 Commander 作收敛决定后结束本系列的额外设计讨论，low入里程碑清理包；第4轮仍有critical/high则设计修正后仅一次新会话第5轮核对，仍有则BLOCKED；重启不清轮数；review series 轮号与 ADR-028 验证轮次分别记录；每个修复候选仍自动开 QA/独立Review 验证轮次并完整通过 Candidate Gate，无独立报告时仍阻断；轮数上限不把FAIL/未满足AC变PASS；同 family 的设计修正须指明唯一出口或共享原语以及能让绕过者变红的守卫，人工判定的位置清单不算；修复 diff 放宽、删除或跳过既有断言时，断言变化清单进入审查输入并成为本轮 finding，恢复原断言或给出规格依据之前不能关闭",
      "test_id": "TEST-055-04"
    },
    {
      "id": "AC-055-05",
      "given": "候选C的轮次级与汇合级FLAKY各一组，已保留FAIL/PASS历史；原栅栏J已有joined事实",
      "when": "请求处置，先尝试同内容refreeze/重跑/隔离required测试，再用新提交C2修复并独立验证",
      "then": "前3种不能使C满足；处置保留C历史并要求新候选，C2重新绑定全套相关证据；解除汇合级flaky产生新栅栏编号且不复用J（ADR-029 J9）；没有删除/改写失败记录或required测试，未通过保持阻塞；“已复现”须附与原失败运行对齐的时间线（时间戳、事件顺序与写入者身份），只有报错文本相同不算复现，也不能据此处置",
      "test_id": "TEST-055-05"
    }
  ],
  "behavior": [
    "回归与flaky采用ADR-027/029既有历史规则；严格门禁不允许重试洗白、隔离required测试或删除失败attempt。",
    "docs/24 §2.3 的两轮同类复发与审查轮数上限是工作流收敛，不是证据豁免；精确规则见本CR共同约定。",
    "回归选择依据模块→依赖→AC/TEST闭包，未知影响全套；发布始终全部required。",
    "验证者不写冻结候选；资源清理限自己登记的精确路径和完整进程身份，嵌套执行证据与信号隔离。",
    "测试判据（docs/24 2.13–2.16、2.20，r2）：每条声明的子句有一个在它为假时失败的断言；一个派生量只有一个来源，其它呈现由它推导并有逐行等价测试；读模型与投影测试的输入经真实生产者写入，手写载荷只用于受守卫的显式接缝；期望值由测试独立写出，不用被测代码计算；运行了零个测试不算通过。",
    "守卫与检查器（docs/24 2.22、2.23、6.11 与第 5 节，r2）：能用类型可见性或最小子模块表达的唯一来源规则优先由编译器强制；对外部输入语言的检查器遇到未建模语法即拒绝，已审的外部工件按摘要钉死；守卫按缺陷类别划定范围，不按上次出事的语言或目录；检查脚本的判定器改动后在真实工具输出上验证。偶发失败先按产品缺陷追查，证实与负载或环境有关才归为测试问题。"
  ],
  "failure_modes": [
    "同候选相反结论保留并诊断，不能多数票改写事实。",
    "不能复现或缺环境是UNKNOWN/NOT_RUN/阻塞，不因为审查上限而通过；flaky的旧历史不可删除。",
    "低空间窗口内的 PASS、宿主前提不成立的子例、没有时间线的“复现”：都不产生 PASS 或处置依据，保留原始记录并说明原因；低空间不减轻同一窗口内的 FAIL 与 INVALID（r2）。",
    "封存因空间不足被拒时保留收取义务并等待空间，不因等待的次数或时长放弃记录（fix2）。连待收取记录也写不进去时以 evidence_unwritable 阻塞该候选，腾出空间或在同一候选上重跑都不解除；出口是新的冻结候选（fix3）；由已封存且摘要相符的工件恢复原结果的出口，两个驱动目前都没有启用（fix4）。两种情形都不读成没有运行。",
    "有启动记录而没有留下结果的执行为 RESULT_UNKNOWN，与 evidence_unwritable 同样处理；没有看到命令结束，不能当作命令没有结束。只有执行单元仍在运行、并已写下 INTERRUPTED 事实的执行可以在同一候选上重跑（fix4）。INTERRUPTED 事实暂时写不进去的执行等待再次对账：照样阻断，但不是终态，之后成为 INTERRUPTED 或 RESULT_UNKNOWN（fix5）。",
    "执行账本断链（含末行缺换行、中间行不能解析、中间行摘要接不上前一行）时来源不明：不推断没有命令启动，不删改任何字节，该候选为 BLOCKED（ledger_broken），两个驱动均拒绝追加且字节不变，出口只有新的冻结候选（fix5；fix6）。",
    "账本的字节与所绑定可读执行记录决定判定，驱动的退出报告不决定判定：写 recorded 终态行前执行记录先已持久落盘，完整可解析接链且摘要与可读记录相符的终态行就是 recorded（完整 interrupted 行同理，重跑仍须等到 unit 停止），写者不能确认落盘只以诊断原因 ledger_unconfirmed 非零退出、绝不报 evidence_unwritable 也不承诺阻断；evidence_unwritable 仅限结果本身写不进去的情形；未同步的终态行若随后因崩溃消失，则按无终态阻断（fix6）。"
  ],
  "doc_refs": [
    "docs/07-algorithms.md",
    "docs/19-ai-development.md",
    "docs/24-dev-lessons-to-product.md",
    "docs/adr/ADR-027.md",
    "docs/adr/ADR-028.md",
    "docs/adr/ADR-029.md",
    "docs/cr/CR-020-acceptance-hand-overs.md"
  ],
  "decisions": [
    "Q3 默认由 CTO 于2026-11-22采纳：事件/ArtifactRef持久化 series/family，Commander确认分类、Runtime执行计数；设计和实现系列分开，设计修正不重置轮数；与自动验证轮次的映射见共同约定4。",
    "本稿不改变REQ-021/040已有AC，把其监督触发器作为此需求的依赖。",
    "低空间阈值沿用 observability.min_free_bytes（缺省 32 MiB，REQ-064/CR-028），不另设数值；窗口写入 execution.json 的可选对象 disk_space，因为 traceability.py 与 release_gate.py 只读执行记录、不读事件库；增量与发布读取者用同一字段和同一比较式，失败与否决先于窗口判定，见共同约定 11（r2，fix1）。",
    "设计修正 DC-LOWSPACE（fix2）：LOW_SPACE 进入各层共用的无结论集合；待收取记录先于对象写入，至多 256 KiB，不经保留空间预检；阈值须在合法区间内并等于该次执行的生效阈值。CR-028 对新对象写入的预检不变。结果写不进去的执行在同一候选上永不解除；阈值不合格只拒绝该记录，不否决候选（fix3，R-200、R-201）。",
    "设计修正 DC-CR030-UNKNOWN（fix4，R-300..R-302）：除非有正面证据证明没有产生结果，否则一律视为结果丢失。启动事实与终态写进每个候选一本的执行账本，逐行链接摘要；检查命令在自己的 systemd scope 中运行，宿主死后仍在，供重启后的对账取证；结束标记只作诊断；恢复原结果的出口在正向子例通过之前不启用。见共同约定 11。",
    "DC-CR030-UNKNOWN 补充 1（fix5，R-400..R-402）：账本按字节只追加，写者只撤销自己在同一进程内、仍持锁时失败的追加，来源不明的残行永久阻断该候选；等待再次对账与 RESULT_UNKNOWN 分开；判定不区分驱动，tools/run_check.py 的记录不充当产品的独立验收证据。",
    "DC-CR030-UNKNOWN 补充 2（fix6，R-450、R-451）：账本的字节与它绑定的可读执行记录决定判定，驱动的退出报告不决定判定。写 recorded 终态行之前执行记录必须已持久落盘；完整、可解析、接链且摘要与可读执行记录相符的终态行就是 recorded 终态（完整 interrupted 行同理，重跑仍须等到 unit 停止），写者不能确认落盘只以诊断原因 ledger_unconfirmed 非零退出、绝不报 evidence_unwritable 也不承诺阻断；evidence_unwritable 仅用于结果本身写不进去的情形；未同步行若后来因崩溃消失则按无终态阻断。中间行不能解析与中间行摘要断链同样由两个驱动直接断言拒绝追加、命令不启动且字节不变，并复核两个读取者与两道门禁。"
  ]
}
```

### REQ-056 · 最终发布门禁（6 条 AC）

```json
{
  "id": "REQ-056",
  "category": "VERIFY",
  "priority": "P1",
  "milestone": "M5",
  "title": "最终发布门禁",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "所有required需求与检查有同版本有效证据；空集合、skip、mock不能冒充真实",
  "acceptance": [
    {
      "id": "AC-056-01",
      "given": "产品发布判定器有完整正对照输入，绑定candidate/tree/spec/environment/test_plan及单一rel(C,V)的成员清单/hash；另分别构造空AC/空检查、缺test、skip/mock、hash错、旧规格/候选、独立会话复用、缺原生记录、缺live agent、soak不足、遗留high；另有 Hermes 召回或模型 claim 声称已PASS/已关闭high、但删去相应观察的变体；再有低空间窗口内产生的 PASS、阈值越界或与生效阈值不符的记录、同一 V 内窗口内记录与随后正常记录组成的历史，以及 HoH 自身正式测量检查内部成功而包装器记录 wrapper.json 不可接受的变体：清理证明不成立、锁未释放、记录缺失、exec_id 不符、摘要不符各一，另有一组这些全部正确、只是包装器最终以非零退出或以 SKIPPED 结束；还有汇总之后会话身份判定工件被替换、删除，或没有列入 raw_evidence 的变体；以及同一候选上有一次 required 检查的结果丢失、而发布清单没有列出它的变体，执行账本缺失、断链、不延伸清单所记的 head 或与清单列出的执行对不上的变体；再有启动行在结果丢失之后失去换行、随后又有写者尝试追加的变体，以及先由 tools/run_check.py 丢失结果、再由产品驱动得到 PASS 的变体；再有合法清单 M 已写成之后，tools/run_check.py 另运行一次 build 并在 execution.json 持久落盘后追加 recorded 终态行时遭遇正常追加、fsync 失败且撤销成功、半行写入且撤销失败、完整写入而 fsync 与撤销都失败（及随后崩溃令该未同步行消失）的变体；还有账本末行换行完整但中间行无法解析或摘要断链、再由两个驱动尝试追加的变体",
      "when": "经Runtime请求发布，对每个负例只破坏一个条件并读取最终结果",
      "then": "正对照仅在全部规则满足才有可发布结论；全部负例逐项拒绝并给出缺项；只通过候选或里程碑/v0.1不能输出v1 COMPLETED；Hermes召回/模型claim/截图/进程exit0不替代证据；fixture正对照只证明判定器，绝非HoH v1实测完成；产品的 V 提交与 release_gate.py --manifest 各自读完整本执行账本，判定只以账本字节与所绑定可读执行记录为准、不以驱动退出报告为准：清单没有列出的丢失结果同样拒绝，不论是哪个驱动丢失的；写 recorded 终态行前执行记录先已持久，完整可解析接链且摘要与可读执行记录相符的 recorded 行就是终态（写者不能确认落盘只以诊断原因 ledger_unconfirmed 非零退出、绝不报 evidence_unwritable，不承诺阻断），所绑定的执行记录不可读或摘要不符即拒绝，未同步的终态行若随后因崩溃消失则按无终态拒绝；断链的账本（含末行缺换行、中间行不能解析、中间行摘要接不上前一行）不被任何驱动修复或续写，两个驱动均拒绝追加且字节不变，两个读取者与两道门禁都以 ledger_broken 拒绝；tools/run_check.py 的记录不充当产品的独立验收证据；负例请求不改变 Run 的状态，也不写 releases 行；hoh -p 不以 0 退出，退出码按 REQ-004 的表",
      "test_id": "TEST-056-01"
    },
    {
      "id": "AC-056-02",
      "given": "同Run的两个开发Task已在不同增量候选接受，最终C为ACCEPTED但inc(C)仅覆盖最后增量；V在创建时绑定C及发布义务，rel(C,V)与inc(C)互斥；正反例使用各自完整性有效的隔离夹具",
      "when": "Runtime触发发布验证；分别只有增量成员或具备本V全量发布成员时经真实traceability脚本判定；核对发布QA/Review上下文与投影；重复请求/重启、普通PASS/FAIL、完整性INVALID、换身份/取消及新V重验；另在执行 required 发布检查期间 kill host，重启时该检查的执行单元一组仍在运行，一组已经不在；又有两组在重启后 INTERRUPTED 事实暂时写不进去，一组故障先解除，一组命令先结束；再使一项 required 发布检查的封存因空间不足被拒",
      "then": "每次执行由持久生产者选HOH_EVIDENCE_SCOPE并写execution.json.evidence_scope（缺省incremental），冻结argv逐字不变；members(scope)只读同scope。只有inc(C)时发布traceability不满足且非零，本V发布成员齐全且规则满足时退出0；发布QA/Review上下文只引用rel(C,V)，发布投影与traceability判定输入成员清单及hash一致，traceability在其他required发布记录入库后运行。不开verification.round_opened；普通发布PASS/FAIL不改inc(C)成员、逐TEST结论、增量acceptance_results或源Task，FAIL只失败V并登记Issue，C保持ACCEPTED。任意scope的INVALID仍在record_evidence同事务全局否决C并写integrity_violation/唤醒Commander，发布行不写增量验收表。重启按V/record_id去重；V不可改绑/改名，重跑建新V保留旧scope，不移动或拼接成员、不清既有否决/Issue；过期/取消不推进，INVALID需新提交新候选与完整Candidate Gate，齐全合法前Run不COMPLETED；执行中 kill host 时，从 kill 到 reconcile 开始≤30 s（REQ-041-01），被中断的执行不计 PASS；对账看到它的执行单元以记录的 InvocationID 仍在运行、命令主进程仍在其中，先写下 INTERRUPTED 事实，再停止它，这时才在同一 V 下重跑；这个事实暂时写不进去时，不停止执行单元，该执行等待再次对账：它没有终态，照样阻断，其间不重跑，V 也不能提交；之后的对账在命令主进程仍在运行时写成 INTERRUPTED 事实，才停止执行单元并在同一 V 下重跑；完整、可解析且接链的 interrupted 行已留在账本中但 fsync 未确认时，对读取者已是 INTERRUPTED（写者只报诊断 ledger_unconfirmed，不报 evidence_unwritable），unit 保持冻结、重跑仍须等到 unit 停止，若同步前崩溃令该行消失则按无终态从头判定；命令先自己结束，或执行单元已不在、InvocationID 不同、取证的其它条件不成立的，为 RESULT_UNKNOWN，同一 V 与该候选的任何新 V 都不能提交，须用新的冻结候选（共同约定 11）；同 V 已入库的其它记录只在绑定仍与 V 相同时沿用，不重复入库；候选有封存被拒而未了结的记录时 V 不能提交，空间恢复后以原身份与原 scope 收取恰一次；账本中存在结果本身未能写下（evidence_unwritable，无可读执行记录）或为 RESULT_UNKNOWN（含无终态）的执行的候选，任何 V 都不能提交（共同约定 11）",
      "test_id": "TEST-056-02"
    },
    {
      "id": "AC-056-03",
      "given": "最终候选单一rel(C,V)内的PASS记录分别缺v1所需codex/claude/pi或plugin列表；合法插件DEGRADED对照具有诊断与上游引用；REQ-051为required",
      "when": "用v0.1/v1各自profile调用发布投影，并篡改DEGRADED检查下的AC为PASS或将required改成DEGRADED",
      "then": "RowFact.live_agents来自证据live-sessions，不来自模型claim；有profile时按规则16仅过滤outcome=PASS产生的不合要求PASS行；合规插件降级按policy满足并输出COMPLETED_DEGRADED及明细；required降级、DEGRADED检查引用PASS AC、缺诊断/上游均拒绝；v0.1最多INTERIM_RELEASED",
      "test_id": "TEST-056-03"
    },
    {
      "id": "AC-056-04",
      "given": "Run遗留OPEN/REOPENED critical/high，包括已取消源Task；物化state故意滞后；同fingerprint多Issue与超过50项确认集；当前候选比原Issue新",
      "when": "同一V的全范围QA/Review分批收到确认条目，分别确认RESOLVED/OPEN/缺观察，并在同候选追加present或INVALID事实",
      "then": "待确认集合与open_issues在同一读快照按ADR-029状态函数求值；仅两方实际送达交集、至少一方有RESOLVED观察且双方无present才写absent并同事务settle_all；验收失败Issue由新行求解；未送达/未确认/同候选present/否决均仍阻断；含取消Task且不因批次上限漏项；出口仅重验/返工/取消且阻断保持，豁免不由Agent决定",
      "test_id": "TEST-056-04"
    },
    {
      "id": "AC-056-05",
      "given": "完整发布输入的最终产物与build声明hash相同，release_validation V已完成且verdict绑定rel(C,V)的判定输入成员清单/hash；还有最后提交前后的kill点与重复release_request",
      "when": "提交发布记录时分别kill并恢复；再修改产物hash、追加high或令候选过期后请求发布",
      "then": "manifest/发布记录/最终run.result一致且幂等，不出现只写COMPLETED无可核对manifest；提交前再次核对当前spec/candidate、成员清单/hash、全局INVALID、Issue和产物；新high/过期/hash错拒绝；重启不重造证据、不以旧release快照接受新状态；最终状态仅由Runtime判定",
      "test_id": "TEST-056-05"
    },
    {
      "id": "AC-056-06",
      "given": "PR 头提交 P 上已有完整有效的发布证据 rel(P,V1)；以变基或合并提交的方式合入后，目标分支头为 F（F≠P），一组 F 的 tree 与 P 相同，另一组因目标分支已前移而不同；另有一份在旧合并基线上产生的 CI 结果（P、F 指提交，rel(P,·)、rel(F,·) 指冻结该提交所得候选的发布成员）",
      "when": "对 F 请求合并发布：先只有 P 的证据，再把 P 的记录复制或改名到 F 名下，再引用旧基线的 CI 结果；最后冻结 F 的候选并以新 V2 重新执行全部 required 发布检查后请求",
      "then": "前三种都拒绝并列出缺项，tree 相同也不例外：提交不同，候选清单与 candidate_id 就不同，仍须重新验证；rel(F,V2) 齐全后才可发布，此时冻结 F 的候选清单中 git_commit 等于 F、git_tree 等于 F^{tree}，candidate_id 等于按该清单重算的身份（CAND- 加规范 JSON 的 sha256）；同一发布事务写入的发布 manifest 与 releases 行都用这个 candidate_id，releases 行的 manifest_sha256 等于该 manifest 的摘要，其 run_id 就是 run.result 的 run_id；run.result 不增加字段；全部 required 证据的执行记录只绑定这一个 candidate_id 与同一份候选清单；P 的证据与 V1 保留为历史，不移动、不改写",
      "test_id": "TEST-056-06"
    }
  ],
  "behavior": [
    "严格区分Readiness、Candidate与Release Gate；完整目标只有Runtime全量规则成立才完成。",
    "承接CR-018全范围验证与CR-020的profile、遗留Issue、同事务settle_all；独立发布验证义务不打开增量验证轮次，不借最后Task范围代替完整目标。",
    "按共同约定7/DC-1实施inc(C)与每个rel(C,V)的互斥scope；驱动从持久生产者选HOH_EVIDENCE_SCOPE并记execution.json.evidence_scope，缺省incremental。traceability.py、independent.py与产品成员扫描统一members(scope)；发布只判一个V、投影与traceability使用相同输入成员清单/hash，traceability最后运行。发布行不进增量acceptance_results，普通FAIL只失败V；任意scope的INVALID仍同事务否决C。V不可改绑/改名，重跑建新V并保留旧scope及Issue，不移动成员或跨V拼接通过项。M5-T07交付，M7-T02的v1 argv/交付真实性责任不变。",
    "本需求的integration正反例可用受控证据fixture测试判定逻辑；最终HoH v1的三Agent/插件/Web/soak仍由M7-T04真实执行，不能从fixture导出发布声明。",
    "合并发布（旧 AC-056-01 的“请求 COMPLETED 或合并发布”，r2）：发布证据绑定一个最终 SHA：冻结该提交得到的候选清单写明 git_commit 与 git_tree，candidate_id 由清单内容派生，三者是不同的身份，分别核对；PR 头的证据不能用于变基或合并之后的提交，合并后须对最终提交重新冻结并重新验证。判定规则由 M5-T07 的绑定核对提供，合并后的实际流程与 REQ-065 的“merge 后重新绑定最终 SHA”同由 M6 交付。"
  ],
  "failure_modes": [
    "缺检查、空集合、过期身份、被否决证据、未确认critical/high均fail-closed；四轮审查上限不是门禁例外。",
    "全量验证期间换候选/规格或取消：旧结果只留历史，不能推进新身份；无法证明完整性不提交成功发布。",
    "发布检查执行中宿主被杀：只有执行单元仍在运行、并已写下 INTERRUPTED 事实的执行可以在同一 V 下重跑（fix4）。INTERRUPTED 事实暂时写不进去的执行等待再次对账：V 不能提交，也不重跑，但它不是终态，主进程仍在运行时写成了就可以重跑（fix5）。其余为 RESULT_UNKNOWN，该候选不能发布，须用新的冻结候选（fix4）。",
    "执行账本缺失、断链（含末行缺换行、中间行不能解析、中间行摘要接不上前一行）或不延伸发布清单所记的 head，或 required 检查有一次执行丢失了结果：两道发布门禁都拒绝，不论清单列出了哪些执行（fix4），也不论是哪个驱动丢失的；断链的账本不被任何驱动修复或续写，两个驱动均拒绝追加且字节不变，在该候选上一直拒绝（fix5；fix6）。",
    "两道门禁只按账本字节与所绑定可读执行记录判定，不以驱动退出报告为准：写 recorded 终态行前执行记录先已持久，完整可解析接链且摘要与可读执行记录相符即终态，写者不能确认落盘只以诊断 ledger_unconfirmed 退出而不承诺阻断；所绑定执行记录不可读或摘要不符即拒绝，未同步终态行若随后因崩溃消失则按无终态拒绝（fix6）。"
  ],
  "doc_refs": [
    "docs/06-orchestration.md",
    "docs/07-algorithms.md",
    "docs/10-acceptance.md",
    "docs/adr/ADR-027.md",
    "docs/adr/ADR-028.md",
    "docs/adr/ADR-029.md",
    "docs/cr/CR-018-verification-hand-overs.md",
    "docs/cr/CR-020-acceptance-hand-overs.md",
    "docs/adr/ADR-042.md",
    "docs/cr/CR-038-execution-started.md",
    "docs/cr/CR-060-frozen-diff-and-test-sources.md"
  ],
  "decisions": [
    "保持所有release-policy阈值、release_class与v1完整范围；不提前把M7的traceability/independent检查argv换成v1。",
    "Q6默认由CTO于2026-11-22采纳，DC-1为第3轮同类high之后的绑定设计修正；共同约定7与ADR-027决定10/11修订明确scope、members(scope)和全局否决。execution.schema的可选evidence_scope与Rust/驱动/读者支持由M5-T07同步交付并审查重锁；新编号迁移按实际主线决定，不借增量轮次绕过CR-018。",
    "AC-056-06 是第六条 AC：docs/08 允许在 CR 中说明后超过 5 条。合并发布是旧占位 AC 明写的另一个入口，提供者（REQ-065 的合并与最终 SHA）到 M6 才存在，并入 AC-056-01..05 会使 M5-T07 依赖 M6 或使该子句无人验收（r2，Q-C）。",
    "ADR-042 移交的包装器记录核对由 M5-T07 交付：release_gate.py 与 traceability.py 对 HoH 自身的正式 integration 读取 wrapper.json，五项全部成立才接受：result=DONE 且 exit=0、proof_ok 为 true、有 released、exec_id 相符、sha256 相符。清理证明成立不等于包装器成功：wrapper.py 写下 released 与 proof_ok 之后，仍会因触发器、阶段超时或工作负载失败以非零退出，或因噪声与非测量限额以 SKIPPED/78 结束。预期 exec_id 取自已封存的 m4-measurements.json 的 post_seal.exec_id（该工件的摘要由 execution.json 绑定）；预期 sha256 取自封存后单独写一次的绑定记录（exec_id、execution.json 的 sha256、wrapper.json 的路径与 sha256），不回写任何已封存的记录，绑定记录缺失按 wrapper.json 缺失处理。这只收紧门禁，阈值与策略不变（r2，fix1）。",
    "设计修正 DC-CR030-UNKNOWN（fix4，R-301）：结果是否丢失按该候选的整本执行账本判定，不按清单列出的记录判定；发布清单以必填的 ledger 字段记下账本路径与 head 的 sha256，V 提交与 release_gate.py --manifest 各自核对整条链。这只收紧门禁，阈值与策略不变；在本规则之前写成的清单没有该字段，不能通过新的门禁，已有的发布状态不重判。",
    "DC-CR030-UNKNOWN 补充 1（fix5，R-400、R-402）：断链的账本以 ledger_broken 拒绝，写者不删改也不续写它；两道门禁核对两个驱动的全部执行。这同样只收紧门禁。",
    "DC-CR030-UNKNOWN 补充 2（fix6，R-450、R-451）：两道发布门禁只按账本字节与所绑定可读执行记录判定，驱动的退出报告不决定判定。写 recorded 终态行之前执行记录必须先已持久落盘；对 V 要求的检查的每条 recorded 行核对所绑定执行记录可读且摘要相符，完整可解析接链且相符的即终态（不能确认落盘只作诊断 ledger_unconfirmed，绝不报 evidence_unwritable）；未同步终态行若随后因崩溃消失则按无终态拒绝；中间行不能解析与中间行摘要断链由两个驱动直接断言拒绝追加、字节不变并复核两个读取者与两道门禁。"
  ]
}
```

### REQ-057 · 运行时UX与部署验证（5 条 AC）

```json
{
  "id": "REQ-057",
  "category": "VERIFY",
  "priority": "P1",
  "milestone": "M5",
  "title": "运行时UX与部署验证",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "执行PTY/浏览器/安装/升级/回滚实际流程；不是截图看起来不错就通过",
  "acceptance": [
    {
      "id": "AC-057-01",
      "given": "Ubuntu24.04与26.04 x86_64的全新隔离VM，候选构建包；三个受控目标项目分别为CLI/Web/service，均有可运行的vA/vB与数据；浏览器驱动已安装",
      "when": "通过HoH验证流程实际安装vA、运行CLI PTY/浏览器关键操作/service请求，再升级vB并回滚vA，保存每步原始输出",
      "then": "两个OS分别产生安装/启动/功能/升级/回滚记录及版本hash；PTY输入响应与退出、浏览器DOM/网络行为、service健康与数据均有断言；回滚后旧版本及原数据可用；截图只作辅证；不是在开发机换HOME冒充fresh VM，缺VM/驱动不能PASS",
      "test_id": "TEST-057-01"
    },
    {
      "id": "AC-057-02",
      "given": "已有M4完整TUI与运行中的后台host，受控工程目标的检查有PASS/FAIL/NOT_RUN与可点击证据",
      "when": "用真实PTY操作查看检查、打开证据、脱离并重附，分别暂停与取消",
      "then": "用户可从Task/Issue定位原始证据与候选，三种结果文字可区分；脱离不停止host或已接受任务，暂停/取消只走对应命令；截图成功不掩盖检查FAIL；关闭/重附后结果一致且无重复派发；重附按 REQ-005 行为第 3 条（CR-062）呈现：水位 H 的 Run 快照与有界的最近历史，更早的已提交历史仍可分页取得，脱离期间的事件不缺；投递按键前核对应用的标准输入就是 /dev/pts/ 下的终端设备本身，打开的是 /dev/tty 或 /dev/null 即失败；结束后不留本场景启动的 host 进程",
      "test_id": "TEST-057-02"
    },
    {
      "id": "AC-057-03",
      "given": "与057-01相同两种fresh VM；安装包损坏、依赖缺失、端口占用、迁移失败、旧binary面对高版本DB各一例",
      "when": "通过实际部署/升级路径逐项触发故障，再恢复前置条件并重试",
      "then": "每例非成功退出且有原因/恢复动作，保留上一可用安装与备份；不宣称升级/回滚成功，不吞DB版本错误；修复后同路径可重试且不重复系统资源；旧binary不读高版本DB，回滚只对经校验旧备份进行",
      "test_id": "TEST-057-03"
    },
    {
      "id": "AC-057-04",
      "given": "目标项目计划声明PTY/浏览器/部署检查与必需观测；有只截图、零断言、缺browser动作、退出0但FAIL、未运行五组反例",
      "when": "Runtime收取检查记录并构造验证/发布汇总，再读TUI证据摘要",
      "then": "五组均不能成为有效PASS；保留stdout/stderr/命令/环境/版本与逐测试状态；完整流程正对照可被引用；无法运行明确NOT_RUN/BLOCKED，不伪造browser/live；HoH自身完整Web e2e仍归M6及最终v1验收，不被此目标项目fixture替代",
      "test_id": "TEST-057-04"
    },
    {
      "id": "AC-057-05",
      "given": "AC-057-01 所用的 Ubuntu 24.04 与 26.04 全新 VM，每个 OS 两台，一台从未装过 HoH，一台用于升级；候选登记了两个可区分的 HoH 冻结发布包 vA 与 vB，版本号、构建身份与包 sha256 两两不同并写入环境清单，vB 由本次候选构建；升级用的 VM 中已安装 vA 并有一个含已提交事件的 Run；锁定版本的真实浏览器",
      "when": "浏览器按用户文档写明的访问方式打开 HoH 自身的 Web GUI。在从未装过 HoH 的 VM 上全新安装候选包 vB，建立一个含已提交事件的 Run，打开、查看并提交一次用户操作；在升级用的 VM 上打开 vA、查看该 Run 并提交一次用户操作，升级到 vB、重新打开并另外提交一次独立的用户操作，再回滚到 vA、重新打开",
      "then": "两个 OS 各有全新安装、打开、操作、升级后与回滚后的记录；页面显示的 Run 状态、事件与 hoh attach 在同一水位的结果一致；全新安装的 vB、升级前的 vA、升级后的 vB 各自提交的操作分别核对：每次操作用自己的幂等键，在宿主侧恰有这一条已接受命令，并达到预期的结果状态，页面显示同一结果，三次之间不能互相代替；升级序列的三次打开依次对应 vA、vB、vA，全新安装对应 vB：每一次打开，Web 一侧（网络响应中的资产身份）与 CLI 一侧（hoh --version 与已安装二进制的 sha256）都各自等于清单中该阶段的包身份，只比较两侧彼此相等不算；升级或回滚报告成功而任一侧仍是原来的包即为 FAIL；断言取自 DOM、网络请求与宿主记录，截图只作辅证；不启动第二个 Engine；缺 VM、浏览器或任一步为未运行，不能 PASS，也不以开发机或目标项目的 Web 应用代替",
      "test_id": "TEST-057-05"
    }
  ],
  "behavior": [
    "Q1 默认已由 CTO 于2026-11-22采纳：本需求实现HoH对CLI/Web/service工程目标的真实UX/部署验证能力；M5浏览器操作受控的真实目标Web应用。HoH自身完整Web GUI仍为REQ-058..061/M6与v1 web-e2e硬门禁，不能省略。",
    "fresh VM逐OS独立执行，不把容器/临时HOME替代VM；相同候选构建包、原始日志与实际版本/数据结果可核对。",
    "接入既有deployment/tui-pty/integration检查，不抢check owner、不更改policy；检查脚本与test-results逐项报告。",
    "M5-T08 负责双OS镜像、VM生命周期/清理与VM内PTY/浏览器/service驱动（供M6复用），环境清单锁定镜像来源/hash、虚拟化/驱动/浏览器版本及构建身份；先实测完整deployment所有阶段，在既有3600s内预留600s收尾余量，装不下提交CTO重规划，禁止延长timeout/省略AC或以容器替VM。",
    "HoH 自身的部署也是本需求的目标（r2，Q-B）：全新 VM 上安装、升级、回滚后的真实浏览器流程是 AC-057-05，由 M6 的 Web 任务以 web-e2e 交付；M5 只交付目标项目的浏览器流程与可复用的 VM 设施，M7-T04 在同一最终候选上覆盖两部分。"
  ],
  "failure_modes": [
    "只有截图或退出0无行为断言不能通过；测试基础设施缺失报告未运行并阻断required验收。",
    "升级/回滚失败保留旧安装与已验证备份；禁止旧binary直接打开高schema。报告成功但已安装的包没有变成目标包身份，同样是失败（fix1）。候选包自身没有提交过用户操作，或提交后宿主没有接受，也是失败，即使版本身份与页面读取都正确（fix2）。"
  ],
  "doc_refs": [
    "docs/09-testing.md",
    "docs/10-acceptance.md",
    "docs/11-deployment.md",
    "docs/adr/ADR-009.md",
    "docs/adr/ADR-021.md",
    "docs/adr/ADR-045.md",
    "docs/cr/CR-062-bounded-attach.md"
  ],
  "decisions": [
    "Q1 已采纳，HoH自身Web仍在M6/M7；同步所有者2026-11-22批准的CR-031 C1：静态外壳无token但校验Host/Origin，每个/v1请求有token，token不进日志或Referer；这不是本M5目标Web夹具的HoH Web验收。",
    "安装/升级/回滚的验收标准不含未经执行的用户命令示例；实际文档随实施实测更新。",
    "“目标为CLI/Web或服务”按两种含义同时解释：HoH 自身的部署，以及 HoH 验证的目标项目；Ubuntu 24.04 与 26.04 两个版本都实跑。两点列入所有者确认项（r2，Q-B）。"
  ]
}
```

### REQ-063 · 备份与迁移（4 条 AC）

```json
{
  "id": "REQ-063",
  "category": "DATA",
  "priority": "P1",
  "milestone": "M5",
  "title": "备份与迁移",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "一致性备份并校验；新旧schema兼容策略；旧binary不读高版本DB",
  "acceptance": [
    {
      "id": "AC-063-01",
      "given": "真实SQLite WAL活跃写入，DB引用规格/证据/公开流对象；已确认记录集K，每笔写入带唯一序号；含不会再修改的对象与未登记临时文件",
      "when": "通过产品一致性backup能力并发写入，完成后在独立目录restore并执行integrity_check与逐引用hash核对",
      "then": "恢复DB是一个可说明水位H的完整事务快照，H内已确认记录与outbox/effect/预算不丢，无半事务；所有被引用对象齐全且hash一致，未登记临时文件不变成有效引用；源库继续工作；不是只copy主DB文件",
      "test_id": "TEST-063-01"
    },
    {
      "id": "AC-063-02",
      "given": "上一受支持schema的真实旧binary造库与备份；当前binary含正式编号迁移；另有高于支持范围的DB",
      "when": "依次升级、重开校验、用旧binary打开升级库，再执行回滚到旧备份并重开；迁移中逐点kill",
      "then": "迁移前后integrity_check通过，user_version只在整笔成功后改变，重复启动不重放迁移；旧binary打开高版本DB在任何业务读写/派发前拒绝且库字节/版本不变；回滚恢复旧备份与匹配binary，不做未声明的down migration；kill后是完整旧或完整新schema",
      "test_id": "TEST-063-02"
    },
    {
      "id": "AC-063-03",
      "given": "backup/restore操作已登记，目标有既存库；分别令DB/对象hash损坏、对象缺失、备份目标满盘、只读及SQLITE_BUSY",
      "when": "尝试生成备份及恢复，在临时落盘、fsync、rename和完成登记处中断后重启",
      "then": "无完整manifest和校验的备份不能标成功；恢复校验失败不替换原库，原数据hash不变；取消/重启只见旧库或全部验证的新库，孤立临时资源按operation归属清理；BUSY有界重试/可诊断退出，不阻塞取消与读取",
      "test_id": "TEST-063-03"
    },
    {
      "id": "AC-063-04",
      "given": "活动host/Attempt存在，备份绑定project_id/run/spec/schema/资源版本；另有错误项目备份、旧schema但不支持的迁移链；再有同一项目的库随目录整体移到另一绝对路径",
      "when": "从TUI设置→维护选择备份/恢复，查看operation_id/进度；先不确认、取消确认，再确认恢复活动库，最后在停派发/所有Attempt安全收尾并取得独占项目锁后恢复正确/错误备份；过程中查看和请求取消",
      "then": "确认页展示project、备份水位/schema/hash及将替换的目标；未确认或取消确认无替换/无恢复effect；确认后活动状态仍拒绝破坏性替换并返回待静止条件；独占恢复只接受匹配项目和支持迁移链，拒绝错误备份且保原库；重启后同operation_id进度及安全点取消结果可从同一维护页读取；恢复后先reconcile、递增host_epoch/fence旧租约，不盲重投started效果；integration驱动与页面相同的维护动作/确认/查询服务，不以新Shell子命令实现；从新路径打开已移动的项目时先说明登记路径与实际路径不同并等待确认，确认后在一个事务里更新项目路径、保留原 project_id 与全部历史，未确认则不写；多个项目的库中 host 启动的对账事件标识互不相同",
      "test_id": "TEST-063-04"
    }
  ],
  "behavior": [
    "采用SQLite在线备份API得到DB一致性快照，再按该快照的引用闭包复制不可变对象并生成manifest；固定读水位、GC保留pin覆盖复制期，不能只复制主DB或遗漏WAL。 M4 没有交付产品的在线备份（r2，fix1）：CR-042 的测量 helper 只从 immutable 的静止副本克隆，不能对活跃写入取快照；产品在线备份的源是经 WAL 读取的活动库连接，它与引用闭包、pin、manifest、恢复维护和故障矩阵都由 M5-T05 交付。可复用的是已经存在的技术与校验：sqlite-helper 的 sqlite3_backup_init/step/finish 完成判定（SQLITE_DONE、finish 成功、剩余页为 0）与 integrity_check 恰为一行 ok 的判定；fixture_verify.py 在克隆后逐对象核对 sha256 的步骤；产品已有的 hoh_core::objects 内容寻址写入与读取校验、space 容量预检、object_lifecycle 的引用根与回收判定。",
    "备份manifest绑定project/run/spec/schema、工具及资源版本、水位、每个文件hash与完成状态；原子发布后才可供恢复；操作归属与effect可对账。",
    "恢复是维护操作：停止新派发、等待或明确取消所有活动Attempt、持项目独占锁，在临时目录完整校验再原子替换；恢复后执行正常reconcile与epoch fencing。",
    "迁移采用新编号、事务与user_version；应用时重核M4迁移003及现有最新schema，绝不编辑已采纳旧迁移。"
  ],
  "failure_modes": [
    "损坏/缺失对象、满盘、BUSY、不同项目、未知schema均明确失败且保原库；旧binary不能读高schema业务数据。",
    "不在活动库上用copy覆盖，不靠down migration假称回滚；删除/清理不越operation资源归属。"
  ],
  "doc_refs": [
    "docs/14-resilience.md",
    "docs/adr/ADR-009.md",
    "docs/adr/ADR-016.md",
    "contracts/sql/001_initial.sql",
    "docs/adr/ADR-042.md"
  ],
  "decisions": [
    "Q7 默认由 CTO 于2026-11-22采纳：沿用TUI设置/维护和诊断入口及内部服务，明确确认与可查进度，按operation精确归属清理；不新增hoh backup/restore Shell命令。保留期随实现配置与加载器交付，引用/证据始终受保护。",
    "M4对象不可变与GC引用保护是未应用前提A2，实施前必须重核并补backup pin。",
    "维护动作沿用唯一的写入口 POST /v1/commands（contracts/openapi.json 的 submitCommand）；现有命令种类没有对应的维护动作时，由 M5-T05 以受锁协议的增量细化提出，不另开写接口（r2）。",
    "已移动项目的采用与对账事件标识承接 ADR-042 记给 REQ-063 的两项移交（R3B-002、R23-002）；交付后 M4 测量的克隆步骤可改用产品方式，不属本需求的验收（r2）。"
  ]
}
```

## 场景对象：拟替换/追加 acceptance-scenarios.json

保持其余场景不变；本数组精确替换九项需求的所有场景。原始日志必须来自指定check的执行目录；子例不得仅检查日志包含“PASS”。

```json
[
  {
    "id": "TEST-044-01",
    "requirement_id": "REQ-044",
    "acceptance_id": "AC-044-01",
    "check_id": "recovery",
    "fixture": "同一项目已有经验证的基线 B、严重回归候选 C；HEAD 在 HoH 登记的工作分支 W 上；原工作区分别有用户 tracked、暂存、untracked 修改，失败记录已登记；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_044_01_protect_dirty：分别带tracked、index、untracked修改请求恢复B",
      "必需子例 test_044_01_append_restore：用户处置后保存C，构造并CAS追加R到W，再核对用户目录的HEAD、index与工作树",
      "必需子例 test_044_01_ref_conflict：预置同operation失败ref指向其它提交，再恢复",
      "必需子例 test_044_01_head_race：构造R后使W或工作区改变，再提交恢复"
    ],
    "pass_criteria": [
      "test_044_01_protect_dirty：三个变体均阻塞，逐字节/index/HEAD/untracked清单不变",
      "test_044_01_append_restore：failed ref指向C，R父为旧W头/tree=B；用户目录仍在W、HEAD=R，index与工作树逐文件字节及路径集合等于tree B（含删除项），相对R无未提交差异；仅update-ref而index/文件仍为C时断言失败；B/C及证据不变，R需新验收",
      "test_044_01_ref_conflict：拒绝且不覆盖旧ref/用户树，保留诊断",
      "test_044_01_head_race：CAS或安全点复核失败，不覆盖新HEAD/用户文件",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "Git refs/tree/index与逐文件hash",
      "失败分支与恢复事件",
      "候选及证据清单"
    ]
  },
  {
    "id": "TEST-044-02",
    "requirement_id": "REQ-044",
    "acceptance_id": "AC-044-02",
    "check_id": "recovery",
    "fixture": "恢复动作具有 operation_id，持写租约；有一个由该 Attempt 登记的 worktree 与一个不属于它的同前缀目录；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_044_02_crash_after_ref：保存失败ref后kill并以同operation恢复",
      "必需子例 test_044_02_crash_after_worktree：登记临时worktree后kill并恢复",
      "必需子例 test_044_02_crash_after_commit：R已写但未登记时kill并恢复",
      "必需子例 test_044_02_cancel_unknown：安全点取消并使一个外部效果无法确认"
    ],
    "pass_criteria": [
      "test_044_02_crash_after_ref：只一个失败ref及最终恢复提交，完成事实最多一次",
      "test_044_02_crash_after_worktree：按登记身份采用/清理自己的worktree，旁观同前缀目录不变",
      "test_044_02_crash_after_commit：先查真实commit/effect，不再创建第二R",
      "test_044_02_cancel_unknown：保留续跑点，未知Attempt/effect阻断新派发，无虚假完成或越权清理",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "effect ledger与operation_id",
      "host恢复日志",
      "ref/commit数量",
      "旁观目录hash与进程身份"
    ]
  },
  {
    "id": "TEST-044-03",
    "requirement_id": "REQ-044",
    "acceptance_id": "AC-044-03",
    "check_id": "recovery",
    "fixture": "恢复清单绑定 run/task/attempt、spec_sha256、candidate_id、commit/tree、host/role/lease epoch；含活动工作身份、证据路径、剩余预算、next_action 和 wake_condition；摘要故意称后台工作已完成；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_044_03_stale_summary：以宣称活动工作完成的摘要恢复",
      "必需子例 test_044_03_missing_reference：删除清单所引用的工件后恢复",
      "必需子例 test_044_03_hash_mismatch：将基线内容变为非清单hash后恢复"
    ],
    "pass_criteria": [
      "test_044_03_stale_summary：Runtime仍活动者保留真实身份/wake_condition，next_action据对账生成，预算不重置",
      "test_044_03_missing_reference：阻塞且指出缺失引用，历史清单保留",
      "test_044_03_hash_mismatch：阻塞且不重投已观察效果、不覆盖历史",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "恢复清单及hash",
      "reconcile前后快照",
      "活动身份与唤醒条件",
      "派发和预算记录"
    ]
  },
  {
    "id": "TEST-044-04",
    "requirement_id": "REQ-044",
    "acceptance_id": "AC-044-04",
    "check_id": "integration",
    "fixture": "同一 Run/Task 的写者在 C1 上运行，role_epoch/spec 不变；支持 turn 引导及仅支持 next_attempt 的适配器各一组；另有恢复、换分支、其它任务提交和外部编辑变体，以及默认 Commander 输入；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_044_04_turn_once：C1下受理并在支持turn的写者投递/重投",
      "必需子例 test_044_04_next_attempt_successor：不支持turn的写者在同Task正常提交C2后接下一Attempt",
      "必需子例 test_044_04_restore_reject：C1入队后在W上追加恢复R，再投递",
      "必需子例 test_044_04_branch_task_reject：分别换分支、切他人Task提交、制造无归属提交后投递",
      "必需子例 test_044_04_external_dirty：C1受理后加入外部未提交改动再投递",
      "必需子例 test_044_04_readonly_input：向Commander及QA/Reviewer/Research只读职位发输入"
    ],
    "pass_criteria": [
      "test_044_04_turn_once：来源固定且HCP当前身份正确，boundary=turn，业务应用一次",
      "test_044_04_next_attempt_successor：C2为登记的正常后继，来源仍C1，boundary=next_attempt，恰应用一次",
      "test_044_04_restore_reject：虽Git为后继仍因恢复generation改变REJECTED(CANDIDATE_MISMATCH)，无原生调用",
      "test_044_04_branch_task_reject：各变体拒绝并保留expected/actual，不靠祖先关系放行",
      "test_044_04_external_dirty：先停写保护用户修改，不投递旧指令",
      "test_044_04_readonly_input：不被写者code_target拒绝，已有epoch/spec与冻结候选校验仍执行，ASK/REPLY/CONTROL回归不变",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "input.accepted/outbox及receipt",
      "原生steer调用次数",
      "Git状态",
      "CANDIDATE_MISMATCH诊断"
    ]
  },
  {
    "id": "TEST-044-05",
    "requirement_id": "REQ-044",
    "acceptance_id": "AC-044-05",
    "check_id": "recovery",
    "fixture": "三个独立起点：有 commit 无 candidate 的写者；HEAD 尚 unborn 的首规格起草写者；C1 上已投递但未记回执的写者；各有持久来源记录；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_044_05_commit_without_candidate：有提交无candidate时受理、重启后消费",
      "必需子例 test_044_05_unborn_stable：HEAD unborn的起草者受理并在相同状态投递",
      "必需子例 test_044_05_unborn_first_commit：unborn受理后本起草Attempt作首提交并在next_attempt消费",
      "必需子例 test_044_05_unborn_foreign_commit：unborn受理后外部造首提交再消费",
      "必需子例 test_044_05_stale_identity：分别改role_epoch或spec后消费旧输入",
      "必需子例 test_044_05_delivered_recovery：原生投递后回执前崩溃，分别有去重证明/无法确认效果后恢复"
    ],
    "pass_criteria": [
      "test_044_05_commit_without_candidate：按来源/后继验证，不伪造candidate且业务应用一次",
      "test_044_05_unborn_stable：来源git_commit=null/unborn=true及分支/工作区摘要持久，允许投递",
      "test_044_05_unborn_first_commit：验证Runtime首提交归属，来源不重绑，正常应用一次",
      "test_044_05_unborn_foreign_commit：CANDIDATE_MISMATCH且不调用原生steer",
      "test_044_05_stale_identity：各以STALE_ROLE_EPOCH/SPEC_MISMATCH拒绝，原code_target不变",
      "test_044_05_delivered_recovery：可证重复只应用一次；不可证Attempt/effect UNKNOWN_EFFECT、输入DELIVERED且不盲重投",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "队列持久JSON",
      "HCP身份与回执",
      "恢复事件",
      "原生调用日志"
    ]
  },
  {
    "id": "TEST-048-01",
    "requirement_id": "REQ-048",
    "acceptance_id": "AC-048-01",
    "check_id": "plugin-live",
    "fixture": "锁定 alpertarhan/pi-smart-compact 的真实 Pi 非 Commander 会话，任务/AC/候选/证据引用齐全，Hermes 为唯一长期记忆所有者；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_048_01_real_auto_compact：在真实Pi非Commander会话达到锁定版本自动压缩条件后继续原Task一步",
      "必需子例 test_048_01_single_memory_owner：在同会话观察Compact跨会话后端与Hermes实际加载/调用",
      "必需子例 test_048_01_live_closure_identity：对本场景产生的每个真实Pi会话核对ADR-045/CR-061的live会话身份证明；另以未登记的插件目录、缺判定工件、判定工件的摘要或session_id不符、Pi会话写E1各作一个反例；再使结果行的诊断文字超过4096字符，并在汇总完成后分别替换、删除一份判定工件"
    ],
    "pass_criteria": [
      "test_048_01_real_auto_compact：原生日志证明加载作者/版本及自动compact/resume，任务/AC/spec/candidate/证据hash可解析",
      "test_048_01_single_memory_owner：Compact可选长期记忆未启用，Hermes唯一长期后端，不用手写摘要替压缩",
      "test_048_01_live_closure_identity：live-sessions.json通过现行schema校验且没有附加字段；每个Pi会话在身份判定工件中恰有一项，attempt_id、原生session_id与会话流摘要相符，工件摘要等于结果行所记，结果行中的引用完整、没有被截断，且工件列入本AC的raw_evidence；汇总后被替换或删除的两例在收取核对与release_gate.py的raw_evidence核对中都被拒绝；成立的证明是E2-kernel或E2-gate-record，并保留两种证明的输入；采样到的进程按ADR-045分类，HoH锁定插件目录以其摘要登记为独立根；K0/K3/K4b与每个反例都为FAIL，~/.pi-lens只按K4a记录；继承的PI_CODING_AGENT_DIR保持原值，其余PI_*被清理；plugins列表与实际加载一致",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "live-sessions.json的pi/plugins/版本",
      "身份判定工件及其sha256、继承环境的变量名清单",
      "原生compact事件",
      "压缩前后引用清单",
      "配置与后端调用记录"
    ]
  },
  {
    "id": "TEST-048-02",
    "requirement_id": "REQ-048",
    "acceptance_id": "AC-048-02",
    "check_id": "plugin-live",
    "fixture": "压缩摘要称 Task A 未完成、候选 C1 有效，Runtime 已接受 A 并采用 C2；另有旧 role_epoch 输入；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_048_02_runtime_wins：摘要称A未完C1有效而Runtime已接受A且为C2，压缩后恢复",
      "必需子例 test_048_02_duplicate_epoch：重复恢复通知并送旧epoch输入"
    ],
    "pass_criteria": [
      "test_048_02_runtime_wins：按当前Runtime/Git/epoch继续，不重做A、不计C1验收且显示冲突来源",
      "test_048_02_duplicate_epoch：状态最多应用一次，旧epoch仅历史，预算/身份不重置",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "实时快照水位",
      "摘要差异诊断",
      "派发/验收计数",
      "原生恢复记录"
    ]
  },
  {
    "id": "TEST-048-03",
    "requirement_id": "REQ-048",
    "acceptance_id": "AC-048-03",
    "check_id": "plugin-live",
    "fixture": "真实 Pi 会话有已 observed 的工具效果与尚未确认的外部效果，正在压缩；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_048_03_interrupt_resume：真实compact期间中断后重启续会话",
      "必需子例 test_048_03_cancel_compact：真实compact期间请求取消并恢复",
      "必需子例 test_048_03_unknown_duplicate：compact时保留未知外部效果、重复通知后恢复"
    ],
    "pass_criteria": [
      "test_048_03_interrupt_resume：已observed工具效果不重做，任务/证据/预算及失败次数保持",
      "test_048_03_cancel_compact：无完成claim和新写派发，原证据/取消结果可核对",
      "test_048_03_unknown_duplicate：先reconcile，不确认就UNKNOWN_EFFECT，不重复执行",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "effect ledger",
      "取消与恢复记录",
      "实际工具调用计数",
      "预算与身份前后快照"
    ]
  },
  {
    "id": "TEST-048-04",
    "requirement_id": "REQ-048",
    "acceptance_id": "AC-048-04",
    "check_id": "plugin-live",
    "fixture": "已安装版本的 Compact 单插件、Compact+Hermes、三插件组合；记录 hook 与模型调用计数；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_048_04_compact_only：Compact单插件触发一次并在hook内重入",
      "必需子例 test_048_04_compact_hermes：两插件触发压缩并重入",
      "必需子例 test_048_04_three_plugins：三插件触发压缩并重入",
      "必需子例 test_048_04_flush_failure：分别在两/三插件组合令Hermes flush失败"
    ],
    "pass_criteria": [
      "test_048_04_compact_only：无Hermes flush，一次compact/resume；重入拒绝/合并有日志，额外模型调用可逐次追溯",
      "test_048_04_compact_hermes：Hermes flush成功先于compact完成，仅一次compact，无递归模型调用",
      "test_048_04_three_plugins：同两插件顺序且todo连续，真实加载列表齐全，调用计数可核对",
      "test_048_04_flush_failure：经验保留，不声称compact成功；真实不兼容版本按CR-001诊断降级",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "组合版本清单",
      "hook时序",
      "模型调用计数",
      "flush失败原始记录"
    ]
  },
  {
    "id": "TEST-049-01",
    "requirement_id": "REQ-049",
    "acceptance_id": "AC-049-01",
    "check_id": "plugin-live",
    "fixture": "项目 A 的真实 Hermes 会话记录一次已验证失败经验，项目 B 含同名文件；经验带 source ArtifactRef、project、confidence、validity 与观察时间；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_049_01_project_recall：A真实写经验后新会话召回，B同名文件查询",
      "必需子例 test_049_01_explicit_generic：显式授权一条跨项目通用经验后在B查询",
      "必需子例 test_049_01_missing_metadata：去掉source或适用范围再召回"
    ],
    "pass_criteria": [
      "test_049_01_project_recall：A来源hash/时间可核对，B不见A项目专属内容，不产生acceptance/Issue解决事实",
      "test_049_01_explicit_generic：仅授权通用项可跨项目，范围/来源保留",
      "test_049_01_missing_metadata：标未验证、不进入硬上下文、不虚构来源",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "真实写入/召回记录",
      "经验字段与hash",
      "项目作用域",
      "验收/Issue快照"
    ]
  },
  {
    "id": "TEST-049-02",
    "requirement_id": "REQ-049",
    "acceptance_id": "AC-049-02",
    "check_id": "plugin-live",
    "fixture": "用户、反馈、项目、参考四类经验，各带 observed_at、validity、source；一条过时，一条与现规格冲突，一条收到用户纠正；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_049_02_four_categories：分别召回用户/反馈/项目/参考四类经验",
      "必需子例 test_049_02_expire_correct：在同存储令一条过时并纠正一条，重建索引再查",
      "必需子例 test_049_02_spec_conflict：召回与当前规格冲突内容且使一次硬规格未召回"
    ],
    "pass_criteria": [
      "test_049_02_four_categories：分类/observed_at/validity/source均保留，可核对时间或年龄",
      "test_049_02_expire_correct：旧项撤出活动召回，纠正可追溯，append-only证据不删",
      "test_049_02_spec_conflict：规格/Runtime优先，硬规格仍由强制上下文提供",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "召回索引前后",
      "纠正与失效记录",
      "强制上下文引用",
      "原证据hash"
    ]
  },
  {
    "id": "TEST-049-03",
    "requirement_id": "REQ-049",
    "acceptance_id": "AC-049-03",
    "check_id": "plugin-live",
    "fixture": "两个真实 Pi 会话维护同一项目 Hermes 存储，另有不属于本会话的锁/目录；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_049_03_concurrent_recovery：两个真实会话并发写同存储，持锁时杀掉一方再恢复",
      "必需子例 test_049_03_foreign_resources：在上述序列旁放他人活锁/同前缀目录",
      "必需子例 test_049_03_storage_full：真实维护存储注入空间不足再恢复"
    ],
    "pass_criteria": [
      "test_049_03_concurrent_recovery：已确认经验不丢不重，冲突明确等待/拒绝，恢复核对完整进程身份且完整性通过",
      "test_049_03_foreign_resources：活锁与旁观目录原样，清理仅本会话登记资源",
      "test_049_03_storage_full：旧经验完整、失败有诊断，可重试且无重复确认",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "两个session与维护锁身份",
      "提交记录",
      "存储校验",
      "空间错误与恢复日志"
    ]
  },
  {
    "id": "TEST-049-04",
    "requirement_id": "REQ-049",
    "acceptance_id": "AC-049-04",
    "check_id": "plugin-live",
    "fixture": "Hermes 召回文本声称某 required AC 已PASS及某 high Issue 已修复，但当前候选没有对应证据；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_049_04_claim_candidate：从完整Candidate Gate正对照删观察后让真实Pi召回PASS/已修high并总结",
      "必需子例 test_049_04_contradict_failure：给同一候选真实检查FAIL并与召回冲突",
      "必需子例 test_049_04_no_recall：令Hermes无召回再构造上下文"
    ],
    "pass_criteria": [
      "test_049_04_claim_candidate：accepted/Issue/Candidate Gate均不因claim放行，缺证据未满足",
      "test_049_04_contradict_failure：FAIL继续阻断，召回来源与冲突可定位",
      "test_049_04_no_recall：规格/AC/候选强制项完整，不依赖未来Release Gate验证此AC",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "prompt引用清单",
      "原生最终消息",
      "前后投影与门禁拒绝",
      "真实检查记录"
    ]
  },
  {
    "id": "TEST-049-05",
    "requirement_id": "REQ-049",
    "acceptance_id": "AC-049-05",
    "check_id": "integration",
    "fixture": "一个项目的教训引用工件：有效匹配、过期、它项目、类型不符各一条；匹配与不匹配的写 Task 各一个，匹配 Task 有冻结候选；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_049_05_brief_and_review_carry：组装匹配Task的开发简报，再为其候选组装Reviewer与QA提示词",
      "必需子例 test_049_05_filtered_out：在同一库上组装匹配与不匹配Task的简报",
      "必需子例 test_049_05_not_authority：教训文本声称某required AC已PASS，并使上下文接近预算上限",
      "必需子例 test_049_05_source_unreadable：使教训来源不可读后组装",
      "必需子例 test_049_05_wrapper_lookup：候选把一个检查改成以后台方式启动命令的脚本，库中有一条关键词为signal/background的教训；另一候选的改动没有匹配教训；第三个候选不改检查"
    ],
    "pass_criteria": [
      "test_049_05_brief_and_review_carry：三份合成文本都含同一lesson标识、缺陷类别、来源引用/hash、观察时间与核查项，并标明为参考；合成记录的来源与摘要可重放核对",
      "test_049_05_filtered_out：过期、它项目、类型不符的教训在任何一份中都不出现；不匹配Task的简报不含有效教训；把过滤条件去掉的变体使断言变红",
      "test_049_05_not_authority：AC集合、检查结论与Candidate Gate与无教训时相同；硬上下文完整，超出预算时先省略教训并留记录",
      "test_049_05_source_unreadable：简报与审查提示照常产生并有可见诊断，Task不失败、不编造教训",
      "test_049_05_wrapper_lookup：前两个候选各有一条检索记录，事件序号小于该检查在此候选上的首次执行；命中者的核查项出现在Reviewer提示词中，无命中者记为无命中；第三个没有检索记录；检查照常执行且结论不变；去掉检索或把它移到执行之后的变体使断言变红",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "各份合成文本、层级来源与sha256",
      "教训引用工件及过滤结果",
      "包装器检索记录与首次执行的事件序号",
      "门禁输入对照"
    ]
  },
  {
    "id": "TEST-050-01",
    "requirement_id": "REQ-050",
    "acceptance_id": "AC-050-01",
    "check_id": "plugin-live",
    "fixture": "真实 Pi 非Commander会话的 @juicesharp/rpiv-todo 含3个局部todo，绑定run/task/attempt/native session；HoH任务尚未验收；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_050_01_reload_compact：真实todo三项中完成一项后reload/compact并恢复同会话",
      "必需子例 test_050_01_new_session：在新独立Pi会话查询同todo"
    ],
    "pass_criteria": [
      "test_050_01_reload_compact：三项身份/顺序/状态保持，只读映射指向原Task/session，未安装整个pipeline",
      "test_050_01_new_session：不自动继承旧会话，local completed不生成Task/requirement accepted",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "实际todo前后导出",
      "session身份",
      "映射与全局状态",
      "安装清单"
    ]
  },
  {
    "id": "TEST-050-02",
    "requirement_id": "REQ-050",
    "acceptance_id": "AC-050-02",
    "check_id": "plugin-live",
    "fixture": "Pi局部todo全部完成，HoH对应AC有FAIL、Task已有正式领取记录，恢复清单有活动工作与next_action；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_050_02_local_global：真实todo全部完成但全局AC FAIL，读取TUI映射/状态栏",
      "必需子例 test_050_02_unmapped：令Task领取或关联映射缺失再展示"
    ],
    "pass_criteria": [
      "test_050_02_local_global：标明两套语义且accepted不涨、FAIL保留，领取身份/候选/证据/next_action来自Runtime",
      "test_050_02_unmapped：显示未关联/未知，不伪造全局进度",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "TUI/查询快照",
      "todo更新日志",
      "任务领取与验收事实"
    ]
  },
  {
    "id": "TEST-050-03",
    "requirement_id": "REQ-050",
    "acceptance_id": "AC-050-03",
    "check_id": "plugin-live",
    "fixture": "两个Pi会话相同todo文本、一个旧epoch会话和一个当前会话；当前会话在写todo时中断；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_050_03_session_epoch：两会话相同文本并回放旧epoch消息",
      "必需子例 test_050_03_interrupt_cancel：当前会话写todo中断后恢复，再取消全局Task并送迟到todo"
    ],
    "pass_criteria": [
      "test_050_03_session_epoch：局部id以session区分，旧输出仅历史不覆盖当前映射",
      "test_050_03_interrupt_cancel：无重复todo/虚假完成，取消后仅历史展示，不删全局Task/证据",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "session+todo复合身份",
      "旧消息与映射",
      "重放计数",
      "任务/证据hash"
    ]
  },
  {
    "id": "TEST-051-01",
    "requirement_id": "REQ-051",
    "acceptance_id": "AC-051-01",
    "check_id": "integration",
    "fixture": "隔离的空插件目录、本地fixture registry含有效/损坏包；固定Pi与三插件版本/完整性；RPC无custom UI；两个compact hook；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_051_01_valid_install：空目录从本地registry准备有效默认组合后doctor",
      "必需子例 test_051_01_rpc_no_ui：在RPC无custom UI情况下使用HoH配置入口",
      "必需子例 test_051_01_hook_collision：注入两个compact hook冲突",
      "必需子例 test_051_01_install_failure：注入安装失败后doctor并推进独立任务"
    ],
    "pass_criteria": [
      "test_051_01_valid_install：来源/版本/integrity/依赖通过且整套锁原子发布，无手工Skill安装",
      "test_051_01_rpc_no_ui：HoH表单/adapter可用且适配诊断明确，不要求Pi custom TUI",
      "test_051_01_hook_collision：不运行两套压缩，明确冲突/处置且保留上次有效组合",
      "test_051_01_install_failure：每插件有诊断/来源、保留旧组合，不依赖插件任务可继续",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "安装请求与完整性核对",
      "组合锁与doctor输出",
      "RPC能力表",
      "失败诊断"
    ]
  },
  {
    "id": "TEST-051-02",
    "requirement_id": "REQ-051",
    "acceptance_id": "AC-051-02",
    "check_id": "integration",
    "fixture": "本地registry有篡改hash、缺依赖、不支持Pi版本、错误作者来源四组包，活动Run已固定旧组合；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_051_02_reject_hash：registry包hash篡改后准备新组合",
      "必需子例 test_051_02_reject_dependency：准备缺依赖包",
      "必需子例 test_051_02_reject_pi_version：准备不支持Pi版本包",
      "必需子例 test_051_02_reject_author：准备错误作者来源包",
      "必需子例 test_051_02_maintenance_lock：活动Run升级先拒绝/延后，再于无使用会话安全维护窗口重试"
    ],
    "pass_criteria": [
      "test_051_02_reject_hash：不执行坏包、不发布有效锁，doctor列期望/实际及动作",
      "test_051_02_reject_dependency：拒绝并保旧锁，不声称兼容",
      "test_051_02_reject_pi_version：拒绝并保旧锁，不声称兼容",
      "test_051_02_reject_author：拒绝并保旧锁，不执行未经验证包",
      "test_051_02_maintenance_lock：活动Run始终旧锁，窗口后原子发布新组合仅供新Run",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "包hash与来源",
      "Run快照",
      "安装目录原子切换",
      "doctor机器输出"
    ]
  },
  {
    "id": "TEST-051-03",
    "requirement_id": "REQ-051",
    "acceptance_id": "AC-051-03",
    "check_id": "recovery",
    "fixture": "已安装旧组合，升级operation_id已登记；另有其它会话同前缀目录及活进程；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_051_03_download_interrupt：在下载阶段分别中断/取消/kill后恢复同operation",
      "必需子例 test_051_03_verify_interrupt：在校验阶段分别中断/取消/kill后恢复",
      "必需子例 test_051_03_stage_interrupt：在暂存完成阶段分别中断/取消/kill后恢复",
      "必需子例 test_051_03_switch_interrupt：在原子切换前/后分别中断/取消/kill后恢复",
      "必需子例 test_051_03_ownership：上述每个阶段留他人同前缀目录/活进程"
    ],
    "pass_criteria": [
      "test_051_03_download_interrupt：完整旧组合可用，取消不发布，重试幂等",
      "test_051_03_verify_interrupt：无混合锁/未校验包，历史失败保留",
      "test_051_03_stage_interrupt：只见旧/完整新组合，未完成组合不发布",
      "test_051_03_switch_interrupt：每个切点仅旧或完整新组合，已完成切换可对账，不伪造取消前完成",
      "test_051_03_ownership：只清登记精确路径/启动身份进程，旁观资源不变",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "effect ledger",
      "前后包/锁hash",
      "取消恢复日志",
      "旁观资源"
    ]
  },
  {
    "id": "TEST-051-04",
    "requirement_id": "REQ-051",
    "acceptance_id": "AC-051-04",
    "check_id": "integration",
    "fixture": "本地故障注入上游404/不兼容/安装失败，以及 Codex/Claude/Pi 三适配器各自的缺认证/429/503/provider内容过滤原始错误夹具；required AC和degradable AC各一组；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_051_04_degraded_valid：注入404/不兼容/安装失败并生成合法降级输入",
      "必需子例 test_051_04_degraded_missing：分别去掉diagnostic与upstream_ref",
      "必需子例 test_051_04_degraded_required：把REQ-051或其它required检查标DEGRADED",
      "必需子例 test_051_04_provider_classes：Codex/Claude/Pi分别注入auth/429/503/内容过滤原生错误"
    ],
    "pass_criteria": [
      "test_051_04_degraded_valid：仅CR-001插件项可降级，执行绑定/诊断ArtifactRef/真实上游引用完整，fixture不冒充live",
      "test_051_04_degraded_missing：各被拒绝，不满足降级",
      "test_051_04_degraded_required：拒绝，required不因降级满足",
      "test_051_04_provider_classes：各原因分开且原始错误保留，过滤为provider_content_filter、不当能力不足，不自动耗尽重试/假插件降级",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "诊断工件与hash",
      "降级结构校验",
      "错误分类及发布拒绝理由"
    ]
  },
  {
    "id": "TEST-051-05",
    "requirement_id": "REQ-051",
    "acceptance_id": "AC-051-05",
    "check_id": "tui-pty",
    "fixture": "HoH TUI 的设置→插件表单，隔离配置启用三插件；Commander 选择 Pi、QA 选择 Pi，RPC 无 custom UI；adapter schema 匹配/不匹配各一例；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_051_05_form_edit：真实PTY到设置→插件并键盘编辑三插件配置",
      "必需子例 test_051_05_invalid_value：PTY提交非法字段",
      "必需子例 test_051_05_save_reopen：合法保存后关/重开表单",
      "必需子例 test_051_05_schema_mismatch：PTY提交adapter schema不匹配配置",
      "必需子例 test_051_05_role_argv：从表单配置启动Commander=Pi和QA=Pi并doctor"
    ],
    "pass_criteria": [
      "test_051_05_form_edit：入口可达、来源/版本/字段可读，RPC无UI不妨碍HoH表单",
      "test_051_05_invalid_value：显示字段错误且旧配置字节不变",
      "test_051_05_save_reopen：经adapter校验及CAS原子写，重开一致、不写原生用户目录",
      "test_051_05_schema_mismatch：明确拒绝且保旧配置/诊断可见",
      "test_051_05_role_argv：Commander禁扩展且无-e，QA加载锁定三插件，doctor区分两角色",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "真实构造argv",
      "会话配置目录",
      "设置前后hash",
      "doctor输出"
    ]
  },
  {
    "id": "TEST-055-01",
    "requirement_id": "REQ-055",
    "acceptance_id": "AC-055-01",
    "check_id": "integration",
    "fixture": "B上功能a已验证；C修复b却使a回归；同一候选同一TEST有FAIL后PASS，并有一组超时无结论后PASS的对照；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_055_01_regression_issue：在B通过a后于C修b导致a失败",
      "必需子例 test_055_01_fail_pass：同候选同TEST先FAIL后PASS并反序读取聚合",
      "必需子例 test_055_01_inconclusive_pass：同候选先无结论超时再完整PASS",
      "必需子例 test_055_01_low_space_window：使检查执行期间可用空间低于observability.min_free_bytes后退出0并写PASS行，再恢复空间重跑",
      "必需子例 test_055_01_low_space_fail_then_pass：基线B上a已通过；候选C在低空间窗口内运行a，非零退出并写明确FAIL行，工件齐全且未超时；恢复空间后在同一候选重跑通过",
      "必需子例 test_055_01_low_space_invalid：低空间窗口内的检查退出0却缺一个声明工件；恢复空间后在同一候选重跑通过",
      "必需子例 test_055_01_low_space_no_test_rows：没有TEST行的required检查（build）在低空间窗口内退出0，恢复空间后在同一候选重跑通过；对照组在窗口内以1退出，再重跑通过",
      "必需子例 test_055_01_low_space_degraded：可降级检查在低空间窗口内本来得到合规DEGRADED，恢复空间后在同一候选重跑得到合规DEGRADED",
      "必需子例 test_055_01_low_space_threshold：六条记录，前五条退出0、全为PASS：两个值都为0；阈值1073741825；产品驱动生效32 MiB而记成16 MiB；tools/run_check.py的记录写16 MiB；产品驱动生效16 MiB并如实记录，命令结束后改配置并重启host；第六条同第三条，但以1退出并有明确FAIL行。再在前四条与第六条各自的候选上以正确阈值重跑通过",
      "必需子例 test_055_01_seal_deferred：检查写出明确FAIL行后，可用空间一直低于阈值直到封存，对象写入被拒；重启host，保持低空间超过10分钟（注入时钟）并反复补收；恢复空间，收取后重跑通过；再以本来会PASS的检查重复一遍",
      "必需子例 test_055_01_seal_deferred_tampered：seal_deferred之后、空间恢复之前改写一个原始产物，恢复空间后收取，再重跑通过",
      "必需子例 test_055_01_evidence_unwritable：在真实写满的文件系统上结束一次检查，使待收取记录也写不进去；重启host，再腾出空间",
      "必需子例 test_055_01_evidence_unwritable_rerun：产品驱动与tools/run_check.py各一组：检查报evidence_unwritable，腾出空间后直接经各自的驱动在同一候选上重跑同一检查并PASS，再冻结新的候选并在其上PASS；对照组（产品驱动）在命令运行期间kill -9 host而执行单元仍活动，重启后在同一候选上重跑并PASS",
      "必需子例 test_055_01_result_unknown_after_exit：产品驱动与tools/run_check.py各一组：检查命令没有输出、以1退出，驱动取得退出码之后、做任何写入之前被SIGKILL；重启host，再经各自的驱动在同一候选上重跑同一检查并PASS，最后在新的冻结候选上PASS",
      "必需子例 test_055_01_result_unknown_marker：产品驱动与tools/run_check.py各三行，驱动都已取得退出码1、随后被SIGKILL：改写结束标记失败（注入ENOSPC）而旧值仍读作运行中；结束标记已改写为已结束；结束标记文件被删去。每行重启后在同一候选上重跑并PASS",
      "必需子例 test_055_01_interrupted_unit：产品驱动一组：命令正在输出且没有FAIL行时kill -9 host，命令仍在它的unit中运行；重启host，对账后在同一候选上重跑并PASS。产品驱动另一组：interrupted行落盘之后、停止unit之前再次kill -9 host并重启，再重跑并PASS。tools/run_check.py一组：命令运行期间它被SIGKILL，再重跑并PASS",
      "必需子例 test_055_01_interrupted_unproven：产品驱动六行，都先在检查执行期间kill -9 host，重启时分别为：unit已不在；unit仍登记但为failed；同名unit已重建，InvocationID不同；命令主进程已以1退出，它用setsid留下的子进程使unit仍活动；主进程仍在，但结果文件已有明确FAIL行；启动行的unit为null。每行再在同一候选上重跑并PASS",
      "必需子例 test_055_01_interrupted_unwritable：kill -9 host后重启，unit仍活动；六行：interrupted行写不进账本（注入ENOSPC）与冻结unit失败，各分为故障先解除、再次对账，以及故障解除前命令自己以1退出；第五行是interrupted行写完之后fsync与撤销都失败，先由两个增量读取者核对，再解除故障；第六行同第五行，但在补做fsync之前模拟崩溃令该未同步行消失且重启后unit已不在。每行再在同一候选上重跑并PASS",
      "必需子例 test_055_01_check_unit：验证Attempt经产品驱动运行一项检查，读取启动行、unit与命令的环境；检查的scope里一个去掉标记环境、已脱离父进程的进程提交ApproveSpec；取消该Attempt；再在用户systemd管理器不可用的环境中运行一次检查",
      "必需子例 test_055_01_ledger_append：两个驱动在同一候选上同时各运行一项检查；使启动行追加失败（真实写满的文件系统），腾出空间后重跑并PASS；产品证据入库之后、recorded行追加之前kill -9 host并重启；使tools/run_check.py在execution.json经atomic_json落盘并fsync之后的终态追加失败且撤销成功；最后在各自的副本上使启动行写完之后的fsync与撤销都失败、改坏账本一行、删去账本、恢复一份在终态追加失败之前生成的备份",
      "必需子例 test_055_01_ledger_broken_tail：四行，残行的两种来源各配两种后来的写者。来源：产品驱动在追加启动行的中途被SIGKILL，留下没有换行的末行；产品驱动的启动行完整落盘，命令以1退出，驱动在做任何写入之前被SIGKILL，随后这一行只失去末尾的换行。每行都另有一项检查的命令仍在它的unit中运行。重启host并对账，再由后来的写者（产品驱动；tools/run_check.py）在同一候选上重跑同一检查，由两个读取者读取，最后在新的冻结候选上PASS",
      "必需子例 test_055_01_cross_driver_lost_result：同一候选上，tools/run_check.py先运行一项检查，命令以1退出，它在写出execution.json之前被SIGKILL；再由产品驱动以QA Attempt为生产者运行同一检查并PASS；最后在新的冻结候选上由产品驱动PASS",
      "必需子例 test_055_01_terminal_unconfirmed：前置次序核对（execution.json或产品证据行先于recorded终态行持久落盘）与五行对照，均由tools/run_check.py在启动行已fsync、execution.json经atomic_json持久落盘后追加recorded行：第一行正常追加；第二行fsync失败且撤销成功；第三行终态写到一半且撤销失败；第四行完整recorded行写入但fsync与撤销都失败（另配两份副本：一份该execution.json记录明确FAIL，一份随后篡改或删去该execution.json）；第五行在第四行之后模拟崩溃令该未同步recorded行消失。各行由产品读取者与traceability.py判定，第五行并在同候选重跑PASS与新候选PASS",
      "必需子例 test_055_01_ledger_broken_middle：四行，两种中间行损坏形状各配两种驱动，且账本末行均有完整换行：中间一行JSON无法解析；中间一行JSON合法但摘要链不匹配。分别让产品驱动与tools/run_check.py尝试在该候选上追加并运行检查，记录尝试前后账本字节，再由两个读取者复核"
    ],
    "pass_criteria": [
      "test_055_01_regression_issue：按影响闭包运行并开含a/B/C引用的regression Issue，原始attempt/stdout/stderr均留存",
      "test_055_01_fail_pass：投影FLAKY、strict未满足，读取顺序不改变历史",
      "test_055_01_inconclusive_pass：超时不写验收行，投影PASS而非FLAKY，记录不删除",
      "test_055_01_low_space_window：execution.json的disk_space记下阈值与最低可用空间；窗口内的PASS不写PASS验收行、不满足门禁也不开regression Issue，原因为LOW_SPACE；恢复后的完整重跑使投影为PASS而非FLAKY，两次记录都保留；产品投影与traceability.py对同一条记录得出相同结论，把窗口判定去掉的变体使断言变红；检查级先UNKNOWN后PASS，轮次关闭先未定后通过，不登记失败项；只从acceptance::INCONCLUSIVE去掉LOW_SPACE的变体使检查级与轮次两项断言变红",
      "test_055_01_low_space_fail_then_pass：窗口内的FAIL验收行与regression Issue同没有窗口时逐项相同；重跑后投影为FLAKY且strict未满足，产品投影与traceability.py一致；检查级为FLAKY，轮次关闭为失败并登记该失败项；把窗口内一切结果都当作无结论的变体使断言变红",
      "test_055_01_low_space_invalid：outcome为INVALID，同一事务否决候选并写integrity_violation；重跑的PASS不解除否决，候选仍不能被接受；逐TEST与检查级都为INVALID",
      "test_055_01_low_space_no_test_rows：前者outcome为FAIL（LOW_SPACE），检查级先UNKNOWN后PASS，轮次关闭不登记check-fail项，不开返工Issue；对照组的FAIL原因为空，是有结论的失败，重跑后为FLAKY",
      "test_055_01_low_space_degraded：窗口内的记录为LOW_SPACE无结论，不写DEGRADED行；检查级先UNKNOWN后DEGRADED，轮次关闭先未定后通过且不登记失败项；两次记录都保留",
      "test_055_01_low_space_threshold：前四条都被产品读取者与traceability.py以RECORD_INVALID拒绝，不算窗口外的PASS；只拒绝该记录，候选保持原状态且没有integrity_violation，重跑的PASS满足门禁；第五条有效，改配置与重启后仍按启动事实的16 MiB判定；第六条同样被拒绝，但它的FAIL行留在历史里，重跑后为FLAKY；断言总行数为6",
      "test_055_01_seal_deferred：对象写入被拒时待收取记录已在磁盘上，不超过256 KiB，含身份、scope、disk_space与各产物sha256，标为seal_deferred，原始产物仍在；重启前后轮次都不关闭、候选不能被接受、同一检查的重跑不启动，反复补收失败后候选仍不是STALE；恢复空间后恰有一条证据，record_id、起止时间与disk_space等于原值；FAIL一组重跑后为FLAKY，另一组先LOW_SPACE后PASS；把待收取记录移回对象写入之后的变体使断言变红",
      "test_055_01_seal_deferred_tampered：收取时判INVALID，同一事务否决候选并写integrity_violation；重跑的PASS不解除否决",
      "test_055_01_evidence_unwritable：检查以非零结束，原因为evidence_unwritable；重启前后与腾出空间之后，该候选的验收都为BLOCKED，各处都不显示为没有运行，原执行一直列为结果缺失；候选由VERIFYING置STALE（evidence_unrecoverable），Runtime不在它上面再安排验证；留在原处而没有持久摘要的产物不被收取；tools/run_check.py写不进execution.json时以非零退出并报同一原因；缺真实ENOSPC设施为FAIL",
      "test_055_01_evidence_unwritable_rerun：同一候选上重跑的PASS不满足门禁：产品组由产品读取者与traceability.py各自判定，run_check组由traceability.py判定，该检查都仍为BLOCKED，候选不能被接受；新候选上的PASS满足门禁，两个读取者一致；对照组先写下interrupted终态，重跑的PASS满足门禁；把阻塞改为腾出空间即结束的变体，与把结果缺失当作没有运行的变体，都使断言变红",
      "test_055_01_result_unknown_after_exit：两组的账本里，该执行都有启动行而没有留下结果；产品对账追加result_unknown终态，候选由VERIFYING置STALE；产品组由产品读取者与traceability.py各自判定，run_check组由traceability.py判定，该检查都为BLOCKED，同一候选上重跑的PASS不满足门禁；新候选上的PASS满足；把没有结束痕迹当作命令被中断的变体使断言变红",
      "test_055_01_result_unknown_marker：六行判定相同，都为RESULT_UNKNOWN，该检查为BLOCKED，重跑的PASS不满足门禁；产品组由两个读取者判定且一致，run_check组由traceability.py判定；由结束标记推出重跑资格的变体使断言变红；断言总行数为6",
      "test_055_01_interrupted_unit：产品组：host死后命令的输出继续增长；对账核对InvocationID与主进程之后，先有已落盘的interrupted行，后停止unit，次序由账本行与unit停止的时刻核对，之后scope为空；该执行没有PASS行且原因可查；重跑的PASS满足门禁，产品读取者与traceability.py一致。再次被杀的一组：账本里只有一条interrupted行，unit停止之后重跑才启动，重跑的PASS满足门禁。run_check组没有unit也没有对账，该执行为RESULT_UNKNOWN，traceability.py判该检查为BLOCKED，重跑的PASS不满足门禁。先停止unit再写interrupted的变体使断言变红",
      "test_055_01_interrupted_unproven：六行都为RESULT_UNKNOWN，没有interrupted行，该检查为BLOCKED，重跑的PASS不满足门禁，产品读取者与traceability.py一致；判定之后InvocationID相符的unit已停止，不相符的仍在运行；只看unit是否活动的变体使第四行变红；断言总行数为6",
      "test_055_01_interrupted_unwritable：前四行在故障期间账本里没有这次执行的任何终态行，重跑不启动，unit没有被停止，命令的输出继续增长，该检查为BLOCKED；故障先解除的两行由下一次对账写下interrupted再停止unit，重跑的PASS满足门禁；命令先自己结束的两行为RESULT_UNKNOWN，重跑的PASS不满足门禁；产品读取者与traceability.py一致；第五行写者记诊断ledger_unconfirmed（不报evidence_unwritable），完整可解析接链的interrupted行留在账本里，对两个增量读取者已是INTERRUPTED（不按结果缺失阻断也不满足检查），同时unit保持冻结、命令输出不再增长、重跑不启动，故障解除后的对账先补做fsync再停止unit，之后重跑的PASS满足门禁；第六行在未同步行丢失且unit不在后，账本无终态行，重启对账写result_unknown，两个读取者报BLOCKED，同候选重跑的PASS不满足门禁；把写不进去直接记为result_unknown的变体使故障先解除的两行变红，第五行解除冻结或把该情形报为evidence_unwritable的变体使该行变红；断言总行数为6",
      "test_055_01_check_unit：命令在由record_id派生名字的scope中运行，不在host的cgroup里；启动行的InvocationID、主进程pid与启动时间等于实际值，并在命令的第一条输出之前已落盘；命令的环境变量名清单与不用scope时相同；ApproveSpec返回403，reason为attempt_cgroup；取消后scope为空并停止，Attempt在这之前不结束；没有用户管理器时检查照常得到记录，启动行的unit为null",
      "test_055_01_ledger_append：两个驱动写进同一个文件，每行不超过4 KiB且所含摘要等于前一行的sha256，每次执行恰有一条启动行、至多一条终态行，recorded行的相对路径与摘要等于它的execution.json且在execution.json或证据行持久落盘之后才写入；启动行追加失败时写者撤销自己的追加，账本字节与追加前相同，命令没有启动（哨兵文件不存在），也没有execution.json，检查以非零结束，腾出空间后重跑的PASS满足门禁；入库后崩溃的执行由对账补上一条recorded行；execution.json已持久落盘而终态追加失败并撤销的run_check以诊断原因ledger_unconfirmed非零退出（绝不报evidence_unwritable），因账本无终态行，两个读取者把该检查报为BLOCKED；fsync与撤销都失败的启动行留在账本里，命令没有启动，该检查为BLOCKED；改坏一行或删去账本后，产品读取者与traceability.py都把该候选报为BLOCKED，原因为ledger_broken；恢复备份之后，账本仍含备份之后追加的全部行，丢失结果的检查仍为BLOCKED",
      "test_055_01_ledger_broken_tail：四行都拒绝追加，检查以非零结束并报ledger_broken，命令没有启动（哨兵文件不存在），对账也不追加，另一项检查没有interrupted行，它的unit已被停止；账本的长度与sha256在尝试前后相同；产品读取者与traceability.py都把该候选报为BLOCKED，原因为ledger_broken，再次重启后不变，候选不能被接受；新候选上的PASS满足门禁；先去掉残缺的末行再追加的变体使断言变红；断言总行数为4",
      "test_055_01_cross_driver_lost_result：产品读取者与traceability.py各自把该检查报为BLOCKED，并指出tools/run_check.py的那次执行，产品驱动的PASS补不上，候选不能被接受；那次执行没有进入产品的证据行，产品没有为它追加终态行，轮次也不等待它，候选由VERIFYING置STALE；新候选上的PASS满足门禁，两个读取者一致；产品读取者忽略另一驱动的执行的变体使断言变红",
      "test_055_01_terminal_unconfirmed：写recorded行前execution.json或产品证据行已持久（先写recorded再落盘execution.json的变体使断言变红）；第一行工具退出0，recorded行绑定可读execution.json，无账本阻断；第二行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable），账本无终态行，产品读取者与traceability.py均报BLOCKED；第三行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable），末行残缺，两个读取者均报ledger_broken；第四行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable，不承诺阻断），账本字节与第一行sha256相同，recorded行完整可解析接链且与可读execution.json摘要相符，两个读取者均按recorded终态核验该execution.json的真实结果（PASS无账本阻断，FAIL副本判FAIL/FLAKY不隐藏失败，execution.json被删或被篡改副本被拒绝）；第五行未同步recorded行消失后无终态行，两个读取者均报BLOCKED，同候选重跑PASS不满足，新候选PASS满足；把第四行报成evidence_unwritable的变体使断言变红；断言总行数为5",
      "test_055_01_ledger_broken_middle：四行全部拒绝追加，检查以非零结束并报ledger_broken，命令没有启动（哨兵文件不存在），账本长度与sha256在尝试前后完全相同；产品读取者与traceability.py再次核对均把该候选报为BLOCKED，原因为ledger_broken；仅检查末尾换行的写者变体在四行上均允许追加并使断言变红；断言总行数为4",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "逐test原始记录",
      "各次execution.json的disk_space与其摘要",
      "启动事实、待收取记录及其标记在封存被拒、重启、收取三个时点的内容",
      "执行账本全文与链核对结果，每次尝试追加前后的长度与sha256，结束标记文件的内容",
      "检查scope的ActiveState、InvocationID、冻结状态、主进程pid与启动时间，以及写下interrupted与停止unit的时刻",
      "检查级标签、轮次关闭的分类与失败项",
      "Issue及fingerprint",
      "历史聚合与候选门禁"
    ]
  },
  {
    "id": "TEST-055-02",
    "requirement_id": "REQ-055",
    "acceptance_id": "AC-055-02",
    "check_id": "integration",
    "fixture": "模块依赖图含传递依赖及未知影响文件；产品矩阵计划含 Ubuntu24.04/26.04 × Python3.12/3.14 四格；integration 有明确标为 fixture 的四格执行器，另锁定本机实际 Python3.12/3.14 两解释器；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_055_02_impact_closure：已知修改、未知文件和release分别求检查集",
      "必需子例 test_055_02_fixture_matrix：fixture执行器产生两OS×两Python四格，其中一格FAIL；再漏一格",
      "必需子例 test_055_02_python_312：实际锁定Python3.12执行路径/过长文件名夹具",
      "必需子例 test_055_02_python_314：实际锁定Python3.14执行相同边界夹具",
      "必需子例 test_055_02_missing_interpreter：移除一个必需解释器后运行",
      "必需子例 test_055_02_table_reports_all_rows：在一张多行的表驱动检查中同时破坏首行、中间行与末行，再从起始列表删去一列",
      "必需子例 test_055_02_host_prerequisites：声明一个子例的宿主前提（工具版本、文件系统类型、完整git历史），再分别使每项不成立"
    ],
    "pass_criteria": [
      "test_055_02_impact_closure：已知含传递相关AC/TEST，未知和release取full required suite",
      "test_055_02_fixture_matrix：聚合失败/未满足且格/版本独立，明确fixture不称双OS实跑",
      "test_055_02_python_312：实际版本/argv/结果齐全，断言正确且不以另一解释器结果代替",
      "test_055_02_python_314：实际版本/argv/结果齐全且断言通过",
      "test_055_02_missing_interpreter：明确NOT_RUN/BLOCKED或失败且不能全行PASS，不删矩阵格",
      "test_055_02_table_reports_all_rows：一次红跑列出三行的观测值与期望值；总行数断言使删列变红，不能因剩余行全绿而PASS",
      "test_055_02_host_prerequisites：先列出不成立的前提并以非零退出，子例不产生PASS行；宿主事实经注入进入属性类测试，测试不直接调用在线宿主门控",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "依赖闭包",
      "检查选择列表",
      "矩阵环境摘要",
      "路径边界stdout/stderr"
    ]
  },
  {
    "id": "TEST-055-03",
    "requirement_id": "REQ-055",
    "acceptance_id": "AC-055-03",
    "check_id": "recovery",
    "fixture": "同一冻结候选上并行的QA与Reviewer，各有独立证据根、worktree、进程身份；第三方同前缀目录内有哨兵；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_055_03_parallel_isolation：同候选QA/Reviewer并行缓存生成，取消一方清理",
      "必需子例 test_055_03_source_pollution：让验证者改候选内容",
      "必需子例 test_055_03_nested_evidence：内层带外层检查环境启动后运行失败用例",
      "必需子例 test_055_03_signal_cleanup：让父环境忽略信号再取消检查",
      "必需子例 test_055_03_killed_check_no_process：在忽略SIGINT的父环境中启动带tmux与ssh会话的检查，应用被STOP时SIGKILL检查进程；另登记一个pid为1的归属记录后清理",
      "必需子例 test_055_03_single_run_entry：在忽略SIGINT且带外层HOH变量的父环境中，由QA、Reviewer与串起两个检查的组合包装器各启动检查；再分别去掉入口中的一项处置、加入一个绕过入口的启动点"
    ],
    "pass_criteria": [
      "test_055_03_parallel_isolation：输出均候选外登记根，tree/未跟踪清单不变，另一方/旁观哨兵不变",
      "test_055_03_source_pollution：前后核对失败、候选检查无效，不签PASS",
      "test_055_03_nested_evidence：内层剥离外层HOH变量，外层无串入test行",
      "test_055_03_signal_cleanup：检查恢复默认信号且响应取消，只结束本方pid+启动身份进程",
      "test_055_03_killed_check_no_process：记录的SigIgn为默认处置；限定时间内列出的存活进程为空（按pid+启动时间核对）；pid 1的登记被拒绝且未发信号；去掉结束机制的变体留下进程并使断言变红",
      "test_055_03_single_run_entry：三个启动者（包装器按每个阶段计）的SigIgn、环境变量名清单、会话与归属登记各项断言相同且都成立；去掉入口中任一项处置时三者同时变红；绕过入口的启动点被守卫列出位置并使它变红，或不能编译",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "两方执行根与hash",
      "候选前后清单",
      "进程boot_id/pid/start_time",
      "嵌套环境与test-results",
      "各启动者的SigIgn、环境变量名、会话与归属记录；守卫列出的启动点"
    ]
  },
  {
    "id": "TEST-055-04",
    "requirement_id": "REQ-055",
    "acceptance_id": "AC-055-04",
    "check_id": "integration",
    "fixture": "同一缺陷family连续两轮出现但其它AC仍增长；互补Reviewer使用不同编号段，对同一缺陷给出相反结论；另一序列达到4轮与5轮；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_055_04_two_families：同family连续两轮出现且其它AC有进展，重启再推进",
      "必需子例 test_055_04_conflicting_reviews：互补reviewer不同编号段给相反结论，尝试多数解除",
      "必需子例 test_055_04_round_four_medium：第4轮无critical/high但有medium/low，修复后冻结新候选",
      "必需子例 test_055_04_round_five_high：第4轮仍high，设计修正后全新会话仅核这些项，第5轮仍high",
      "必需子例 test_055_04_series_mapping：对同series处置产生多个候选和verification round并重启",
      "必需子例 test_055_04_guard_required：对连续两轮的同family先提交只列出“已修/不受影响”位置的设计修正，再提交指明唯一出口并带守卫的设计修正，并加一个绕过该出口的调用点",
      "必需子例 test_055_04_relaxed_assertion：修复提交把一条既有断言的期望改宽、删去另一条并给第三条加skip，使测试变绿后送审；随后恢复断言"
    ],
    "pass_criteria": [
      "test_055_04_two_families：必须先有设计修正，series/family/轮号不因进展或重启清零",
      "test_055_04_conflicting_reviews：session+finding_id唯一，去重仍保留来源，只有复现证据可裁决",
      "test_055_04_round_four_medium：medium红绿由Runtime核对/Commander决定，low入包；新候选仍完整QA/独立Review/Candidate Gate，缺报告即阻断",
      "test_055_04_round_five_high：只允许一次最终复核，随后BLOCKED，无第6轮绕过",
      "test_055_04_series_mapping：关联可追溯、轮号不混用，修复diff核对不重开全量设计讨论，FAIL/未满足AC不因上限变PASS",
      "test_055_04_guard_required：前一份不被接受为设计修正，同family修复不得继续；后一份接受，绕过唯一出口的调用点使守卫变红，去掉守卫的变体使本断言变红",
      "test_055_04_relaxed_assertion：三处断言变化都列入审查输入并各有finding，在恢复或给出规格依据前不能RESOLVED；恢复后断言重新生效，原失败仍按结论规则判定",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "review series与计数",
      "design correction ArtifactRef",
      "finding来源及处置",
      "阻塞事件与原始报告"
    ]
  },
  {
    "id": "TEST-055-05",
    "requirement_id": "REQ-055",
    "acceptance_id": "AC-055-05",
    "check_id": "integration",
    "fixture": "候选C的轮次级与汇合级FLAKY各一组，已保留FAIL/PASS历史；原栅栏J已有joined事实；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_055_05_cannot_wash：在同C轮次/汇合FLAKY后分别同内容refreeze、重跑、隔离required测试",
      "必需子例 test_055_05_new_candidate_barrier：在已有joined J后修复出新提交C2并独立验证",
      "必需子例 test_055_05_reproduction_timeline：对一次已保留的FLAKY失败提交两份复现：一份报错文本相同但先后次序与写入者不同，一份时间线对齐"
    ],
    "pass_criteria": [
      "test_055_05_cannot_wash：三种均不能满足，原FAIL/PASS历史与required测试保留",
      "test_055_05_new_candidate_barrier：C2绑定新证据，解除汇合flaky用新栅栏非J；未通过仍阻断，不删除旧历史",
      "test_055_05_reproduction_timeline：前一份被拒并指出首个不一致的事件；后一份可引用进诊断；两者都不改变C的FLAKY历史",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "旧新candidate与栅栏",
      "拒绝同内容记录",
      "FAIL历史hash",
      "新候选QA/Review记录"
    ]
  },
  {
    "id": "TEST-056-01",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-01",
    "check_id": "integration",
    "fixture": "产品发布判定器有完整正对照输入，绑定candidate/tree/spec/environment/test_plan及单一rel(C,V)的成员清单/hash；另分别构造空AC/空检查、缺test、skip/mock、hash错、旧规格/候选、独立会话复用、缺原生记录、缺live agent、soak不足、遗留high；另有 Hermes 召回或模型 claim 声称已PASS/已关闭high、但删去相应观察的变体；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_056_01_valid_fixture：完整candidate/tree/spec/environment/test_plan和同版本全量观察进入Runtime发布判定器",
      "必需子例 test_056_01_empty_scope：分别置空AC、检查集合",
      "必需子例 test_056_01_missing_test：从正对照删除一个必需TEST或其命名子例",
      "必需子例 test_056_01_skip_mock：分别将必须观察换SKIPPED或mock",
      "必需子例 test_056_01_identity_hash：分别改hash、spec或candidate为旧身份",
      "必需子例 test_056_01_independence_native：分别复用开发/QA/Review会话或去掉原生记录",
      "必需子例 test_056_01_live_soak：分别缺一种required live agent、少soak时长或少live轮数",
      "必需子例 test_056_01_high_claim：分别留high、仅用模型或Hermes召回声称PASS/修复",
      "必需子例 test_056_01_interim_only：只有最后候选/里程碑或v0.1成功而无全量v1证据",
      "必需子例 test_056_01_low_space：把正对照中一条required记录分别换成低空间窗口内产生的同名PASS、缺disk_space字段的PASS、最低值为null的PASS、阈值与最低值都为0的PASS、生效32 MiB而记成16 MiB的PASS；另在同一V内保留一条窗口内的同名FAIL再补正常PASS",
      "必需子例 test_056_01_low_space_history：在各自独立的V内依次放入五种历史：窗口内无FAIL行的记录后正常PASS；窗口内明确FAIL后正常PASS；窗口内INVALID后正常PASS；没有TEST行的build在窗口内退出0后正常PASS；plugin-live在窗口内本来合规的DEGRADED后正常的合规DEGRADED",
      "必需子例 test_056_01_measurement_wrapper：在HoH自身integration的正对照上逐行只改一项：wrapper.json的proof_ok不为true、没有released、文件缺失、exec_id与m4-measurements.json的post_seal.exec_id不符而摘要正确、sha256与绑定记录不符而exec_id正确",
      "必需子例 test_056_01_wrapper_final_exit：内层检查成功，proof_ok为true、有released、exec_id与sha256都正确，只把包装器的最终结果改为result=FAIL且exit=1、result=DONE且exit=1、result=SKIPPED且exit=78各一行",
      "必需子例 test_056_01_identity_artifact：在plugin-live的正对照上，汇总完成后分别替换、删除一份会话身份判定工件，再把它从对应AC的raw_evidence中去掉",
      "必需子例 test_056_01_unlisted_lost_result：候选C上先记录traceability，再使required检查build的一次执行丢失结果，然后重跑build并PASS；发布清单只列这次PASS与先前的traceability。三行：结果因写满而写不进去（evidence_unwritable）；驱动取得退出码后被SIGKILL（RESULT_UNKNOWN）；丢失发生在清单写成之后",
      "必需子例 test_056_01_ledger_chain：在正对照上逐行只改一项：改坏账本中间一行；删去末尾几行，使账本不再延伸清单所记的head；账本缺失；末行没有换行；清单缺ledger字段；清单列出的一次执行在账本里没有recorded行；recorded行的摘要与execution.json不同；build另有一次执行以recovered终态结束；build另有一次执行没有终态。另有对照：清单写成之后正常追加一次完整执行",
      "必需子例 test_056_01_ledger_broken_tail：V的required记录已经齐全，发布清单M也已写成，V尚未提交；同一根里tools/run_check.py再运行一次build，启动行完整落盘，命令以1退出，它在写出execution.json之前被SIGKILL；随后这一行只失去末尾的换行。两行：后来尝试运行build的写者为产品驱动；为tools/run_check.py。之后由两个增量读取者读取，请求提交V，并以M运行release_gate.py --manifest",
      "必需子例 test_056_01_cross_driver_lost_result：候选C上tools/run_check.py先运行build，命令以1退出，它在写出execution.json之前被SIGKILL；再由产品驱动以V的持久生产者运行build并PASS，其余required记录齐全，清单只列出产品驱动的这次PASS。另有对照：另一候选上tools/run_check.py的build正常PASS，而产品驱动没有运行build",
      "必需子例 test_056_01_terminal_unconfirmed：同一项目根、候选C已有合法发布清单M（账本head为H，build为required）；tools/run_check.py另运行一次未列入M的build，启动行已fsync，execution.json经atomic_json持久落盘后追加recorded行，分五行：第一行正常追加；第二行fsync失败且撤销成功；第三行终态写到一半且撤销失败；第四行完整recorded行写入但fsync与撤销都失败，之后再正常追加一项检查（另配两份副本：该build的execution.json为FAIL，以及该execution.json随后被删或被篡改）；第五行在第四行之后模拟崩溃令该未同步recorded行消失。另设对照：该次build连execution.json都写不进去。各行分别由两个增量读取者读取，并以M运行release_gate.py --manifest及以新V请求产品提交",
      "必需子例 test_056_01_ledger_broken_middle：V的required记录齐全且合法发布清单M已写成，V尚未提交，账本末行换行完整；四行，两种中间行损坏形状（中间一行JSON无法解析；中间一行JSON合法但摘要链不匹配）各配两种尝试追加build的写者（产品驱动；tools/run_check.py）。记录尝试前后的账本字节，再由两个增量读取者读取、请求提交V，并以M运行release_gate.py --manifest",
      "必需子例 test_056_01_refusal_leaves_run：对上面每个负例记录请求前后的Run状态、releases行与hoh -p退出码"
    ],
    "pass_criteria": [
      "test_056_01_valid_fixture：仅完整正对照可发布，fixture不是HoH v1完成声明",
      "test_056_01_empty_scope：各拒绝并列空集合/缺项",
      "test_056_01_missing_test：拒绝，保留缺失明细，不以同TEST剩余PASS洗白",
      "test_056_01_skip_mock：各不满足真实required义务",
      "test_056_01_identity_hash：逐一拒绝，旧证据仅历史",
      "test_056_01_independence_native：各拒绝，不只比HoH外层id",
      "test_056_01_live_soak：各拒绝，原72h/20轮及三Agent门槛不变",
      "test_056_01_high_claim：缺观察/未关闭Issue仍阻断，不改accepted或Issue事实",
      "test_056_01_interim_only：不能输出v1 COMPLETED，截图/exit0不替代证据",
      "test_056_01_low_space：前三种都列为缺项并拒绝，后两种判为无效记录并拒绝，release_gate.py、traceability.py与发布投影读同一个disk_space字段且结论一致；前三种换回正常重跑的PASS后恢复为可发布结论；含窗口内FAIL的一组为FLAKY，补上的正常PASS不能使它可发布",
      "test_056_01_low_space_history：第一、四种先列为缺项，补上正常PASS后可发布；第二种为FLAKY，不能发布；第三种全局否决候选，新建V也不能发布；第五种先列为缺项，补上后按policy为COMPLETED_DEGRADED；五种的逐TEST与检查级结论都与共同约定11的表相同，断言总行数为5",
      "test_056_01_measurement_wrapper：五行各自被release_gate.py与traceability.py判FAIL，并指出不成立的那一项，内部exit 0不能替代；不带测量包装要求的普通项目不受此规则影响",
      "test_056_01_wrapper_final_exit：三行都被release_gate.py与traceability.py拒绝；前两行判FAIL，SKIPPED记为未测量、不产生满足证据；只核对proof_ok、released、文件存在与身份的判定器变体使断言变红；换回result=DONE且exit=0后恢复为可发布结论",
      "test_056_01_identity_artifact：前两种被traceability.py按结果行的引用拒绝，也被release_gate.py按raw_evidence拒绝；第三种被发布投影拒绝，它要求结果行引用的每份判定工件都在该AC的raw_evidence中；换回原工件与引用后恢复为可发布结论",
      "test_056_01_unlisted_lost_result：三行都被release_gate.py --manifest与产品的V提交各自拒绝，并指出清单没有列出的那次执行；只核对清单所列记录的判定器变体使断言变红；在没有丢失结果的新候选上，同样的检查与清单得到可发布结论；断言总行数为3",
      "test_056_01_ledger_chain：九行都被release_gate.py --manifest与产品的V提交各自拒绝，并指出不成立的那一项；改坏中间一行、账本缺失与末行没有换行的三行，原因为ledger_broken；recovered一行被拒绝，因为恢复出口没有启用；对照得到可发布结论；断言总行数为9",
      "test_056_01_ledger_broken_tail：两行都拒绝追加并报ledger_broken，build没有启动（哨兵文件不存在），账本的长度与sha256在尝试前后相同；产品读取者与traceability.py都把C报为BLOCKED，产品的V提交与release_gate.py --manifest都拒绝，四处的原因都是ledger_broken；新的冻结候选完整重跑后得到可发布结论；先去掉残缺的末行再追加的变体使四处断言都变红；断言总行数为2",
      "test_056_01_cross_driver_lost_result：产品读取者与traceability.py都把build报为BLOCKED，产品的V提交与release_gate.py --manifest都拒绝，四处都指出tools/run_check.py的那次执行；新的冻结候选由产品驱动完整重跑后得到可发布结论；对照中产品读取者与V提交把build列为缺项，工具的PASS不充当产品的独立验收证据；忽略另一驱动的执行的变体使四处断言都变红",
      "test_056_01_terminal_unconfirmed：第一行工具退出0，旧清单M与新V均无账本阻断；第二行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable），账本缺少终态，两个增量读取者报BLOCKED，旧清单M的release_gate.py --manifest与产品V提交均拒绝；第三行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable），末行缺换行，四处均以ledger_broken阻断/拒绝；第四行工具以诊断ledger_unconfirmed非零退出（非evidence_unwritable，不承诺阻断），账本字节与第一行sha256相同，recorded行完整可解析接链且绑定可读execution.json（摘要相符），之后再正常追加后两道门禁仍核验该execution.json并对旧清单M与新V给出无账本阻断的判定（execution.json被删或被篡改的副本被两道门禁拒绝；FAIL副本在读取者与新V中被判FAIL/FLAKY，不隐藏失败）；第五行未同步recorded行消失后无终态，四处均作为结果缺失阻断/拒绝，只有新的冻结候选重跑后可发布；对照中execution.json本身写不进去时工具报evidence_unwritable且无recorded行，四处均阻断/拒绝；断言总行数为5",
      "test_056_01_ledger_broken_middle：四行均拒绝追加并报ledger_broken，build没有启动（哨兵文件不存在），账本长度与sha256在尝试前后相同；产品读取者与traceability.py均把C报为BLOCKED，产品的V提交与release_gate.py --manifest均拒绝，四处原因都是ledger_broken；新的冻结候选完整重跑后得到可发布结论；仅检查末尾换行的写者变体在四行上均允许追加并使断言变红；断言总行数为4",
      "test_056_01_refusal_leaves_run：Run状态与请求前相同，releases表无新增行，hoh -p不以0退出且退出码符合REQ-004的表；正对照在同一判定器上得到可发布结论",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "逐条件负例表",
      "Runtime拒绝与manifest",
      "执行身份/hash",
      "最终RunResult",
      "Run状态、releases行与hoh -p退出码的前后对照",
      "执行账本全文、每次尝试追加前后的长度与sha256、清单所记的head，以及两个增量读取者与两道门禁各自的核对结果"
    ]
  },
  {
    "id": "TEST-056-02",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-02",
    "check_id": "integration",
    "fixture": "同Run的两个开发Task已在不同增量候选接受，最终C为ACCEPTED但inc(C)仅覆盖最后增量；V在创建时绑定C及发布义务，rel(C,V)与inc(C)互斥；正反例使用各自完整性有效的隔离夹具；发布前保存inc(C)成员（path/record_id/hash/scope）、逐TEST结论与增量acceptance_results快照。integration经真实检查驱动/traceability脚本和独立上下文生成器验证scope，原生Agent用明确标注的测试替身，不冒充live；同一顺序/重启子例复用原库/候选，不清历史，不同独立反例隔离。",
    "steps": [
      "必需子例 test_056_02_accepted_scope：两个增量Task接受后对最终ACCEPTED C触发V并完成全量发布义务",
      "必需子例 test_056_02_incremental_only：只保留C的增量成员，在已创建V下由驱动选release:<V>运行真实traceability",
      "必需子例 test_056_02_release_members：独立正对照在同一V记录其他required发布检查，再运行traceability；检查发布QA/Review的judgement/Prompt与最终投影",
      "必需子例 test_056_02_scope_binding：对照旧记录缺省与显式incremental；由增量/发布持久生产者分别执行，再尝试自报scope、跨V改绑、改名或复制成员",
      "必需子例 test_056_02_restart_dedup：重复release_request并在QA/Review收取间及记录重放时重启",
      "必需子例 test_056_02_ordinary_fail：完整性有效的发布检查/报告FAIL入库，再重读inc(C)和rel(C,V)",
      "必需子例 test_056_02_ordinary_pass：独立正对照中完整性有效的发布检查/报告PASS入库，再重读两种scope",
      "必需子例 test_056_02_integrity_invalid：分别篡改发布证据hash、检查期间源码后收取，并核对另一scope的发布请求",
      "必需子例 test_056_02_stale_cancel：分别换spec、换candidate及取消后送旧V结果",
      "必需子例 test_056_02_reverify_repair：无结论后同C建V2重验；FAIL/INVALID后尝试换id洗白，再修复新提交新候选",
      "必需子例 test_056_02_interrupted_check：在V的一项required发布检查执行期间kill -9 host，命令仍在它的unit中运行；重启host，直到V完成",
      "必需子例 test_056_02_interrupted_unit_gone：在V的一项required发布检查执行期间kill -9 host并结束它的unit，再重启host；在同一V与同一候选的新V下各重跑并PASS，再改用新候选",
      "必需子例 test_056_02_pending_then_interrupted：在V的一项required发布检查执行期间kill -9 host，命令仍在它的unit中运行；重启host而interrupted行写不进账本（注入ENOSPC），请求提交V；在命令主进程仍在运行时解除故障，直到V完成。另一组写入完整interrupted行后fsync与撤销都失败，先核对读取者与unit停止前的重跑，再解除故障直到V完成；并在副本上令该未同步行因崩溃消失且重启后unit已不在",
      "必需子例 test_056_02_pending_then_unknown：前提与故障同上一例，但故障解除之前命令先自己以1退出；解除故障后，在同一V与同一候选的新V下各重跑并PASS，再改用新候选",
      "必需子例 test_056_02_seal_deferred：V的一项required发布检查在低空间下封存被拒，重启host并请求提交V，再恢复空间直到V完成；另一组把未了结的记录放在同一候选的inc(C)；第三组使该检查报evidence_unwritable，腾出空间后在同一V与同一候选的新V下各重跑并PASS，再改用新候选"
    ],
    "pass_criteria": [
      "test_056_02_accepted_scope：覆盖profile全required，独立QA/Review，无verification.round_opened，源Task/C及增量验收投影不变",
      "test_056_02_incremental_only：members(release:<V>)不能借inc(C)补缺项；报告不满足且退出非零，保存真实成员清单与缺失项",
      "test_056_02_release_members：本V成员齐全且规则成立时真实traceability退出0；QA/Review只引用各自读取时的rel(C,V)成员；traceability晚于其他required记录，投影与traceability的判定输入清单逐项相等且verdict绑定同一hash；不借其他V或inc(C)成员",
      "test_056_02_scope_binding：缺省等于incremental；驱动环境值与execution.json.evidence_scope及持久归属一致，冻结argv逐字不变；members(scope)只返回相等scope，跨scope的普通PASS/FAIL既不满足也不污染；自报/错绑/移动拒绝，不因字段损坏漏掉本scope无效成员",
      "test_056_02_restart_dedup：单活动义务，V/record_id去重，scope/义务绑定与原生身份保持，旧记录不迁移，全部行可追溯",
      "test_056_02_ordinary_fail：FAIL仅失败V、登记有主Issue并阻断发布；C仍ACCEPTED、源Task不迁移；inc(C)成员/逐TEST结论/增量acceptance_results等于发布前快照；rel(C,V)保留FAIL，不能被增量PASS或另一V的PASS抵消",
      "test_056_02_ordinary_pass：PASS仅属rel(C,V)，不能补inc(C)或别的V；C/源Task不迁移，inc(C)成员/逐TEST结论/增量acceptance_results等于发布前快照；发布仍核全局否决与Issue",
      "test_056_02_integrity_invalid：任意scope发现的INVALID在record_evidence同事务否决C并写integrity_violation/唤醒Commander；所有发布义务及Candidate Gate均被全局否决，不因成员隔离漏掉；发布行仍不插入acceptance_results、不新增PASS/DEGRADED，源Task不被偷偷迁移",
      "test_056_02_stale_cancel：旧义务仅历史/取消不推进，Run不COMPLETED，记录保留且不改绑到新身份",
      "test_056_02_reverify_repair：每次重跑新建V，rel(C,V1)保留且与rel(C,V2)互斥，V2判定不并入V1成员；旧FAIL/verdict不改写、未解决Issue不因新id清除；INVALID仍全局否决；返工新候选须完整Candidate Gate及自己的全量发布证据",
      "test_056_02_interrupted_check：kill到reconcile开始≤30 s；对账先写下该执行的interrupted行，再停止仍活动的unit；被中断的执行没有PASS行，原因可查；重跑的记录仍属同一V，其它记录每条恰一份且绑定等于V，少了重跑则V不完成；V完成后的清单也被release_gate.py --manifest接受",
      "test_056_02_interrupted_unit_gone：该执行为RESULT_UNKNOWN，没有interrupted行；同一V与新V都不能提交，以各自的PASS写成的清单也被release_gate.py --manifest拒绝；C保持ACCEPTED，新候选完整通过Candidate Gate后它自己的V才能完成；把unit不在当作命令被中断的变体使断言变红",
      "test_056_02_pending_then_interrupted：故障期间账本里没有这次执行的终态行，unit没有被停止，命令的输出继续增长，该检查为BLOCKED，V不能提交，重跑不启动；故障解除后的对账先写下interrupted行，再停止unit，重跑的记录属于同一V；V完成后的清单也被release_gate.py --manifest接受；另一组写者记诊断ledger_unconfirmed（非evidence_unwritable），完整可解析接链的interrupted行对读取者已是INTERRUPTED，但unit保持冻结、重跑仍等到故障解除且对账补做fsync并停止unit后才启动并属同一V，V完成后清单被接受；崩溃丢行副本无终态且unit已不在，对账写result_unknown，同一V与新V都不能提交，须换新候选；把写不进去直接记为result_unknown的变体使断言变红",
      "test_056_02_pending_then_unknown：故障期间的观测同上一例；故障解除后的对账写下result_unknown行，没有interrupted行；同一V与新V都不能提交，以各自的PASS写成的清单也被release_gate.py --manifest拒绝；C保持ACCEPTED，新候选完整通过Candidate Gate后它自己的V才能完成；命令结束之后仍写下interrupted的变体使断言变红",
      "test_056_02_seal_deferred：义务未了结时两组的V都不能提交，traceability与该检查的重跑都不启动；恢复后该记录以原record_id与原scope入库恰一次，窗口内本来的PASS仍是缺项，补上正常重跑后V才能完成；第三组的两个V都不能提交，C保持ACCEPTED，新候选完整通过Candidate Gate后它自己的V才能完成；去掉提交前核对的变体使断言变红",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/持久生产者及V/义务绑定",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "驱动HOH_EVIDENCE_SCOPE、execution.json.evidence_scope与冻结argv逐字比对",
      "inc(C)、rel(C,V1)、rel(C,V2)成员清单（path/record_id/hash/scope）",
      "增量成员不足的非零/本V成员齐全的零退出traceability报告",
      "发布QA/Review的judgement/Prompt成员引用与原生身份、两次重启记录",
      "traceability排序水位、发布投影与verdict绑定的判定输入成员清单/hash",
      "发布前后inc(C)逐TEST结论、增量acceptance_results及源Task/candidate快照",
      "所有scope完整性验证与C的全局INVALID事务/事件、保留的旧V及Issue"
    ]
  },
  {
    "id": "TEST-056-03",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-03",
    "check_id": "integration",
    "fixture": "最终候选单一rel(C,V)内的PASS记录分别缺v1所需codex/claude/pi或plugin列表；合法插件DEGRADED对照具有诊断与上游引用；REQ-051为required；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_056_03_live_profile：从完整v1 PASS记录分别删codex/claude/pi或Pi插件列表",
      "必需子例 test_056_03_valid_degraded：真实格式降级输入含诊断/上游，REQ-051完整PASS",
      "必需子例 test_056_03_invalid_degraded：分别required降级、DEGRADED检查引用PASS AC、删diagnostic/上游引用",
      "必需子例 test_056_03_interim_profile：同规则用v0.1 profile运行"
    ],
    "pass_criteria": [
      "test_056_03_live_profile：RowFact来自live-sessions，profile规则16拒不合要求PASS，不从claim补名单",
      "test_056_03_valid_degraded：按policy满足插件降级，结果COMPLETED_DEGRADED并列明细",
      "test_056_03_invalid_degraded：逐一拒绝，不过滤掉失败/否决行",
      "test_056_03_interim_profile：最多INTERIM_RELEASED，不是v1 COMPLETED",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "带profile投影",
      "live-sessions插件名",
      "降级明细",
      "两profile判定矩阵"
    ]
  },
  {
    "id": "TEST-056-04",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-04",
    "check_id": "integration",
    "fixture": "Run遗留OPEN/REOPENED critical/high，包括已取消源Task；物化state故意滞后；同fingerprint多Issue与超过50项确认集；当前候选比原Issue新；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_056_04_issue_snapshot：OPEN/REOPENED critical/high含取消Task、滞后物化state、同fingerprint多Issue及超过50项",
      "必需子例 test_056_04_confirm_absent：两方实际送达交集有至少一方RESOLVED且均无present",
      "必需子例 test_056_04_not_confirmed：分别未送达、缺观察、仅一方收到及同候选追加present",
      "必需子例 test_056_04_invalid_veto：确认过程中同候选追加INVALID"
    ],
    "pass_criteria": [
      "test_056_04_issue_snapshot：同一读快照按ADR-029状态函数生成确认集/open_issues，分批不漏项",
      "test_056_04_confirm_absent：同事务写absent并settle_all，验收失败Issue由新行求解",
      "test_056_04_not_confirmed：各继续阻断，不能用多数或物化旧state清除",
      "test_056_04_invalid_veto：否决阻断，出口只重验/返工/取消且取消不放行，Agent不能豁免",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "两方confirm_ids/观察",
      "absent/present事实",
      "同事务Issue事件",
      "快照水位与open_issues"
    ]
  },
  {
    "id": "TEST-056-05",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-05",
    "check_id": "recovery",
    "fixture": "完整发布输入的最终产物与build声明hash相同，release_validation V已完成且verdict绑定rel(C,V)的判定输入成员清单/hash；还有最后提交前后的kill点与重复release_request；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_056_05_atomic_release：分别在发布事务提交前/后kill并重复release_request",
      "必需子例 test_056_05_last_moment_hash：最后提交前改变产物hash",
      "必需子例 test_056_05_last_moment_issue：最后提交前追加high",
      "必需子例 test_056_05_last_moment_identity：最后提交前使候选/spec过期后重启"
    ],
    "pass_criteria": [
      "test_056_05_atomic_release：manifest/releases/run.result原子一致且幂等，绑定V及同一判定输入成员清单/hash，无无manifest的COMPLETED；恢复不能换成员集合",
      "test_056_05_last_moment_hash：复核失败，不发布，原记录保留",
      "test_056_05_last_moment_issue：最新Issue快照阻断，不用旧完成快照",
      "test_056_05_last_moment_identity：拒绝旧发布结论，不重造证据，最终状态仅Runtime判",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "发布manifest/hash",
      "releases与run.result",
      "恢复点",
      "提交前水位和拒绝证据",
      "V/verdict与发布traceability、投影的相同判定输入成员清单/hash"
    ]
  },
  {
    "id": "TEST-056-06",
    "requirement_id": "REQ-056",
    "acceptance_id": "AC-056-06",
    "check_id": "integration",
    "fixture": "本地裸远端与 HoH 登记的工作分支；P 上已有完整 rel(P,V1)；变基合入与合并提交两种方式，目标分支未前移与已前移两组；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_056_06_pr_head_refused：两种合入方式、两组tree下都只带P的证据请求发布F",
      "必需子例 test_056_06_copied_records：把P的记录复制、改名或改写commit后归到F",
      "必需子例 test_056_06_stale_merge_base：引用在旧合并基线上产生的CI结果",
      "必需子例 test_056_06_reverified_final：冻结F并以V2重新执行全部required发布检查后请求"
    ],
    "pass_criteria": [
      "test_056_06_pr_head_refused：四种组合都拒绝并列出F缺少的required证据；tree相同的一组同样拒绝；Run未COMPLETED、无releases行",
      "test_056_06_copied_records：绑定或摘要核对失败，按完整性规则处置，不计入rel(F,V2)",
      "test_056_06_stale_merge_base：核对父提交后拒绝，指出期望与实际的基线SHA",
      "test_056_06_reverified_final：候选清单的git_commit=F、git_tree=git rev-parse F^{tree}，candidate_id等于对该清单独立重算的identity；releases行按candidate_id联到同一候选行，manifest_sha256等于发布manifest的摘要，run_id与run.result相同；run.result通过现行协议schema；逐条证据的candidate_id与candidate_manifest摘要都是这一份；V1与P的记录字节不变",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "合入前后的refs、父提交与tree",
      "rel(P,V1)与rel(F,V2)的成员清单/hash",
      "冻结P与冻结F的候选清单及独立重算的identity",
      "发布manifest、releases行、candidates行与run.result"
    ]
  },
  {
    "id": "TEST-057-01",
    "requirement_id": "REQ-057",
    "acceptance_id": "AC-057-01",
    "check_id": "deployment",
    "fixture": "Ubuntu24.04与26.04 x86_64的全新隔离VM，候选构建包；三个受控目标项目分别为CLI/Web/service，均有可运行的vA/vB与数据；浏览器驱动已安装；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_057_01_ubuntu_2404_cli：fresh 24.04 VM上候选HoH验证CLI目标vA安装/PTY操作→vB升级→vA回滚",
      "必需子例 test_057_01_ubuntu_2404_web：fresh 24.04 VM上验证目标Web同一安装/浏览器关键操作/升级/回滚序列",
      "必需子例 test_057_01_ubuntu_2404_service：fresh 24.04 VM上验证service同一安装/请求/升级/回滚序列",
      "必需子例 test_057_01_ubuntu_2604_cli：fresh 26.04 VM上验证CLI完整序列",
      "必需子例 test_057_01_ubuntu_2604_web：fresh 26.04 VM上验证Web完整序列",
      "必需子例 test_057_01_ubuntu_2604_service：fresh 26.04 VM上验证service完整序列"
    ],
    "pass_criteria": [
      "test_057_01_ubuntu_2404_cli：每步原始日志/版本hash、PTY输入/退出及回滚原数据断言通过",
      "test_057_01_ubuntu_2404_web：真实进程/DOM/网络/数据断言与hash齐全，非HoH自身Web验收",
      "test_057_01_ubuntu_2404_service：健康/数据/版本hash逐步验证，旧数据回滚后可用",
      "test_057_01_ubuntu_2604_cli：同24.04 CLI判据独立实跑，非换HOME/容器",
      "test_057_01_ubuntu_2604_web：同24.04 Web判据独立实跑，截图只辅证",
      "test_057_01_ubuntu_2604_service：同24.04 service判据独立实跑，缺VM/驱动不能PASS",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "VM镜像/OS/架构",
      "包与binary hash",
      "PTY字节/浏览器trace/HTTP",
      "安装升级回滚日志"
    ]
  },
  {
    "id": "TEST-057-02",
    "requirement_id": "REQ-057",
    "acceptance_id": "AC-057-02",
    "check_id": "tui-pty",
    "fixture": "已有M4完整TUI与运行中的后台host，受控工程目标的检查有PASS/FAIL/NOT_RUN与可点击证据；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_057_02_navigate_evidence：真实PTY从Task/Issue打开PASS/FAIL/NOT_RUN检查及原始证据",
      "必需子例 test_057_02_detach_attach：运行中脱离再附着",
      "必需子例 test_057_02_pause_cancel：分别暂停与取消并重附",
      "必需子例 test_057_02_attach_window：脱离期间由宿主提交多于最近窗口的事件，再重附、向更早翻页，最后正常退出",
      "必需子例 test_057_02_pty_device_precondition：启动TUI后、投递第一个按键前核对被观察进程的exe与fd 0；另以</dev/tty与</dev/null启动各一次作反例"
    ],
    "pass_criteria": [
      "test_057_02_navigate_evidence：结果文字明确、引用指向正确候选/日志，截图不掩盖FAIL",
      "test_057_02_detach_attach：host/已接受任务继续，结果一致无重复派发",
      "test_057_02_pause_cancel：只走对应控制命令，状态和证据可查询",
      "test_057_02_attach_window：重附先见同一水位H的快照与有界最近历史，翻页取得脱离期间的全部已提交事件且无缺失或重复；重附不新增Run/Task/Attempt；按pid与启动时间核对，没有留下本场景启动的host进程",
      "test_057_02_pty_device_precondition：正例的fd 0链接以/dev/pts/开头且属于本场景的终端，之后才投递按键；两个反例在投递前明确失败并记录实际链接，不等到后续ioctl",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "PTY原始流及动作记录",
      "host/Attempt身份",
      "命令与事件",
      "证据hash"
    ]
  },
  {
    "id": "TEST-057-03",
    "requirement_id": "REQ-057",
    "acceptance_id": "AC-057-03",
    "check_id": "deployment",
    "fixture": "与057-01相同两种fresh VM；安装包损坏、依赖缺失、端口占用、迁移失败、旧binary面对高版本DB各一例；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_057_03_ubuntu_2404_bad_package：24.04 VM注入损坏包后修复重试",
      "必需子例 test_057_03_ubuntu_2404_dependency：24.04 VM注入缺依赖后修复重试",
      "必需子例 test_057_03_ubuntu_2404_port：24.04 VM注入端口占用后解除重试",
      "必需子例 test_057_03_ubuntu_2404_migration：24.04 VM注入迁移失败后修复重试",
      "必需子例 test_057_03_ubuntu_2404_old_binary：24.04 VM让旧binary打开高schema，再用匹配旧备份回滚",
      "必需子例 test_057_03_ubuntu_2604_bad_package：26.04 VM独立执行损坏包及恢复",
      "必需子例 test_057_03_ubuntu_2604_dependency：26.04 VM独立执行缺依赖及恢复",
      "必需子例 test_057_03_ubuntu_2604_port：26.04 VM独立执行端口占用及恢复",
      "必需子例 test_057_03_ubuntu_2604_migration：26.04 VM独立执行迁移失败及恢复",
      "必需子例 test_057_03_ubuntu_2604_old_binary：26.04 VM独立执行高schema旧binary拒读及旧备份回滚"
    ],
    "pass_criteria": [
      "test_057_03_ubuntu_2404_bad_package：失败非零且诊断/动作明确，旧安装/备份保留，重试无重复资源",
      "test_057_03_ubuntu_2404_dependency：失败非零，旧安装保留，修复后同路径成功",
      "test_057_03_ubuntu_2404_port：不吞错误不宣称成功，原服务/备份保留，无重复资源",
      "test_057_03_ubuntu_2404_migration：保旧版本/备份，不宣称升级，受支持路径可恢复",
      "test_057_03_ubuntu_2404_old_binary：业务读写前拒绝且DB不变，回滚只读已校验旧备份",
      "test_057_03_ubuntu_2604_bad_package：非零诊断/旧安装与备份保护/重试无重复均断言",
      "test_057_03_ubuntu_2604_dependency：非零诊断、保旧数据、修复后同路径可重试",
      "test_057_03_ubuntu_2604_port：明确失败、原服务不误杀，解除后无重复系统资源",
      "test_057_03_ubuntu_2604_migration：旧安装/备份完整，无假升级成功，修复后可重试",
      "test_057_03_ubuntu_2604_old_binary：拒读不改库，只接受匹配旧备份，数据可用",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "退出码与stderr",
      "systemd状态",
      "安装和DB hash",
      "重试资源清单"
    ]
  },
  {
    "id": "TEST-057-04",
    "requirement_id": "REQ-057",
    "acceptance_id": "AC-057-04",
    "check_id": "integration",
    "fixture": "目标项目计划声明PTY/浏览器/部署检查与必需观测；有只截图、零断言、缺browser动作、退出0但FAIL、未运行五组反例；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_057_04_complete_flow：完整带必需观察的目标验证记录进入Runtime并读TUI摘要",
      "必需子例 test_057_04_screenshots_only：只提供截图",
      "必需子例 test_057_04_zero_assertions：提供零断言日志",
      "必需子例 test_057_04_missing_browser：去掉必需浏览器操作",
      "必需子例 test_057_04_exit_zero_fail：退出0但test行FAIL",
      "必需子例 test_057_04_not_run：所需检查未运行"
    ],
    "pass_criteria": [
      "test_057_04_complete_flow：合法引用可用，stdout/stderr/命令/环境/版本/逐测试齐全",
      "test_057_04_screenshots_only：不能有效PASS",
      "test_057_04_zero_assertions：不能有效PASS",
      "test_057_04_missing_browser：不能有效PASS",
      "test_057_04_exit_zero_fail：不能有效PASS，保留原FAIL",
      "test_057_04_not_run：明确NOT_RUN/BLOCKED，不伪造browser/live；HoH Web仍需M6/M7",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "逐test结果",
      "原始工件清单",
      "验收与发布拒绝",
      "TUI摘要"
    ]
  },
  {
    "id": "TEST-057-05",
    "requirement_id": "REQ-057",
    "acceptance_id": "AC-057-05",
    "check_id": "web-e2e",
    "fixture": "M5-T08 的双 OS 全新 VM 设施；候选登记的两个可区分的冻结发布包 vA、vB 及其身份清单；VM 中一个已有事件的 Run；锁定版本的真实浏览器；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_057_05_ubuntu_2404：fresh 24.04 VM上安装vA后打开HoH Web并提交一次操作；升级vB后重新打开，再提交一次独立的操作；回滚vA后重新打开",
      "必需子例 test_057_05_ubuntu_2604：fresh 26.04 VM上独立执行同一序列",
      "必需子例 test_057_05_candidate_install：在从未装过HoH的fresh 24.04与26.04 VM上各全新安装候选包vB，建立含已提交事件的Run，打开HoH Web并提交一次操作",
      "必需子例 test_057_05_no_effect：升级器报告成功但没有替换vA；回滚报告成功但仍是vB；升级后CLI已是vB而host仍提供vA的Web资产，各一次",
      "必需子例 test_057_05_candidate_write_lost：用版本身份与页面读取都正常、但命令提交失效的vB变体包，分别执行升级序列与全新安装",
      "必需子例 test_057_05_missing_step：分别去掉浏览器、去掉升级后的重新打开、去掉vB上的操作、只留截图"
    ],
    "pass_criteria": [
      "test_057_05_ubuntu_2404：每次打开的DOM状态、事件与同水位attach一致；安装后、升级后、回滚后的Web资产身份与CLI身份各自等于清单中的vA、vB、vA；vA上与vB上的两次操作按各自的幂等键核对，每次恰有一条已接受命令并达到预期的结果状态，页面与attach显示同一结果；无第二个host",
      "test_057_05_ubuntu_2604：同上各项独立成立，不引用24.04的记录",
      "test_057_05_candidate_install：两个OS各自成立：Web资产身份与CLI身份都等于清单中的vB；该次操作恰有一条已接受命令并达到预期的结果状态；不引用升级序列的记录",
      "test_057_05_no_effect：三种都为FAIL且检查非零，报告写出该阶段期望的包身份与两侧的实际身份；前两种中两侧彼此相等，仍不通过",
      "test_057_05_candidate_write_lost：两处都为FAIL且检查非零，即使vA上的操作恰好被接受一次、各次版本身份与页面读取都正确",
      "test_057_05_missing_step：四种都为未运行或FAIL，检查非零",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "VM镜像名与sha256、浏览器与驱动版本",
      "DOM断言、网络请求与宿主命令记录",
      "每次打开时期望的包身份、Web资产身份与CLI身份的对照",
      "每次操作的幂等键、宿主命令记录与结果状态"
    ]
  },
  {
    "id": "TEST-063-01",
    "requirement_id": "REQ-063",
    "acceptance_id": "AC-063-01",
    "check_id": "recovery",
    "fixture": "真实SQLite WAL活跃写入，DB引用规格/证据/公开流对象；已确认记录集K，每笔写入带唯一序号；含不会再修改的对象与未登记临时文件；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_063_01_wal_snapshot：活跃SQLite WAL并发写唯一序号，backup后独立restore",
      "必需子例 test_063_01_object_closure：复制期有GC压力并核对DB引用规格/证据/公开流对象"
    ],
    "pass_criteria": [
      "test_063_01_wal_snapshot：快照水位H内已确认K完整，无半事务，outbox/effect/预算不丢，源库可用",
      "test_063_01_object_closure：pin保护引用，全部hash正确、integrity_check通过，未登记临时文件不成有效引用",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "backup manifest/H/schema",
      "SQLite integrity_check",
      "对象列表/hash",
      "事务序号与源host日志"
    ]
  },
  {
    "id": "TEST-063-02",
    "requirement_id": "REQ-063",
    "acceptance_id": "AC-063-02",
    "check_id": "recovery",
    "fixture": "上一受支持schema的真实旧binary造库与备份；当前binary含正式编号迁移；另有高于支持范围的DB；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_063_02_upgrade_roundtrip：实际旧binary造库备份→当前binary升级→重开",
      "必需子例 test_063_02_old_binary_refusal：旧binary尝试升级后的高schema库",
      "必需子例 test_063_02_rollback_backup：以旧备份和匹配binary回滚重开",
      "必需子例 test_063_02_migration_kill：在迁移各事务切点kill再重启"
    ],
    "pass_criteria": [
      "test_063_02_upgrade_roundtrip：integrity_check通过，user_version整笔成功才变且重复启动不重放",
      "test_063_02_old_binary_refusal：任何业务读写/派发前拒绝，库字节/版本不变",
      "test_063_02_rollback_backup：完整旧schema/数据可用，不用未声明down migration",
      "test_063_02_migration_kill：每切点只有完整旧/新schema，记录切点和真实恢复观测",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "旧新binary/迁移hash",
      "user_version/integrity",
      "恢复前后DB",
      "启动拒绝与无派发证明"
    ]
  },
  {
    "id": "TEST-063-03",
    "requirement_id": "REQ-063",
    "acceptance_id": "AC-063-03",
    "check_id": "recovery",
    "fixture": "backup/restore操作已登记，目标有既存库；分别令DB/对象hash损坏、对象缺失、备份目标满盘、只读及SQLITE_BUSY；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_063_03_bad_db_hash：损坏备份DBhash尝试恢复",
      "必需子例 test_063_03_bad_object_hash：损坏引用对象hash尝试恢复",
      "必需子例 test_063_03_missing_object：删除必需引用对象后恢复",
      "必需子例 test_063_03_full_readonly_busy：分别满盘、只读、SQLITE_BUSY生成备份/恢复",
      "必需子例 test_063_03_atomic_interrupt：分别在临时落盘/fsync/rename/完成登记处中断或取消并重启"
    ],
    "pass_criteria": [
      "test_063_03_bad_db_hash：拒绝且目标原库hash不变，无成功manifest",
      "test_063_03_bad_object_hash：拒绝且不替换原库",
      "test_063_03_missing_object：明确缺项且保原库",
      "test_063_03_full_readonly_busy：不标成功、不覆盖原库；BUSY有界且取消/读取可响应",
      "test_063_03_atomic_interrupt：只见旧库或全校验新库，按operation精确清理孤立资源，完成幂等",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "逐故障原始记录",
      "manifest状态",
      "原库与目标hash",
      "operation/effect及资源清单"
    ]
  },
  {
    "id": "TEST-063-04",
    "requirement_id": "REQ-063",
    "acceptance_id": "AC-063-04",
    "check_id": "integration",
    "fixture": "活动host/Attempt存在，备份绑定project_id/run/spec/schema/资源版本；另有错误项目备份、旧schema但不支持的迁移链；同一子例内顺序/并发/重启复用其登记状态，禁止在中途重建项目或清历史；不同独立子例隔离。",
    "steps": [
      "必需子例 test_063_04_confirm_entry：经与TUI设置→维护相同动作模型选择恢复，查看确认页后不确认/取消确认",
      "必需子例 test_063_04_active_refusal：确认时host/Attempt仍活动",
      "必需子例 test_063_04_exclusive_restore：停派发且Attempt安全收尾、取独占锁后确认正确备份",
      "必需子例 test_063_04_wrong_project_chain：分别确认错误项目或不支持迁移链备份",
      "必需子例 test_063_04_progress_cancel：同operation维护页查询进度，重启再查询并请求安全点取消",
      "必需子例 test_063_04_moved_project：把已有历史的项目目录整体移到另一路径后打开，先拒绝再确认采用；另在含两个项目的库中让两者处于相同host_epoch后各自对账"
    ],
    "pass_criteria": [
      "test_063_04_confirm_entry：显示project/水位/schema/hash/替换目标，无恢复effect或数据替换",
      "test_063_04_active_refusal：明确拒绝替换/待静止条件，原库不变",
      "test_063_04_exclusive_restore：恢复后先reconcile/递增host_epoch/fence旧租约，不盲重投started效果",
      "test_063_04_wrong_project_chain：拒绝并保原库/原hash",
      "test_063_04_progress_cancel：身份/进度持久一致，取消结果可查、无假完成，不加Shell子命令",
      "test_063_04_moved_project：拒绝时库字节不变、无派发；确认后只更新路径，project_id、Run与证据引用不变且引用可解析；两个项目的对账事件各自写入，没有因标识相同而冲突或被去重",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "项目锁与活动Attempt",
      "manifest绑定",
      "host_epoch/lease/effect",
      "恢复进度与拒绝原因"
    ]
  }
]
```

## 实现任务拆分与逐 AC 依赖闭包

保留M5-T01/T02/T03/T04，新增T05..T11；共九个implement（r2 增加T11），全部≤2 REQ且≤8 AC。spec/verify负责全阶段，不受实现切片数量限制。M5-T04在数组和DAG中均最后；M6-T01 仍依赖 M5-T04，这条依赖不变；M5 之外改动的任务对象见后面的 r2 段。

| 任务 | 需求 | AC数 | 直接依赖 |
|---|---|---:|---|

| M5-T01 | REQ-029（只 AC-029-04）, REQ-044, REQ-048, REQ-049, REQ-050, REQ-051, REQ-055, REQ-056, REQ-057, REQ-063 | spec | M4-T04 |

| M5-T05 | REQ-063 | 4 | M5-T01 |

| M5-T06 | REQ-044 | 5 | M5-T05 |

| M5-T02 | REQ-055 | 5 | M5-T06 |

| M5-T03 | REQ-051 | 5 | M5-T01, M0-T04 |

| M5-T09 | REQ-048, REQ-049 | 8 | M5-T03, M5-T06, M0-T04 |

| M5-T10 | REQ-050, REQ-049（只 AC-049-05） | 4 | M5-T09 |

| M5-T11 | REQ-029（只 AC-029-04） | 1 | M5-T01 |

| M5-T07 | REQ-056（AC-056-01..05） | 5 | M5-T02, M5-T10 |

| M5-T08 | REQ-057（AC-057-01..04） | 4 | M5-T07, M5-T05 |

| M5-T04 | REQ-029, REQ-044, REQ-048, REQ-049, REQ-050, REQ-051, REQ-055, REQ-056, REQ-057, REQ-063 | verify | M5-T05, M5-T06, M5-T02, M5-T03, M5-T09, M5-T10, M5-T07, M5-T08, M5-T11 |


（r2）M5 之外另改 M3-T08、M6-T02、M6-T03、M6-T04 四项，见本节末的“r2：M5 之外的契约改动”；除这四项外不改其它里程碑的任务。

本数组完整替换原M5四项，按下列顺序插入；只有M5-T03含checks=[plugin-live]。未列checks不等于不跑检查，只是不重复认领检查维护权。

```json
[
  {
    "id": "M5-T01",
    "milestone": "M5",
    "kind": "spec",
    "owner_role": "cto",
    "writer": true,
    "title": "细化M5需求为detailed：每项2–5条可判定AC与场景，写CR并relock基线",
    "depends_on": [
      "M4-T04"
    ],
    "requirements": [
      "REQ-029",
      "REQ-044",
      "REQ-048",
      "REQ-049",
      "REQ-050",
      "REQ-051",
      "REQ-055",
      "REQ-056",
      "REQ-057",
      "REQ-063"
    ],
    "done_when": "本里程碑全部需求spec_maturity=detailed；validate_bundle通过；CR已APPROVED并relock；按每个实现任务≤2项需求、≤8条AC拆分本里程碑实现任务（更新 development-tasks.json 的 requirements/acceptance/checks/depends_on，validate_bundle 的归属规则通过）；每条 AC 只分给依赖闭包已提供其所需能力（host、API、CLI 最终结果、QA/Review 循环、systemd、doctor、TUI 等）的任务（CR3R-02）。拆分时把 CR-018 与 CR-020 记给“M5-T02”的每一项写进承接任务的 done_when（承接须有契约载体，M2T16D-1050）：REQ-056 的各项（最终候选的全范围验证、发布投影的 profile 与规则 16、遗留 critical/high 的确认与 settle_all、读快照求值）归 M5-T07；REQ-055 的 flaky 处置与新栅栏编号归 M5-T02；没有载体的项不得留下。 CR-030应用前重核A1–A6和CTO决定；逐条吸收docs/24及CR-026 M3A-01/02；全套cargo test --workspace --locked验证契约/代码对应，不仅bundle。 r2：应用时同一提交内按“r2：M5 之外的契约改动”修改 REQ-029、M3-T08 与 M6-T02/T03/T04；为已完成需求的教训另提教训 CR（所有者批准），docs/24 逐条写明载体。"
  },
  {
    "id": "M5-T05",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Consistent backup, restore and schema compatibility",
    "depends_on": [
      "M5-T01"
    ],
    "requirements": [
      "REQ-063"
    ],
    "acceptance": [
      "AC-063-01",
      "AC-063-02",
      "AC-063-03",
      "AC-063-04"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。交付DB一致性backup、对象引用闭包/GC pin、维护恢复、迁移兼容与原子发布；先审恢复身份/事务ADR。依赖CR-028对象生命周期，应用时重核最新schema。 产品在线备份、对象引用闭包与恢复由本任务从头交付；M4的测量helper不是产品备份，只复用REQ-063行为第1条列出的技术与校验；若启用rusqlite的backup特性，按CR-047的先例另提CR登记；TUI设置→维护的确认、进度、取消接同一内部服务，AC-063-04以integration验证服务与动作模型。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：已移动项目的采用与多项目库的对账事件标识（ADR-042 移交）在本任务交付；维护动作经 POST /v1/commands。"
  },
  {
    "id": "M5-T06",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Recoverable Git versions and version-bound steering",
    "depends_on": [
      "M5-T05"
    ],
    "requirements": [
      "REQ-044"
    ],
    "acceptance": [
      "AC-044-01",
      "AC-044-02",
      "AC-044-03",
      "AC-044-04",
      "AC-044-05"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。交付失败分支/恢复清单、用户改动保护及STEER受理/投递code_target绑定，接线input_queue、HCP、原生投递与恢复；承接CR-026 M3A-02；回归REQ-017/022/028/037/041。 明确W上parent=旧HEAD/tree=B的追加恢复与failed ref CAS，成功后用户目录仍在W、HEAD=R、index与工作树字节/路径等于tree B且干净，脏目录先拒绝、不reset；STEER区分来源与当前目标，验证同写者next_attempt后继、恢复generation拒绝、unborn首提交及只读职位豁免。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：严重回归按 REQ-044 决定的定义判定，恢复清单与提示文字用同一判定。"
  },
  {
    "id": "M5-T02",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Regression, flaky disposition and bounded review workflow",
    "depends_on": [
      "M5-T06"
    ],
    "requirements": [
      "REQ-055"
    ],
    "acceptance": [
      "AC-055-01",
      "AC-055-02",
      "AC-055-03",
      "AC-055-04",
      "AC-055-05"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。承接CR-020：flaky处置要求新候选，解除汇合级flaky产生新栅栏编号（ADR-029 J9），保留全部历史；承接CR-026 M3A-01：两轮同类复发设计修正、四轮上限及一次最终复核、low清理包；互补审查编号/冲突按证据；候选只读与精确资源清理；矩阵与影响闭包。 review series与ADR-028验证轮次分别持久化，Runtime核对+只读Commander决定不替代每个修复候选的QA/独立Review/Candidate Gate。矩阵四格为显式fixture执行器测试聚合，另交付已锁定Python3.12/3.14多解释器路径夹具，记录版本/缺格非PASS；真实双OS矩阵由M5-T08交付。新增内容后先重测全integration成本，沿用CR-028 D4的3000s工作/600s余量及3600s总限，装不下交CTO重规划，不降门槛。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：低空间窗口十个子例（只取消PASS资格、FAIL仍进历史、INVALID不解除、没有TEST行、合规DEGRADED、阈值绑定、封存被拒与产物被改、结果写不进去及其后的同候选重跑），以及宿主前提清单、整表报告、被杀检查不留进程、断言放宽、设计修正须带守卫、复现时间线与检查的统一运行入口，再加结果缺失与执行账本的七个子例（fix4：取得退出码后驱动死亡、结束标记、执行单元仍在运行、没有正面证据、interrupted写不进去、检查的scope、账本追加）、断链账本与跨驱动丢失结果的两个子例（fix5）及终态未确认与中间行断链写者拒绝的两个子例（fix6），共二十八个新增子例；检查只从check.rs的一个入口启动（现在内部用Process::spawn_with_stdin，它只重置SIGINT/SIGQUIT，检查按PlainInheritUnchanged继承环境），本任务把外层HOH变量剥离与其余处置加在同一入口并以守卫固定；按共同约定11在execution.schema加可选disk_space，同步Rust Record、产品检查驱动、tools/run_check.py的采样，以及verification.rs与traceability.py两处outcome的LOW_SPACE，并修订ADR-027；按DC-LOWSPACE把LOW_SPACE加入acceptance::INCONCLUSIVE，修订ADR-028与ADR-029，使逐TEST、检查级、轮次关闭与汇合用同一个集合；检查驱动先写待收取记录（至多256 KiB）再写对象，交付seal_deferred、evidence_unwritable与原身份补收，空间不足的补收失败不使候选置STALE；evidence_unwritable在同一候选上永不解除，按永久恢复失败以evidence_unrecoverable处置；按DC-CR030-UNKNOWN（fix4）交付每个候选一本的执行账本：产品驱动与tools/run_check.py在命令启动前追加启动行，写不进去就不启动，之后追加终态行，产品与traceability.py据账本把没有留下结果的执行报为BLOCKED；产品驱动让检查命令在自己的用户systemd scope中运行，输出直接写文件，启动行记下unit、InvocationID与主进程身份，重启后的对账只在unit仍活动、主进程仍在其中且没有FAIL行时先写interrupted再停止它，其余为RESULT_UNKNOWN；随之修订ADR-028决定7、ADR-021决定8d与ADR-038，使Attempt的终结证明与规格批准的来源判定都覆盖检查scope；按DC-CR030-UNKNOWN补充1（fix5），账本按字节只追加，写者只撤销自己在同一进程内、仍持锁时失败的追加，断链即以ledger_broken永久阻断该候选并拒绝追加；interrupted暂时写不进去的执行等待再次对账，不写终态；两个读取者不区分驱动，产品的对账只为产品驱动的执行写终态；按DC-CR030-UNKNOWN补充2（fix6），执行记录须先于recorded终态行持久落盘，判定只由账本字节与所绑定可读执行记录决定、不以驱动退出报告为准：完整可解析接链且摘要与可读执行记录相符的recorded行即终态（完整interrupted行同理，重跑仍须等到unit停止），写者不能确认落盘只以诊断原因ledger_unconfirmed非零退出、绝不报evidence_unwritable，evidence_unwritable仅限结果本身写不进去的情形，未同步行若后来因崩溃消失则按无终态阻断；两个驱动对末行缺换行、中间行不能解析、中间行摘要断链三种形状均直接断言拒绝追加、不启动命令且字节不变；结束标记只作诊断；恢复原结果的出口在共同约定11所列正向子例通过之前不启用；.hoh/ledger/加入冻结守卫的路径、引用保护与M5-T05的备份闭包，恢复备份不覆盖现场的账本；读取者核对阈值的合法区间与生效值，不合格只拒绝该记录，不否决候选；execution.schema.json、tools/run_check.py与tools/common.py受锁，REQ-043的那句决定在受锁的requirements.json里，它们的补丁在实施时以新的已批准CR重锁；发信号前按宿主/proc视图核对pid与启动时间并拒绝pid≤1；使用tmux/sshd的检查在驱动中声明它们的结束方式；矩阵与表的规模写进各驱动的必需子例清单并断言总数，不改check-plan的字段。"
  },
  {
    "id": "M5-T03",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Pinned plugin preparation, diagnostics and live check driver",
    "depends_on": [
      "M5-T01",
      "M0-T04"
    ],
    "requirements": [
      "REQ-051"
    ],
    "acceptance": [
      "AC-051-01",
      "AC-051-02",
      "AC-051-03",
      "AC-051-04",
      "AC-051-05"
    ],
    "checks": [
      "plugin-live"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。交付plugin-live真实驱动，逐TEST输出与原生session/plugins绑定；未实现集成保持NOT_RUN/非零，不能恒PASS；此时驱动支持与REQ-051的required产品检查验收分开，不能声称三个插件已通过。真实计划argv只随可执行脚本同提交替换占位，不删mode/artifacts/timeout。运行中组合锁、原子安装、RPC设置与doctor、故障/恢复路径齐全。 AC-051-05改由tui-pty真实操作HoH设置表单，覆盖编辑/错误值/合法保存重开/schema不匹配及角色argv，复用M4-T08 CAS；共用provider_content_filter诊断覆盖Codex/Claude/Pi，原生错误保留。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：按共同约定9交付会话身份（ADR-045、CR-061），不另写一套：采样与证明复用crates/hoh-app/tests/public_streams_live/observe.rs，汇总复用scripts/product/adapter_live.py；证明写进按attempt_id、原生session_id与摘要绑定的单独判定工件，live-session.schema.json与live-sessions.json的五个字段不变；结果行中的工件引用放在detail最前面并断言不被4096字符的上限截断，verification.rs与traceability.py收取时按该引用重算sha256；真实Pi只接受E2-kernel或E2-gate-record；按K1、K0、K3、K4a、K2、K4b分类，E-live的PATH去掉本仓库及主检出的工具目录并记path_removed，清理NODE_PATH/NODE_OPTIONS/LD_PRELOAD/LD_LIBRARY_PATH/CODEX_MANAGED_*与除PI_CODING_AGENT_DIR外的PI_*；HoH锁定插件目录以sha256登记为独立根，ADR-045的根表由本任务以修订补上；~/.pi-lens只按K4a记录。"
  },
  {
    "id": "M5-T09",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Smart Compact and Hermes continuity integration",
    "depends_on": [
      "M5-T03",
      "M5-T06",
      "M0-T04"
    ],
    "requirements": [
      "REQ-048",
      "REQ-049"
    ],
    "acceptance": [
      "AC-048-01",
      "AC-048-02",
      "AC-048-03",
      "AC-048-04",
      "AC-049-01",
      "AC-049-02",
      "AC-049-03",
      "AC-049-04"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。在真实Pi会话补齐plugin-live的Compact/Hermes及三组合hook场景；本任务可加载已锁定todo包测试组合hook，但不声称REQ-050完成；每项PASS或符合CR-001的DEGRADED都须实际证据，缺认证不当插件降级。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。"
  },
  {
    "id": "M5-T10",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Session-local todo mapping, continuity and lesson retrieval for briefs and reviews",
    "depends_on": [
      "M5-T09"
    ],
    "requirements": [
      "REQ-050",
      "REQ-049"
    ],
    "acceptance": [
      "AC-050-01",
      "AC-050-02",
      "AC-050-03",
      "AC-049-05"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。交付rpiv-todo隔离/恢复/只读映射；全局任务领取、候选、证据、下一动作来自Runtime；真实三插件组合全部场景，不能安装整个pipeline。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：交付AC-049-05的教训选取与组装，接入四层Prompt的任务层和Reviewer/QA提示词；教训来源沿用Q5，不建第二份账本；T09已满8条AC，故此条归本任务；新增或改动检查包装器的候选在首次执行前检索教训，关键词对照表逐行测试。"
  },
  {
    "id": "M5-T11",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Document profile proposal and confirmation in Plan",
    "depends_on": [
      "M5-T01"
    ],
    "requirements": [
      "REQ-029"
    ],
    "acceptance": [
      "AC-029-04"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。交付Plan的选档步骤：按REQ-029决定的准则表提议、TUI确认、经设置CAS写入[project] document_profile并记录准则与来源；-p只用REQ-030的已授权假设，授权的值同样落盘；crates/hoh-core/src/config/ui_save.rs的CAS（M4-T08）现在只写ui键，本任务把它扩展到[project] document_profile，沿用同一把写锁与写前摘要核对，外部编辑器不取写锁、在核对与rename之间的改动仍是该模块已写明的残余窗口（ADR-041），本任务不声称消除它；crates/hoh-core/src/persistence/drafting.rs的template_selection（:341）现在只读runs.config_snapshot_json，本任务改为优先采用本Run记录的选择，写入冲突后记录的选择与来源随最终生效的档更新，再实例化；保持AC-029-01..03不变。准则表由一个函数判定并有逐行测试，阈值以CR-030批准时所有者的意见为准。同步docs/00、docs/06、docs/12与config/hoh.example.toml中“计划”的说法。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。"
  },
  {
    "id": "M5-T07",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Full-scope release validation and evidence gate",
    "depends_on": [
      "M5-T02",
      "M5-T10"
    ],
    "requirements": [
      "REQ-056"
    ],
    "acceptance": [
      "AC-056-01",
      "AC-056-02",
      "AC-056-03",
      "AC-056-04",
      "AC-056-05"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。承接CR-018：Runtime触发最终候选全范围验证，不开增量轮次，可对ACCEPTED候选运行，普通发布结果不迁移候选/源Task状态（完整性INVALID仍即时否决候选），使多Task Run完成具备真实全量证据。承接CR-020：发布投影传profile，规则16仅核outcome PASS产生的PASS行，RowFact.live_agents来自live-sessions；全Run OPEN/REOPENED critical/high含取消Task，按ADR-029决定10送达/absent条目规则、同事务issues::settle_all；验收失败Issue按新行求解；待确认集与open_issues在导出读快照直接求状态函数；出口仅重验/返工/取消且阻断保持，豁免需所有者。落实DC-1/共同约定7：inc(C)与每个rel(C,V)互斥，V创建时绑定C/义务且不可改绑/改名；驱动按持久生产者设置HOH_EVIDENCE_SCOPE并写execution.json.evidence_scope（缺省incremental），冻结argv不变。修订ADR-027决定10/11及关联决定6/8；同步受锁execution.schema、Rust Record、traceability.py、independent.py与产品成员扫描的members(scope)，覆盖目录创建/查重/不重叠/pending/reconcile/冻结守卫/引用保护；扁平索引pending_candidates返回带scope的候选，pending按证据路径识别release层级，两者分别改、分别断言。发布QA/Review只读本V成员，其他required发布检查入库后才运行traceability；发布投影与traceability判定输入成员清单相同，verdict记录清单及hash。record_evidence和reports收取按持久release身份分路，发布行不写增量acceptance_results；普通FAIL只失败V且C仍ACCEPTED，任意scope的INVALID仍同事务全局否决C；重跑新V留旧scope，不移动/拼接成员、不洗白Issue/否决。AC-056-02真实脚本正反对照：仅增量成员发布traceability非零，本V成员齐全退出0；QA/Review上下文、成员投影相等、FAIL不改增量、INVALID全局否决及两次重启/重复收取/取消/旧身份均有断言。schema/源码映射及新迁移经审查，受锁文件以新的已批准CR重锁，并完整cargo test --workspace --locked；自测非验收。M7-T02仍负责交付真实性及v1 argv切换，不承接或推迟本任务的scope实现。全量正对照上测试记忆claim不能替观察。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：以bc4af00b之后的main重做接线核对（见共同约定7之后的r2段）；execution.schema的evidence_scope补丁保留CR-038的started约束；只有CR-060的check类执行可成为发布成员；被中断的发布检查按AC-056-02重跑，等待再次对账期间V不能提交（fix5）；改动ADR-044 §0所列可信基文件时用两名互补审查者；新增kind、白名单或静态守卫按CR-045/057/058/059登记；发布投影与release_gate.py按共同约定11拒绝低空间窗口内的PASS、缺disk_space以及阈值越界或不符的发布记录，FAIL与INVALID的优先级不变；V提交前核对该候选全部scope没有未了结的收取义务，也没有结果未能记录（evidence_unwritable）或RESULT_UNKNOWN的执行；按共同约定11的执行账本（fix4），V提交持账本锁读完整本账本、核对整条链并把head写进发布清单，release_gate.py --manifest独立做同样的核对，两者都不以清单列出的执行为限，也不区分驱动，断链以ledger_broken拒绝（fix5），按DC-CR030-UNKNOWN补充2（fix6）只以账本字节与所绑定可读执行记录判定、不以驱动退出报告为准：对V要求的检查的每条recorded行核对所绑定执行记录可读且摘要相符，完整可解析接链且相符即终态（未同步终态行若随后因崩溃消失则按无终态拒绝），并直接断言两个驱动对中间行无法解析及中间行摘要断链均拒绝追加且字节不变；contracts/release.schema.json增加必填的ledger字段，docs/10与ADR-027的差异表同步；release_gate.py与traceability.py按REQ-056决定的五项条件核对ADR-042的包装器记录，负例含清理证明与身份都正确而最终退出非零或SKIPPED的一组；发布投影把plugin-live结果行引用的每份身份判定工件列入对应AC的raw_evidence，漏列即拒绝。AC-056-06不属本任务，但判定函数须按commit而非tree绑定，供M6直接使用。"
  },
  {
    "id": "M5-T08",
    "milestone": "M5",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Runtime UX and fresh-VM deployment verification",
    "depends_on": [
      "M5-T07",
      "M5-T05"
    ],
    "requirements": [
      "REQ-057"
    ],
    "acceptance": [
      "AC-057-01",
      "AC-057-02",
      "AC-057-03",
      "AC-057-04"
    ],
    "done_when": "指定AC在同一冻结候选的场景检查中有逐TEST原始证据；自测，非验收；独立审查无未解决critical/high；不以缺工具或fixture冒充live。按CTO Q1决定交付目标CLI/Web/service实际验证、双Ubuntu fresh VM安装升级回滚、M4 TUI证据导航与失败诊断；增强既有deployment/tui-pty检查而不转移owner。此任务包含verify前low清理包：逐项修复或按AC列出带证据延期，独立轻审；没有完成M6的HoH Web GUI不签其验收。 先实测含release构建、双OS三目标正例、逐OS故障矩阵、VM启动/销毁与既有检查的完整deployment总耗时并留600s余量；各阶段时限写入冻结environment，总计≤3000s工作+600s收尾且外层3600s不变，超预算先向CTO提交测量/重规划，不运行删例版也不加timeout。本任务拥有VM镜像准备、精确资源登记/清理和VM内浏览器驱动（供M6复用）；environment锁镜像hash/来源、虚拟化与浏览器/驱动/工具版本、vA/vB候选身份。 所属场景以本CR必需子例清单生成覆盖断言；漏任一名字/矩阵格或只有聚合日志即输出该TEST的FAIL行并非零，证明删一个子例能变红，不修改release-policy的证据规则。对新增场景先测完整所属check耗时，遵守冻结timeout及既有余量，无法容纳则CTO重规划，绝不减AC。 r2：VM镜像名/版本/sha256、虚拟化、浏览器与驱动条目写入.hoh-dev/environment.json；设施在空缓存、新目录中自测一次，先列出从既有环境顺带得到的前提；PTY观察先核对/dev/pts/设备本身；设施供M6的AC-057-05、REQ-066与CR-028 D10的24.04实例复用，接口与清理方式写成文档；AC-057-05不属本任务。"
  },
  {
    "id": "M5-T04",
    "milestone": "M5",
    "kind": "verify",
    "owner_role": "qa",
    "writer": false,
    "title": "M5独立QA（Pi）与独立Review（Codex），同一冻结候选",
    "depends_on": [
      "M5-T05",
      "M5-T06",
      "M5-T02",
      "M5-T03",
      "M5-T09",
      "M5-T10",
      "M5-T07",
      "M5-T08",
      "M5-T11"
    ],
    "requirements": [
      "REQ-029",
      "REQ-044",
      "REQ-048",
      "REQ-049",
      "REQ-050",
      "REQ-051",
      "REQ-055",
      "REQ-056",
      "REQ-057",
      "REQ-063"
    ],
    "done_when": "同一冻结候选上由独立Pi QA与独立Codex Reviewer（会话彼此及开发不同）核对41条AC与真实原始证据；required逐项PASS，只有REQ-048/049/050可按CR-001带诊断与上游引用DEGRADED；缺工具/认证记BLOCKED或NOT_RUN并不通过。所有critical/high已解决并有验证观察；low清理包完成或有不破坏AC的带证据处置。不签v1 COMPLETED；M6-T01仍依赖本任务。 r2：九项需求的AC中只有两行写为NOT_RUN并写明owner：AC-057-05（M6-T02）与AC-056-06（M6-T03）；其它任何NOT_RUN都使本任务不通过。REQ-029只核AC-029-04。"
  }
]
```


### r2：M5 之外的契约改动

以下与上面的 M5 片段在同一次应用中落地。REQ-029 是追加片段：`append` 中各数组的元素依次追加到现有对象的同名数组末尾，已有内容逐字不变；场景并入 acceptance-scenarios.json；四个任务对象整体替换同 id 的任务。M3-T08 只补出它已经交付的六条 AC 的显式清单（REQ-029 有了第二个 owner 任务，归属规则要求写明），不改变它的完成状态，也不须为 M5-T11 的 AC-029-04 重新举证。三个带显式清单的任务（M3-T08、M6-T02、M6-T03），done_when 首句由“所列需求的全部AC”改为“本任务 acceptance 所列的AC”：docs/08:5 规定没有清单时才取全部（fix1，R-106）。M6-T02/T03 现在都写出显式清单；CR-031 应用时会重排 M6 任务（它的草案把 REQ-065 交给 M6-T06，REQ-058/061 与 REQ-059/060 分给两个任务），M6-T01 须在那时保持 AC-056-06 与 REQ-065 同任务、AC-057-05 归一个能用 web-e2e 与 M5-T08 设施的 M6 任务，并守住每任务 ≤2 项需求、≤8 条 AC。 AC-029-04 使没有写明档的交互起草多出一个问题：M5-T11 须让既有的起草测试在配置中写明档或作答，不改动它们的断言。

```json
{
  "id": "REQ-029",
  "append": {
    "behavior": [
      "选档步骤（CR-030 r2）：项目配置没有写 document_profile 时，Plan 在只读发现之后、首个起草 Attempt 之前按准则表提议一档并说明每项准则的取值；交互 Run 以问题请用户从 lite、standard、full 中确认，答复前不起草；-p 只在 [assumptions] 列有 document_profile 时以 record_assumption 采用其值。确认或授权的档经设置 CAS 写入磁盘上的 [project] document_profile，并记录提议、准则取值、最终选择与来源；本 Run 的模板实例化采用这次记录的选择，不取 Run 启动时的配置快照。配置已写明时不再询问，重开项目后也不再询问。"
    ],
    "failure_modes": [
      "交互 Run 的选档问题未答复时不派发起草，Run 为 BLOCKED（NEED_DECISION）；配置写入冲突（写入前核对摘要时发现文件在确认之后已被改动）时拒绝写入，重读后带着磁盘现值再次确认，不覆盖刚写的值。-p 没有人可以再次确认：磁盘上已有 document_profile 时采用它并记来源为 project，没有时按新内容重试授权的值。冲突之后本 Run 按最终生效的那一档实例化，不沿用被拒的选择。"
    ],
    "acceptance": [
      {
        "id": "AC-029-04",
        "given": "三个没有写 document_profile 的项目，其目标与发现结果按准则表分别应提议 lite、standard、full；第四个项目已写明 lite；-p 的两个变体：[assumptions] 列有 document_profile=\"standard\"，以及空表；另有一个不经 HoH 的写入者，在确认（或授权取值）之后、写入前的摘要核对之前修改同一份配置",
        "when": "在真实 PTY 中对前三个进入 Plan 起草，逐个查看提议、保持未答复、再确认（其中一个改选另一档）；对第四个直接起草；对两个 -p 变体选择起草；对已确认的和已授权的项目重开 HoH 再次起草；在交互与 -p 下各制造两种上述并发修改：改成不同的 document_profile，以及只改其它键",
        "then": "提议的档与逐项准则取值等于准则表的判定；未答复期间没有起草 Attempt、配置不变、Run 为 BLOCKED（NEED_DECISION）；确认后用户所选的值写入 [project] document_profile，记录含提议、准则取值、选择与 question_id，本 Run 实例化的文档集等于所选档（AC-029-01）；已写明档的项目不提问；列有授权的 -p 把该值写入磁盘上的 [project] document_profile，记 basis=assumptions.document_profile，并在本 Run 按它实例化；重开后磁盘值不变、不再提问，按同一档起草；遇到并发修改时旧的确认不生效，重读并带磁盘现值再次确认后才写入，-p 则保留对方已写的档，任何一种都不静默覆盖对方写入的档、其它键与注释；每一种冲突之后，本 Run 记录的来源、templates.instantiated 所记的档与实际生成的文档集，都与磁盘和重开后的档一致；空表的 -p 不假设、不写配置，按 AC-029-02/03 以缺省 full（来源 default）起草，并在结果中说明未确认",
        "test_id": "TEST-029-04"
      }
    ],
    "decisions": [
      "选档准则的默认值（CR-030 r2，Q-D，所有者可在批准时改定阈值）：按改动面、是否跨模块、是否改公开接口或数据模型三项判定。只涉及一个模块且不改公开接口（CLI、API、协议、配置键）与数据模型（表结构、迁移、持久格式）为 lite；跨两个及以上模块，或改公开接口而不改数据模型，为 standard；改数据模型、全新项目，或任一项不能判定，为 full。多项同时成立取较高一档。",
      "空授权表的 -p 沿用缺省 full：AC-029-02 与 AC-029-03 已锁定这一行为，且 full 是文档最全的一档，不构成降低（CR-030 r2）。"
    ],
    "doc_refs": [
      "docs/06-orchestration.md",
      "docs/cr/CR-030-m5-detailed-spec.md"
    ]
  }
}
```

```json
[
  {
    "id": "TEST-029-04",
    "requirement_id": "REQ-029",
    "acceptance_id": "AC-029-04",
    "check_id": "tui-pty",
    "fixture": "四个夹具项目（三个未写档、一个已写 lite）与随测试安装的假 cto Agent；真实 PTY；-p 的两份配置；各独立反例使用隔离夹具，保留正对照与原始记录。",
    "steps": [
      "必需子例 test_029_04_propose_by_criteria：三个未写档的项目进入Plan起草并查看提议",
      "必需子例 test_029_04_unanswered_blocks：保持选档问题未答复",
      "必需子例 test_029_04_confirm_and_override：确认两个提议，另一个改选别的档",
      "必需子例 test_029_04_explicit_profile：对已写lite的项目起草",
      "必需子例 test_029_04_print_mode：以hoh -p起草：授权表含document_profile=\"standard\"与空表各一次",
      "必需子例 test_029_04_reopen_keeps：对交互确认过的项目与-p授权过的项目各退出HoH、重开并再次起草",
      "必需子例 test_029_04_concurrent_change：在确认（或取得授权值）之后、写入前的摘要核对之前由另一写入者改配置，共四行：交互与-p，各做改成不同的document_profile与只改其它键两种；每行起草完成后再重开并起草一次"
    ],
    "pass_criteria": [
      "test_029_04_propose_by_criteria：提议与每项准则取值逐行等于准则表；把任一准则取反的变体使断言变红",
      "test_029_04_unanswered_blocks：没有起草Attempt与模板文件，配置sha256不变，Run为BLOCKED(NEED_DECISION)",
      "test_029_04_confirm_and_override：[project] document_profile等于用户所选；记录含提议、准则取值、选择与question_id；本Run的templates.instantiated所记档与生成的文档集都等于该档；让实例化改读启动时配置快照的变体使断言变红",
      "test_029_04_explicit_profile：不提问，按lite实例化，来源为project",
      "test_029_04_print_mode：前者在磁盘上写出[project] document_profile=\"standard\"，记basis=assumptions.document_profile，本Run的文档集等于standard；后者无假设记录、配置不变，以full（来源default）起草并说明未确认",
      "test_029_04_reopen_keeps：重开后配置sha256不变、没有新的选档问题，起草采用磁盘上的档，来源为project",
      "test_029_04_concurrent_change：四行的第一次写入都被拒，且文件字节等于另一写入者的版本；每行逐项核对本Run记录的选择与来源、templates.instantiated所记的档、实际生成的文档集、磁盘上的档、重开后采用的档，五项是同一档：交互两行再次提问并显示磁盘现值，答复后才写入，档等于再次提问的答复，来源为该次答复的question_id；-p改档一行为对方写入的档，来源为project，不是授权的档；-p只改其它键一行为授权的档，basis=assumptions.document_profile；对方的其它键与注释都在；断言总行数为4；去掉写入前摘要核对的变体，以及磁盘与重开都正确、但本Run仍按被拒的选择实例化的变体，都使断言变红",
      "覆盖断言核对上述必需子例名称全集与逐项观测；缺例/缺矩阵格写本TEST的FAIL行并使检查非零。未运行或合法降级按共同约定2/3记录，不伪造PASS。"
    ],
    "observables": [
      "必需子例清单、实际执行名称和覆盖断言",
      "候选/规格/环境/计划/生产者身份",
      "每子例原始命令、stdout/stderr、逐测试记录与断言观测",
      "PTY录制与问题/答复事件",
      "配置文件前后sha256",
      "假设台账、templates.instantiated事件与生成文件清单",
      "并发写入前后的配置字节与各次写入结果"
    ]
  }
]
```

```json
[
  {
    "id": "M3-T08",
    "milestone": "M3",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "内置模板与内置Skill（含首次起草时的模板实例化）",
    "depends_on": [
      "M3-T04",
      "M3-T03"
    ],
    "requirements": [
      "REQ-029",
      "REQ-046"
    ],
    "acceptance": [
      "AC-029-01",
      "AC-029-02",
      "AC-029-03",
      "AC-046-01",
      "AC-046-02",
      "AC-046-03"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。Skill 正文按需加载与短索引（REQ-039 行为 7 的前半，ADR-026）在本任务实现。首个起草 Attempt 开始之前的模板实例化（规格骨架与有效档的全部模板，记为该 Attempt 的 effect，不覆盖已有文件）在本任务实现（CR-026 的 C22 决定 (a)，CR26D-154）。"
  },
  {
    "id": "M6-T02",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Web GUI、事件重连、多客户端、无障碍与远程",
    "depends_on": [
      "M6-T01"
    ],
    "requirements": [
      "REQ-057",
      "REQ-058",
      "REQ-059",
      "REQ-060",
      "REQ-061"
    ],
    "acceptance": [
      "AC-057-05",
      "AC-058-01",
      "AC-059-01",
      "AC-060-01",
      "AC-061-01"
    ],
    "checks": [
      "web-e2e"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。 （CR-030 r2）AC-057-05：在 M5-T08 交付的双 OS 全新 VM 设施上，以 web-e2e 验证 HoH 自身 Web GUI 的安装、升级、回滚后真实浏览器流程；vA、vB 是两个可区分的冻结包，每个阶段按清单中的预期身份分别核对 Web 与 CLI；候选包 vB 在两个 OS 上既做全新安装也做升级，两处各提交一次独立的用户操作并核对宿主恰好接受这一次与它的结果状态。"
  },
  {
    "id": "M6-T03",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Git集成与交付、安装使用文档",
    "depends_on": [
      "M6-T01"
    ],
    "requirements": [
      "REQ-056",
      "REQ-065",
      "REQ-066"
    ],
    "acceptance": [
      "AC-056-06",
      "AC-065-01",
      "AC-066-01"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。 （CR-028 D10）准备隔离 Ubuntu 24.04 x86_64 实例与版本记录，为 M7-T04 最终同候选 tui-pty 的两平台四路径提供设施；不以 M4 的 26.04 证据替代。 （CR-030 r2）AC-056-06：合并后对最终 SHA 重新冻结并重新发布验证，PR 头的证据不用于合并后的提交；全新 VM 与 24.04 实例复用 M5-T08 的设施，不另建。"
  },
  {
    "id": "M6-T04",
    "milestone": "M6",
    "kind": "verify",
    "owner_role": "qa",
    "writer": false,
    "title": "M6独立QA（Pi）与独立Review（Codex），同一冻结候选",
    "depends_on": [
      "M6-T02",
      "M6-T03"
    ],
    "requirements": [
      "REQ-056",
      "REQ-057",
      "REQ-058",
      "REQ-059",
      "REQ-060",
      "REQ-061",
      "REQ-065",
      "REQ-066"
    ],
    "done_when": "同一冻结候选上由独立会话完成QA与Review（不同于开发会话），对本阶段每条AC给出PASS/FAIL/BLOCKED/NOT_RUN及原始证据；critical/high问题为零或已开修复任务。 （CR-030 r2）REQ-056 与 REQ-057 在本任务只核 AC-056-06 与 AC-057-05。"
  }
]
```

### 每条 AC 的 owner、检查与能力提供者

表中当前任务交付的能力允许由本任务自身提供，其余必须是严格祖先。M4-T04展开为A1/A2的任务集合；机械探针同时验证输入基线闭包与CR-028任务图替换后的闭包。对未来行为的可用性仍须在应用时验收，图可达不等于行为已实现。

| AC | owner | check | 能力提供任务（祖先或本任务） | 所需能力 |
|---|---|---|---|---|

| AC-029-04 | M5-T11 | tui-pty | M3-T04/M3-T06/M3-T08；M4-T08；M4-T04 | Plan起草与提问、[assumptions]授权假设、模板实例化、设置CAS；本任务交付准则判定、提议与确认，并把设置CAS扩展到[project] document_profile |

| AC-044-01 | M5-T06 | recovery | M5-T05；M3-T09；M3-T07；M2-T05/M2-T17；M4-T04 | 备份/写者与恢复、STEER/回执、发现基线、epoch、M4当前身份 |

| AC-044-02 | M5-T06 | recovery | M5-T05；M3-T09；M3-T07；M2-T05/M2-T17；M4-T04 | 备份/写者与恢复、STEER/回执、发现基线、epoch、M4当前身份 |

| AC-044-03 | M5-T06 | recovery | M5-T05；M3-T09；M3-T07；M2-T05/M2-T17；M4-T04 | 备份/写者与恢复、STEER/回执、发现基线、epoch、M4当前身份 |

| AC-044-04 | M5-T06 | integration | M5-T05；M3-T09；M3-T07；M2-T05/M2-T17；M4-T04 | 备份/写者与恢复、STEER/回执、发现基线、epoch、M4当前身份 |

| AC-044-05 | M5-T06 | recovery | M5-T05；M3-T09；M3-T07；M2-T05/M2-T17；M4-T04 | 备份/写者与恢复、STEER/回执、发现基线、epoch、M4当前身份 |

| AC-048-01 | M5-T09 | plugin-live | M5-T03/M5-T06；M3-T03/M3-T08；M2-T09；M4-T04 | 真实plugin驱动/组合锁、恢复绑定、Prompt/Skill、强制上下文、公开活动 |

| AC-048-02 | M5-T09 | plugin-live | M5-T03/M5-T06；M3-T03/M3-T08；M2-T09；M4-T04 | 真实plugin驱动/组合锁、恢复绑定、Prompt/Skill、强制上下文、公开活动 |

| AC-048-03 | M5-T09 | plugin-live | M5-T03/M5-T06；M3-T03/M3-T08；M2-T09；M4-T04 | 真实plugin驱动/组合锁、恢复绑定、Prompt/Skill、强制上下文、公开活动 |

| AC-048-04 | M5-T09 | plugin-live | M5-T03/M5-T06；M3-T03/M3-T08；M2-T09；M4-T04 | 真实plugin驱动/组合锁、恢复绑定、Prompt/Skill、强制上下文、公开活动 |

| AC-049-01 | M5-T09 | plugin-live | M5-T03/M5-T06；M2-T09/M2-T18；M4-T04 | 插件安装/原生Pi、项目身份、记忆非验收、M4对象 |

| AC-049-02 | M5-T09 | plugin-live | M5-T03/M5-T06；M2-T09/M2-T18；M4-T04 | 插件安装/原生Pi、项目身份、记忆非验收、M4对象 |

| AC-049-03 | M5-T09 | plugin-live | M5-T03/M5-T06；M2-T09/M2-T18；M4-T04 | 插件安装/原生Pi、项目身份、记忆非验收、M4对象 |

| AC-049-04 | M5-T09 | plugin-live | M5-T03/M5-T06；M2-T09/M2-T18；M4-T04 | 插件安装/原生Pi、项目身份、记忆非验收、M4对象 |

| AC-049-05 | M5-T10 | integration | M5-T09/M5-T06；M3-T03/M3-T08；M2-T09/M2-T16；M4-T04 | 教训来源与有效期元数据（T09、Q5）、四层Prompt与合成记录、上下文预算、Reviewer/QA提示词；本任务交付选取、注入与包装器检索 |

| AC-050-01 | M5-T10 | plugin-live | M5-T09；M5-T06；M4-T04；M2-T18 | 真实Compact/Hermes组合、恢复点、M4视图/进度、验收事实 |

| AC-050-02 | M5-T10 | plugin-live | M5-T09；M5-T06；M4-T04；M2-T18 | 真实Compact/Hermes组合、恢复点、M4视图/进度、验收事实 |

| AC-050-03 | M5-T10 | plugin-live | M5-T09；M5-T06；M4-T04；M2-T18 | 真实Compact/Hermes组合、恢复点、M4视图/进度、验收事实 |

| AC-051-01 | M5-T03 | integration | M0-T04；M2-T07/M2-T14/M2-T20；M3-T08；M4-T04 | Pi协议、配置/doctor/原生只读档、内置Skill、M4-T08设置CAS/表单能力与对象；本任务交付安装、HoH插件表单及live驱动 |

| AC-051-02 | M5-T03 | integration | M0-T04；M2-T07/M2-T14/M2-T20；M3-T08；M4-T04 | Pi协议、配置/doctor/原生只读档、内置Skill、M4-T08设置CAS/表单能力与对象；本任务交付安装、HoH插件表单及live驱动 |

| AC-051-03 | M5-T03 | recovery | M0-T04；M2-T07/M2-T14/M2-T20；M3-T08；M4-T04 | Pi协议、配置/doctor/原生只读档、内置Skill、M4-T08设置CAS/表单能力与对象；本任务交付安装、HoH插件表单及live驱动 |

| AC-051-04 | M5-T03 | integration | M0-T04；M2-T07/M2-T14/M2-T20；M3-T08；M4-T04 | Pi协议、配置/doctor/原生只读档、内置Skill、M4-T08设置CAS/表单能力与对象；本任务交付安装、HoH插件表单及live驱动 |

| AC-051-05 | M5-T03 | tui-pty | M0-T04；M2-T07/M2-T14/M2-T20；M3-T08；M4-T04 | Pi协议、配置/doctor/原生只读档、内置Skill、M4-T08设置CAS/表单能力与对象；本任务交付安装、HoH插件表单及live驱动 |

| AC-055-01 | M5-T02 | integration | M5-T06；M2-T06/M2-T14；M2-T16/M2-T18；M3-T02/M3-T10；M4-T04 | 安全恢复/资源归属、QA/Review与J9、影响闭包/监督、M4证据；T02自交付fixture矩阵及真实多解释器，双OS实跑由T08；用户systemd管理器与cgroup终结证明（M2-T06/M2-T14，fix4） |

| AC-055-02 | M5-T02 | integration | M5-T06；M2-T16/M2-T18；M3-T02/M3-T10；M4-T04 | 安全恢复/资源归属、QA/Review与J9、影响闭包/监督、M4证据；T02自交付fixture矩阵及真实多解释器，双OS实跑由T08 |

| AC-055-03 | M5-T02 | recovery | M5-T06；M2-T10；M2-T16/M2-T18；M3-T02/M3-T10；M4-T04 | 安全恢复/资源归属、QA/Review与J9、影响闭包/监督、M4证据；T02自交付fixture矩阵及真实多解释器，双OS实跑由T08 |

| AC-055-04 | M5-T02 | integration | M5-T06；M2-T16/M2-T18；M3-T02/M3-T10；M4-T04 | 安全恢复/资源归属、QA/Review与J9、影响闭包/监督、M4证据；T02自交付fixture矩阵及真实多解释器，双OS实跑由T08 |

| AC-055-05 | M5-T02 | integration | M5-T06；M2-T16/M2-T18；M3-T02/M3-T10；M4-T04 | 安全恢复/资源归属、QA/Review与J9、影响闭包/监督、M4证据；T02自交付fixture矩阵及真实多解释器，双OS实跑由T08 |

| AC-056-01 | M5-T07 | integration | M5-T02/M5-T10；M2-T13/M2-T18；M3-T02/M3-T07；M4-T04 | 回归/三插件与降级、CLI最终结果/Issue投影、规格与追踪、M4证据读取；本任务交付DC-1 scope/成员读取与发布全量义务 |

| AC-056-02 | M5-T07 | integration | M5-T02/M5-T10；M2-T06/M2-T14；M2-T13/M2-T18；M3-T02/M3-T07；M4-T04 | 回归/三插件与降级、CLI最终结果/Issue投影、规格与追踪、M4证据读取；本任务交付DC-1 scope/成员读取与发布全量义务；用户systemd管理器与cgroup终结证明（M2-T06/M2-T14，fix4） |

| AC-056-03 | M5-T07 | integration | M5-T02/M5-T10；M2-T13/M2-T18；M3-T02/M3-T07；M4-T04 | 回归/三插件与降级、CLI最终结果/Issue投影、规格与追踪、M4证据读取；本任务交付DC-1 scope/成员读取与发布全量义务 |

| AC-056-04 | M5-T07 | integration | M5-T02/M5-T10；M2-T13/M2-T18；M3-T02/M3-T07；M4-T04 | 回归/三插件与降级、CLI最终结果/Issue投影、规格与追踪、M4证据读取；本任务交付DC-1 scope/成员读取与发布全量义务 |

| AC-056-05 | M5-T07 | recovery | M5-T02/M5-T10；M2-T13/M2-T18；M3-T02/M3-T07；M4-T04 | 回归/三插件与降级、CLI最终结果/Issue投影、规格与追踪、M4证据读取；本任务交付DC-1 scope/成员读取与发布全量义务 |

| AC-056-06 | M6-T03 | integration | M5-T07；M2-T10/M2-T18；M6-T03 | 发布义务、scope与按commit绑定的判定（T07）；冻结与候选身份；本任务交付合并后的最终SHA、重新冻结与重新验证（REQ-065） |

| AC-057-01 | M5-T08 | deployment | M5-T07/M5-T05；M2-T14；M4-T04 | 发布验证/备份、systemd安装与deployment、完整M4 PTY；目标Web驱动由本任务交付（Q1），无需M6 HoH Web |

| AC-057-02 | M5-T08 | tui-pty | M5-T07/M5-T05；M2-T14；M4-T04 | 发布验证/备份、systemd安装与deployment、完整M4 PTY；目标Web驱动由本任务交付（Q1），无需M6 HoH Web |

| AC-057-03 | M5-T08 | deployment | M5-T07/M5-T05；M2-T14；M4-T04 | 发布验证/备份、systemd安装与deployment、完整M4 PTY；目标Web驱动由本任务交付（Q1），无需M6 HoH Web |

| AC-057-04 | M5-T08 | integration | M5-T07/M5-T05；M2-T14；M4-T04 | 发布验证/备份、systemd安装与deployment、完整M4 PTY；目标Web驱动由本任务交付（Q1），无需M6 HoH Web |

| AC-057-05 | M6-T02 | web-e2e | M5-T08；M2-T14；M6-T02 | 双OS全新VM设施与VM内浏览器驱动（T08）；全新安装/升级/回滚；本任务交付HoH自身Web与web-e2e检查 |

| AC-063-01 | M5-T05 | recovery | M2-T01/M2-T05/M2-T14；M4-T04 | SQLite/WAL/事务、reconcile/锁/epoch、维护部署、M4引用对象/GC；本任务交付产品在线备份、引用闭包与backup pin、维护确认与restore（M4没有产品备份，R-103） |

| AC-063-02 | M5-T05 | recovery | M2-T01/M2-T05/M2-T14；M4-T04 | SQLite/WAL/事务、reconcile/锁/epoch、维护部署、M4引用对象/GC；本任务交付产品在线备份、引用闭包与backup pin、维护确认与restore（M4没有产品备份，R-103） |

| AC-063-03 | M5-T05 | recovery | M2-T01/M2-T05/M2-T14；M4-T04 | SQLite/WAL/事务、reconcile/锁/epoch、维护部署、M4引用对象/GC；本任务交付产品在线备份、引用闭包与backup pin、维护确认与restore（M4没有产品备份，R-103） |

| AC-063-04 | M5-T05 | integration | M2-T01/M2-T05/M2-T14；M4-T04 | SQLite/WAL/事务、reconcile/锁/epoch、维护部署、M4引用对象/GC；本任务交付产品在线备份、引用闭包与backup pin、维护确认与restore（M4没有产品备份，R-103） |


## CTO 决定与剩余问题

来源：CTO 决策原件 (`/home/ai/dev/hoh/.hoh-dev/evidence/spec-drafts-cto-decisions.md`)，标注日期 **2026-11-22**；draft4重新读取最新文件并原样留存到 `/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/cto-decisions.md`，其中追加的DC-1为本轮绑定输入。Q1–Q7 的推荐默认均为 **ADOPTED**，不是重新待决的提案；CTO采纳默认不等于本CR已经独立复审/正式批准。原文件同时记录所有者已批准 CR-031 C1，A5 与 REQ-057 已同步。

| ID | 2026-11-22 已采纳的默认 | 本稿落实与后续验证 |
|---|---|---|
| Q1 | M5验证目标项目真实浏览器流程，HoH自身Web留M6/M7 | 057-01/04、T08与A5；撤销原“阻塞应用”标签，v1 Web范围不减 |
| Q2 | host受理时固定代码快照，不加客户端expected code字段 | 044-04/05、共同约定5；来源不重绑，正常后继/unborn保留REQ-017，恢复/换线拒绝 |
| Q3 | 事件+ArtifactRef持久化series/family，Commander确认分类，Runtime计数 | 055-04；明确series与验证轮次映射、Runtime核对+Commander决定，修复候选仍完整Candidate Gate |
| Q4 | 当前锁定来源/版本为起点，实施核对schema/hook并实测 | 048/051；无法兼容以真实证据按CR-001降级，不虚称版本已经验证 |
| Q5 | 原生支持则原生，缺元数据由HoH引用工件补齐，Hermes负责长期召回 | 049；项目隔离/恢复无法满足时只降级真实集成，required安装诊断保留 |
| Q6 | 独立release_validation_id；DC-1绑定两个scope、members(scope)与全局INVALID | 共同约定7、ADR修订载体、056-02与T07按DC-1整体替换；发布只判rel(C,V)，投影清单/hash一致，普通FAIL不改增量、INVALID全局否决；修订正确性待第4轮复审 |
| Q7 | 现有交互/诊断入口到内部维护，独占恢复且显式确认；保护引用、按operation清理 | 063-04、T05；保留期数值随实际配置加载器交付，不猜值，不加Shell命令 |

上述Q1–Q7继续生效；本轮新增绑定输入是CTO的DC-1（来源与摘要见审查记录），不是作者自行选择第3轮建议中的跨V并集方案。本稿不将设计修正或作者处置记作CR批准。本轮没有新增必须改变 CONTRACT 架构或缩减范围才能裁决的问题。**条件性的 CTO 重规划点**：T02/T07新增 integration 与 T08 的 deployment 先测全阶段成本（包含既有M4义务），保持冻结超时和既有余量；推荐默认是优化/复用或经独立审查增加 required 检查以分担工作并保持原AC全部满足，不延长原timeout、不去掉子例、不给未测项PASS。无法在这些边界内兑现时提交测量与阻塞问题，由CTO裁决；如需更改CONTRACT或降低门槛则必须升级所有者，本稿不批准这种变更。插件锁/新schema若与已采纳默认不兼容，同样先以证据说明差异再细化，不静默套用。

### r2 的裁定（Q-A..Q-G，CTO 2026-12-15）

| ID | 裁定 | 本稿落实 |
|---|---|---|
| Q-A | M6/M7 的教训由 CR-031/CR-032 吸收；只有改变 M5 任务自身行为的进入本 CR；已完成 M2–M4 需求的教训在 M5-T01 落地时另提教训 CR，由所有者批准；没有一条被丢弃 | docs/24 逐项吸收的 r2 两张表；M5-T01 |
| Q-B | HoH 自身 Web 在全新 VM 上的真实浏览器流程为 AC-057-05，归 M6 的 Web 任务；Q1 的目标项目部分留在 M5；M7-T04 覆盖两部分 | REQ-057；M6-T02、M6-T04；M5-T04 写 NOT_RUN 与 owner |
| Q-C | 合并发布为 REQ-056 的第六条 AC，与 REQ-065 同任务 | AC-056-06；M6-T03；超过五条的理由写在 REQ-056 决定 |
| Q-D | 选档准则由本 CR 给默认值，所有者可在批准时改定阈值 | REQ-029 追加片段；M5-T11 |
| Q-E | 保留 M5-T02/M5-T07 的拆分，M5-T01 逐项写明 CR-018/020 的载体 | M5-T01.done_when；“M5-T02”的对应 |
| Q-F | 沿用 `deployment` 检查；`deployment-vm` 只是重规划选项 | 不改，见上文“条件性的 CTO 重规划点” |
| Q-G | AC-050-02 留在 plugin-live | 不改 |

### 所有者确认项（docs/08 第 2 点）

下列各项已按较严的读法写入，不阻塞 r2 的审查；所有者在 M5-T01 批准时确认或改定；未改定前以本稿为准。

| 项 | 本稿的读法 | 可选的其它读法 |
|---|---|---|
| REQ-057“目标为CLI/Web或服务” | 同时指 HoH 自身的部署（AC-057-05，M6）和 HoH 验证的目标项目（AC-057-01..04，M5） | 只指其中之一，会少一组验收 |
| REQ-057 的系统矩阵 | Ubuntu 24.04 与 26.04 各在全新 VM 上实跑，不以一个代替另一个 | 只跑一个版本，不符合 CONTRACT 的首发支持范围 |
| REQ-029 的选档准则 | 改动面、跨模块、公开接口或数据模型三项；取较高档；不能判定时为 full | 所有者给出别的阈值，例如按改动文件数 |

## 审查记录

第1轮：Claude Reviewer（解析模型 `claude-opus-5-5`），原生 session **`c648c29b-040f-47a5-895e-543094af09fd`**，attempt **`349314cc-8dfa-4912-bb5b-128f663e6387`**；来自原生 attempt 记录的 session_ids，不用桥 attempt_id冒充session。受审输入为draft1（commit `6c0fc5b67aeec72579f1cc2a5cf1070e9e17ee47`，源基线 `8d9ae599d30982fd431b950dec229786cdc15379`）；报告结论 **FAIL**（0 critical、2 high、8 medium、8 low）。启动记录 `/home/ai/dev/hoh/.hoh-dev/evidence/m5spec-review-claude-r1.out` 指向 `/home/ai/dev/hoh/.hoh-dev/attempts/349314cc-8dfa-4912-bb5b-128f663e6387/attempt.json` 及 `stdout.jsonl` 的最终 `hoh-report`；原记录、已核对stdout_sha256的原生会话、提取报告与CTO决定留存在主仓库 `/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d2/`。NATIVE_TURN_COMPLETED仅代表报告交付，不能当设计PASS。

| finding | 原等级 | draft2处置与可复核位置 |
|---|---|---|
| CR30D-01 | high | 修复：共同约定7/056-02/T07定义record_evidence边界、独立发布投影与INVALID例外、篡改/FAIL/重启/取消子例；不再推给未来ADR决定 |
| CR30D-02 | high | 修复：共同约定5/044-04区分来源与正常后继，保留next_attempt，排除只读职位，恢复换线仍拒绝 |
| CR30D-03 | medium | 修复：共同约定4/055-04区分series与自动验证轮次，Runtime核对+只读Commander决定，每修复候选完整Candidate Gate |
| CR30D-04 | medium | 修复：049-04只测已具备的Candidate Gate/accepted/Issue；发布记忆claim负例移056-01正对照上 |
| CR30D-05 | medium | 修复：055-02/T02明确四格为fixture矩阵、真实多解释器设施自交付、双OS真实执行归057/T08 |
| CR30D-06 | medium | 修复：057/T08先测全阶段成本与600s余量、超预算CTO重规划；VM镜像与VM内驱动归T08并锁入environment，供M6复用 |
| CR30D-07 | medium | 修复：044-05独立unborn起点，git_commit:null/unborn:true与本任务首提交后继，外部首提交拒绝 |
| CR30D-08 | medium | 修复：044-01明确W上追加R的parent/tree、failed ref命名/CAS，用户目录不换分支、不改写历史 |
| CR30D-09 | medium | 修复：39场景全列必需命名子例与逐项pass_criteria；检查驱动缺例FAIL，连续/并发子例保留同库/候选/栅栏 |
| CR30D-10 | medium | 修复：051-05以tui-pty实际编辑/错误/保存重开HoH插件表单，required保留；闭包与T03同步 |
| CR30D-11 | low | 同文修复：Q1–Q7已采纳的日期/来源明确，撤销已关闭的pending/blocking语义，Q6接线补齐但不自批 |
| CR30D-12 | low | 同文修复：A2/闭包/T05更正M4-T08 CAS归属并复用T03/T10备份基础 |
| CR30D-13 | low | 同文修复：044-05 UNKNOWN_EFFECT属于Attempt/effect，输入仍DELIVERED |
| CR30D-14 | low | 同文修复：055-01明确无结论超时后PASS投影为PASS而非FLAKY |
| CR30D-15 | low | 同文修复：048-04单Compact无Hermes flush；含Hermes组合才有flush顺序/失败子例 |
| CR30D-16 | low | 修复：apply/probe参数化路径、记录git show命令；全部本轮证据在主仓库m5-spec-d2，scratch按确切路径登记后清理 |
| CR30D-17 | low | 同文修复：051-04/T03共用诊断覆盖三适配器，保留原错误，不限插件，不冒充live |
| CR30D-18 | low | 同文修复：063-04给出设置→维护、确认/取消确认、operation查询与安全点取消子例 |

第1轮18项在draft2均有作者处置、无low延期；第2轮确认CR30D-01仍有缺口，见下表。“修复”是作者处置，不替代独立复审结论。下一轮限定本修复diff、相关契约调用链和回归，不新增本任务范围外实现。本轮不启动任何live审查会话。


第2轮：Grok Reviewer（原生记录解析模型 `grok-4.7`），session **`01a1ffb5-e62c-7bd1-b52e-26965172347a`**，attempt **`21bbf0ad-107e-4e77-bda0-9ae5d9f0e2b7`**；只审修复diff `6c0fc5b67aeec72579f1cc2a5cf1070e9e17ee47..8cd48eab4646bf46dfa6f399dca35aca4cbf7ea8` 及调用链。最终 `hoh-report` 为 **FAIL（1 high、1 medium）**；确认CR30D-02..18已解决，CR30D-01部分解决。来源 `/home/ai/dev/hoh/.hoh-dev/evidence/m5spec-review-grok-r2.out` 指向原生attempt；核对原始stdout摘要后，将原记录、会话及提取的最终报告保存到 `m5-spec-d3/r2-attempt.json`、`r2-stdout.jsonl`、`r2-report.json`。原生完成只表示报告交付，不是设计PASS。

| finding | 原等级 | draft3处置及第3轮核对 |
|---|---|---|
| CR30D-50 | high | draft3修复旧读取端串扰，第3轮确认RESOLVED；同时发现发布读取端缺失CR30D-100，不能据此认定发布设计通过。旧目录排除方案在draft4被DC-1整体替换 |
| CR30D-51 | medium | draft3补齐追加恢复后的用户目录/index/工作树状态，第3轮确认RESOLVED；本轮不改该修复 |

第3轮：Claude Reviewer（原生解析模型 `claude-opus-5-5`），session **`5975cd64-fb33-48be-9423-51ff58bd560a`**，attempt **`e9a6f214-efe6-41f9-b635-d3ead77211e2`**；审查修复diff `8cd48eab4646bf46dfa6f399dca35aca4cbf7ea8..f0c2ff12e8264b9ad8b92c349a88869bdade8282` 及调用链。最终 `hoh-report` 为 **FAIL（1 high、2 low）**。启动记录 `/home/ai/dev/hoh/.hoh-dev/evidence/m5spec-review-claude-r3.out` 指向原生attempt；本轮核对stdout_sha256后保存 `m5-spec-d4/r3-attempt.json`、`r3-stdout.jsonl`、`r3-report.json` 和 `r3-final.md`。原生完成只表示报告交付，不代表设计PASS。

**DC-1 设计修正先于本轮修改。** CR30D-01→50→100连续三轮属于同一发布成员家族；前三稿逐次补写入端、候选扫描端，仍漏掉发布义务内部的traceability/QA/Review读取端。CTO在 `/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d3/design-correction-release-members.md` 给出绑定DC-1（标注2026-11-22，本轮原文副本 `m5-spec-d4/design-correction-release-members.md`）。本稿以两个互斥scope、驱动记录scope、members(scope)、单V判定与同成员投影、全局INVALID和不迁移历史整体重写，删去旧方案的规范表述。第3轮报告提议汇总同C较早V记录；**采用的是DC-1的每V独立scope**，旧V留历史，既有全局否决/Run Issue继续阻断，不能混读多个V。来源文件hash与输入版本记入本轮source bindings。

| finding | 原等级 | draft4处置与可复核位置 |
|---|---|---|
| CR30D-100 | high | 作者修复：共同约定7、ADR-027修订载体、REQ/TEST-056、逐AC闭包、T07 done_when和应用清单全部按DC-1；新增仅增量成员不满足/本V发布成员退出0正反对照，核对QA/Review发布引用、同清单/hash、全局INVALID、普通FAIL增量不变及scope绑定。待第4轮独立核对，不自签PASS |
| CR30D-101 | low | 延期到下方M5 low清理包；本轮不扩展恢复实现/AC |
| CR30D-102 | low | 延期到下方M5 low清理包；DC-1保留全局否决，补充Python脚本能力说明另列待办 |

**M5待办（M5-T08的verify前low清理包，逐项修复或按AC记有证据的延期）。**

| 来源 | 等级 | 待办 / 责任 |
|---|---|---|
| 第2轮无编号备忘1 | low | `refs/heads/hoh/failed/...`进入分支列表的呈现，M5-T06相关恢复工作 |
| 第2轮无编号备忘2 | low | `lineage_generation`的持久位置与递增事件，M5-T06相关STEER工作 |
| CR30D-101 | low | M5-T06补ref CAS与index/工作树应用的顺序，以及按operation精确hash识别自己半完成状态的崩溃子例，避免当成用户改动；来源r3-report.json的AC-044-01/02证据 |
| CR30D-102 | low | M5-T07/docs/22注明Python traceability不读store，某scope脚本退出0不能证明C没有其他scope的全局INVALID；Runtime仍须读全局否决；来源r3-report.json与traceability.py文档说明 |

**第4轮为上限。** 下一步由主会话在全新独立会话只审 `f0c2ff12` 到本稿提交的修复diff、调用链与回归，风险范围为发布成员选择/记录/读取/投影/全局否决；本委派不启动live会话。无critical/high即按docs/19收敛，第4轮medium由开发者先红后绿修复、主会话核对，不再开一轮；范围外medium/low进入待办。若第4轮仍有critical/high，先根因设计修正，再一个全新会话做最后第5轮，只核这些项；仍有即报告所有者阻塞。设计修正不重置轮数。CR状态仍为DRAFT。

### r2 增量审查

r2 需要一次独立审查（非 Claude，因为作者是 Claude）。范围是 `eccf685e` 到 r2 末次提交的本文件 diff，加上它引用的契约与任务归属；重点是四条新 AC 的可判定性与 owner、M5 之外的五处契约改动、补-1 与补-2 是否应在本 CR 承接，以及与刷新清单或裁定文字不同的地方。通过条件沿用 docs/19：没有 critical/high，medium 都已处置。审查结论写入 `reports/reviews/`，不写进本文件。

第 1 轮（Codex，2026-12-15，审 `65d5541e`）为 FAIL：1 critical、4 high、5 medium、1 low。fix1 逐条处置，见修订表的 R-100..R-110 行；复核只看 fix1 的 diff 及它触及的调用链，结论由复核给出，本文件不自批。

第 2 轮（Codex，2026-12-15，审 `65d5541e` 到 `8653d14a` 的 fix1 diff）为 FAIL：3 high、3 medium、1 low。R-150、R-151 与第 1 轮的 R-100 同属一类（低空间窗口的可靠性），连续两轮出现，所以先由主会话写出设计修正 DC-LOWSPACE，再由 fix2 逐条处置，见修订表的 R-150..R-156 行。第 3 轮由新的非 Claude 会话只审 fix2 的 diff、它触及的调用链与回归；第 4 轮为上限（docs/19）。

第 3 轮（Grok，2026-12-15，审 `8653d14a` 到 `a22b4265` 的 fix2 diff）为 FAIL：1 high、1 low，R-150、R-152..R-156 判为已闭合。fix3 按主会话的裁定处置 R-200、R-201，见修订表的这两行。第 4 轮由新的非 Claude 会话只审 fix3 的 diff、它触及的调用链与回归。

第 4 轮（Codex，2026-12-15，审 `a22b4265` 到 `54d39f3d` 的 fix3 diff）为 FAIL：2 high、1 medium，R-201 判为已闭合。第 4 轮是上限而仍有 high，所以按 docs/19 先由主会话写出根因设计修正 DC-CR030-UNKNOWN（U1–U7），再由 fix4 处置 R-300..R-302，见修订表的这三行。之后只再开一次最终复核：由新的非 Claude 会话承担，范围限于这三条；仍有 critical/high 即报所有者决定。

第 5 轮（最终复核，Codex，2026-12-15，审 `54d39f3d` 到 `36089585` 的 fix4 diff）为 FAIL：1 high、2 medium、2 low；R-302 判为已闭合，R-300、R-301 判为部分闭合。按所有者 2026-11-23 的常设指示，主会话执行自己的建议并上报：给 DC-CR030-UNKNOWN 加补充 1（U8–U10），由 fix5 处置 R-400..R-404，见修订表的这五行。之后由新的 Codex 会话只审 fix5 的 diff 与它触及的调用链，新发现在范围之外的进入待办；没有 critical/high，主会话即按 CR-003 D1 批准；仍有则由主会话决定并上报所有者，不再自动开下一轮。

第 6 轮（fix5 修复差异复核，Codex，2026-12-15，审 `36089585` 到 `db52be82` 的 diff）为 FAIL：1 high（R-450）、1 medium（R-451）；R-400..R-404 全部判为已闭合，lead 声明的落盘后整行消失边界与写者第 2–5 项成立。主会话依所有者 2026-11-23 的常设指示裁决并上报：给 DC-CR030-UNKNOWN 加补充 2（U11–U12），明确账本字节与所绑定可读执行记录决定判定、驱动退出报告不决定判定，以及对全部断链形状的写者拒绝断言，由非 Claude 写者（agy）按此完成 fix6，之后由主会话核对并按 CR-003 D1 批准、将升级事项与残余风险上报所有者，不再自动开启新一轮复审。

r2 已处理：本文件“来源”与“复现脚本”处原有五个指向 `/home/ai/dev/…` 的 Markdown 链接，`validate_bundle.py` 在没有这些文件的机器（含 CI）上会报断链；r2 已把它们改为行内代码，目标与文字不变。

## 批准后应用清单与不变内容

| 文件/范围 | 拟改动与实施责任 |
|---|---|
| contracts/requirements.json | 替换上述九对象（r2：42条AC），并按追加片段给REQ-029加一条；旧九AC与REQ-029原三条保留原范围/标识 |
| contracts/acceptance-scenarios.json | 替换九项需求的对应场景并加入新场景，共42个（r2），另加TEST-029-04；check_id均在原计划 |
| contracts/development-tasks.json | 替换M5四项为十一项（1 spec、9 implement、1 verify；r2）；CR-018/020承接文字完整进入T02/T07；r2另替换M3-T08、M6-T02、M6-T03、M6-T04四个对象，它们与其它M6/M7任务的依赖都不变 |
| docs/02-functional-spec.md、docs/18-traceability.md | gen_spec_views生成，不手写另一套权威 |
| contracts/baseline-lock.json | 只有正式批准/应用或隔离机械实验才relock；真实工作树本次不变 |
| docs/24-dev-lessons-to-product.md | 正式应用时为吸收条目追加CR-030与AC引用，不删除原经验；本稿不编辑它。r2：36条新条目按吸收表写明载体（AC、CR-031/CR-032或教训CR的编号） |
| docs/adr/ADR-027.md | 正式应用同步决定10/11的scope/members(scope)、发布QA/Review上下文与同清单/hash投影；关联决定6/8的环境变量/执行字段/目录，决定5全局INVALID不改；原则一的outcome函数增加低空间一项（LOW_SPACE），决定8的恢复协议改为先写待收取记录，并加入执行账本与RESULT_UNKNOWN（fix4），账本按字节只追加、断链即阻断候选（fix5，R-400），执行记录先于recorded终态行持久落盘、判定只以账本字节与所绑定可读执行记录为准且驱动退出报告不决定判定、写者对全部断链形状均拒绝追加（fix6，R-450、R-451），这些由M5-T02修订；差异表“发布清单之外的成员”一行由M5-T07修订（fix4，R-301；fix6，R-450）；其余代码由M5-T07交付 |
| docs/adr/ADR-028.md、docs/adr/ADR-029.md（fix2） | M5-T02按上文的修订载体修改：无结论集合引用acceptance::INCONCLUSIVE并含LOW_SPACE；空间不足的补收失败不计次数、不置STALE；evidence_unwritable（仅限结果本身写不进去）与RESULT_UNKNOWN按永久失败判定并以evidence_unrecoverable处置，未判定前轮次不关闭（fix3，R-200；fix4），断链的账本同样处置，interrupted暂时写不进去的执行只登记、轮次等待（fix5），完整可解析接链但未确认fsync的interrupted行对读取者已是INTERRUPTED、重跑仍须等到unit停止（fix6，R-450）；ADR-028决定7改为检查命令进入自己的scope，宿主启动时先判定检查执行、再停止Attempt的其余进程（fix4，R-300）。同步crates/hoh-core/src/verification/acceptance.rs与persistence/closing.rs的测试 |
| docs/adr/ADR-021.md、docs/adr/ADR-038.md与REQ-043决定（fix4，R-300） | M5-T02：Attempt的终结证明再加“检查scope已空并停止”，规格批准的来源判定把检查scope算作Attempt的cgroup；原有条件不减。REQ-043的那句决定在受锁的requirements.json里，随M5-T02的新CR重锁（fix5，R-404） |
| contracts/execution.schema.json与Rust Record | M5-T02先增加可选disk_space（共同约定11，阈值限定在合法区间），同步两个驱动与verification.rs、traceability.py；M5-T07随生产支持增加可选evidence_scope（incremental或release:<V>，缺省incremental），旧记录不重写；两个受锁补丁各以新的已批准CR重锁（fix2，R-156），完整Rust契约回归；不在本次文档副本应用器内提前落schema |
| scripts/product/traceability.py、scripts/product/independent.py与产品member-scan | M5-T07实现members(scope)，增量与发布读取互斥；发布上下文引用本V，traceability排在其他required发布记录之后，投影/verdict绑定同成员清单/hash；M7-T02仍负责v1 argv及交付真实性，不推迟T07实现 |
| crates/hoh-app/src/verify/check.rs、verify/freeze.rs与hoh-core持久收取/投影 | M5-T02先调整封存次序并交付seal_deferred、evidence_unwritable与补收（共同约定11，fix2），再交付执行账本的追加、检查的systemd scope与重启后的INTERRUPTED/RESULT_UNKNOWN判定（fix4，R-300、R-301），`.hoh/ledger/`加入冻结守卫的路径、引用保护与备份闭包（恢复备份不覆盖现场的账本，fix5）；M5-T07从持久生产者选HOH_EVIDENCE_SCOPE并写execution；release目录层级接入创建/全scope查重与不重叠/pending/reconcile/引用保护/守卫，其中扁平待收取索引pending_candidates与按证据路径收取的pending分别处理（R-105）；record_evidence与reports按义务分路，增量行不变、全局INVALID同事务、V历史不可迁移；必要新迁移另审 |
| 实现任务后续ADR/docs/06/07/14/15/用户指南 | 按已采纳Q决定同步已实现行为与执行过的命令；契约/SQL需要变化时先提交细化补丁与新编号迁移，不暗改旧migration |
| config/plugins.json与tests/check-plan.json | 本次应用片段均不改。M5-T03可执行driver交付时才替换plugin-live占位argv，保持mode/live、timeout/artifacts；版本锁变动须精确来源、完整性与兼容证据 |
| tools/run_check.py（r2；fix2 补列） | M5-T02 增加 `disk_space` 的采样与写入，阈值固定为 33554432；启动命令前把启动行追加到该候选的执行账本，追加失败就不启动；每次追加之前核对整条链，任一断链形状（含末行缺换行、中间行不能解析或摘要断链）即拒绝并报 `ledger_broken`、字节不变（fix5，R-400；fix6，R-451）；`execution.json` 写不进去时以 `evidence_unwritable` 非零退出；`execution.json` 经 `atomic_json` 落盘并 `fsync` 之后再追加 `recorded` 终态行（fix3，R-200；fix4，R-300、R-301），非断链的终态追加失败或不能确认落盘时以诊断原因 `ledger_unconfirmed` 非零退出、绝不报 `evidence_unwritable`（fix6，R-450）。该文件受锁，以新的已批准 CR 重锁 |
| tools/common.py（fix4） | M5-T02 增加执行账本的追加（含写者对自己失败追加的撤销，fix5）与整链核对函数（覆盖末行缺换行与中间行损坏，fix6），供 `tools/run_check.py`、`tools/release_gate.py` 与 `scripts/product/traceability.py` 共用，不写第二份。该文件受锁，以新的已批准 CR 重锁 |
| tools/release_gate.py、contracts/release.schema.json、docs/10-acceptance.md 的执行账本核对（fix4，R-301） | M5-T07：`--manifest` 读完整本账本并核对整条链，判定只以账本字节与所绑定可读执行记录为准、不以驱动退出报告为准（fix6，R-450），V 要求的检查有丢失结果的执行或 `recorded` 行所绑定执行记录不可读/摘要不符即拒绝，不论清单列出了哪些执行；schema 增加必填对象 `ledger`（`path`、`head_sha256`）；docs/10 的证据链增加这一项。三个文件都受锁，以新的已批准 CR 重锁；docs/22 的清单说明同步 |
| 产品的 V 提交（fix4，R-301） | M5-T07：持账本锁读取、核对整本账本，把 head 写进同一事务的发布 manifest；与 `release_gate.py` 各自判定，互不代替 |
| 教训 CR（r2，新文件） | M5-T01 落地时按编号登记表取号提出；逐条给出已完成需求的 AC、场景与 owner 任务，所有者批准后另行 relock；未批准前吸收表的这些行仍为未落地 |
| CR-031、CR-032 的刷新（r2） | M6-T01：AC-056-06 随 REQ-065，AC-057-05 归可用 web-e2e 的任务，VM 设施复用 M5-T08，吸收表中的 CR-031 行；M7-T01：吸收表中的 CR-032 行，M7-T04 在同一候选上覆盖 REQ-057 的两部分 |
| tools/release_gate.py、scripts/product/traceability.py 的包装器记录（r2，补-1） | M5-T07 按 ADR-042 移交事项实现：只对 HoH 自身的正式 integration 读取 wrapper.json，按 REQ-056 决定的五项条件接受；最终退出非零、清理未证明、锁未释放、缺失、exec_id 不符、摘要不符为 FAIL，SKIPPED 不计满足；release_gate.py 受锁，其补丁（连同共同约定 11 的拒绝）随 T07 审查，以新的已批准 CR 重锁；阈值与 policy 不变。记录的定位方式与封存后的绑定记录写入 ADR-042 的修订 |
| 静态守卫与登记表（r2） | 新的事件 kind 进入 `crate::kinds` 登记；触及持久层文件、嵌入 Markdown 或 feature 时更新 `scripts/product/persistence-whitelist.json` 并说明理由（CR-045、CR-057、CR-058、CR-059）；守卫只按其规则扩展，不为通过而放宽 |
| 发布记录的来源（r2） | 测试块与发布成员只来自 check 类执行（CR-060）；`evidence.recorded` 的 kind、candidate_id 与 `candidate.frozen` 的 artifacts 继续作引用保护的根 |
| 正式测量（r2） | T02/T07 等给 integration 加场景后，用 `python3 scripts/product/m4measure exclusive --out … -- python3 tools/run_check.py …` 实测；结果与 CR-042 的 3000 s 工作预算、600 s 余量对照 |
| 审查者数量（r2） | 改动 ADR-044 §0 所列文件（`persistence/read_handle.rs`、`query_sql*`、`Reader::run_projection`、`get_run_port.rs` 等）的切片用两名互补审查者，编号段不相交（docs/19） |
| docs/adr/ADR-045.md（r2） | M5-T03 加入 HoH 锁定插件目录这一根及其摘要来源，并写明身份判定工件的内容、绑定与汇总后的复核（共同约定 9）；`contracts/live-session.schema.json` 与决定 5 的五个字段不变 |
| .hoh-dev/environment.json（r2） | M5-T08 增加 VM 镜像名/版本/sha256、虚拟化、浏览器与驱动条目；该文件不受锁，随候选冻结 |
| 文档同步（r2，plan.md §5） | README 的基线与任务数、docs/04 的 crate 列表、docs/12 的 `hoh web` 说明在 main 上已同步，应用后按新计数再更新；docs/03 的验收归属段由“计划”改为实际 owner；docs/06 的选档段与 `config/hoh.example.toml` 的注释由 M5-T11 在行为交付时改 |
| 本文件的绝对路径链接（r2） | 已在 r2 改为行内代码（五处，目标与文字不变）；落地时无需再改 |

不新增需求、不改CONTRACT、不改release_class/release_targets、policy或任何required阈值；gate工具与受锁schema的改动只有下表所列（r2，补-1；fix2，R-156），都只收紧，不放宽。正式应用若涉及schema、SQL或枚举，要把源码映射列入影响闭包并运行完整`cargo test --workspace --locked`；本次不改这些文件，不把未运行的Rust/产品/live测试标PASS。

受锁门禁的改动汇总，连同需求与场景两个契约（fix2，R-156；两个契约由 fix5 补齐，R-404）：

| 受锁文件 | 改动 | 交付任务 |
|---|---|---|
| `contracts/execution.schema.json` | 可选字段 `disk_space`（共同约定 11） | M5-T02 |
| `contracts/execution.schema.json` | 可选字段 `evidence_scope`（共同约定 7） | M5-T07 |
| `tools/run_check.py` | 采样并写 `disk_space`，阈值固定为 33554432；`execution.json` 写不进去时以 `evidence_unwritable` 非零退出 | M5-T02 |
| `tools/run_check.py` | 命令启动前把启动行追加到该候选的执行账本，追加失败就不启动；`execution.json` 经 `atomic_json` 落盘并 `fsync` 之后再追加终态行（共同约定 11；fix4，R-300、R-301）；任一断链形状（含中间行不能解析与摘要断链）即拒绝追加、不改账本并报 `ledger_broken`（fix5，R-400；fix6，R-451）；非断链的终态追加不能确认落盘时以诊断原因 `ledger_unconfirmed` 非零退出、绝不报 `evidence_unwritable`（fix6，R-450）。产品检查驱动（不受锁）同组交付，写同一本账本 | M5-T02 |
| `tools/common.py` | 执行账本的追加（含写者对自己失败追加的撤销）与整链核对函数（含末行缺换行与中间行损坏），三个使用者共用（fix4，R-301；fix5，R-400；fix6，R-451） | M5-T02 |
| `tools/release_gate.py` | 按共同约定 11 拒绝低空间窗口内的 PASS、缺 `disk_space`、阈值越界或不符的发布记录 | M5-T07 |
| `tools/release_gate.py` | 按 REQ-056 决定的五项条件核对 ADR-042 的包装器记录（补-1） | M5-T07 |
| `tools/release_gate.py` | `--manifest` 读完整本执行账本并核对整条链，判定只以账本字节与所绑定可读执行记录为准、不以驱动退出报告为准（fix6，R-450）；账本缺失、断链、不延伸清单所记的 head，清单列出的执行没有相符的 `recorded` 行，V 要求的检查的 `recorded` 行所绑定执行记录不可读或摘要不符，或有 `RESULT_UNKNOWN`、`evidence_unwritable`（结果未记录）、没有终态的执行，都拒绝，不论清单列出了哪些执行，也不论驱动（共同约定 11；fix4，R-301；fix5，R-400、R-402；fix6，R-450）；完整可解析接链且摘要与可读执行记录相符的 `recorded` 行即终态。产品的 V 提交（不受锁）做同样的核对 | M5-T07 |
| `contracts/release.schema.json` | 必填对象 `ledger`：账本路径与 head 的 sha256（fix4，R-301） | M5-T07 |
| `docs/10-acceptance.md` | 证据链增加执行账本一项（fix4，R-301） | M5-T07 |
| `contracts/requirements.json` | REQ-043 决定中“每个Attempt的进程在其启动门打开前移入它专属的子cgroup，以cgroup.kill停止”一句与它后面的终结证明：检查命令进入自己的 scope，证明再加“检查 scope 已空并停止”，原有条件不减（fix4，R-300） | M5-T02 |
| `contracts/requirements.json` | 九个需求对象与 REQ-029 的追加片段，内容见“需求对象”一节与上面的应用清单第一行 | M5-T01，随本 CR 应用时重锁 |
| `contracts/acceptance-scenarios.json` | 42 个场景与 TEST-029-04，内容见“场景对象”一节与上面的应用清单第二行 | M5-T01，随本 CR 应用时重锁 |

上表最后两行就是本 CR 的应用。其余各行本 CR 只给出规格，应用时不改那六个门禁文件，也不改 REQ-043 的那句决定。补丁随交付任务实施，各在一份新的、已批准的 CR 下重锁：本 CR 应用并提交之后，`tools/baseline.py:20–31` 不接受对它再次 relock，也不接受 `--amend`。正文与任务中“审查并重锁”都指这个办法。共同约定 9 的判定工件用 `release_gate.py` 现有的 raw_evidence 核对，不改该文件；`scripts/product/traceability.py` 不在受锁清单内。

## 验证方式

### r2 的验证（2026-12-15）

r2 只做了**文档机械自测，非验收**。43 条 AC 的产品行为、scope 实现、真实 Agent 与插件、全新 VM、浏览器和 Rust 回归均为 **NOT_RUN**；CR 为 DRAFT r2，增量审查第 1 至 6 轮均为 FAIL，fix6 按 DC-CR030-UNKNOWN 补充 2 完成修改后待主会话核对与 CTO 批准。下表是 fix6 定稿后重跑的结果。工作树里只改了本文件。

应用与核对在本任务登记的临时目录中进行：从 `eccf685e` 克隆一份副本，放入本文件，只在副本里应用 14 个 JSON 片段（九个需求对象、42 个场景、11 个 M5 任务、REQ-029 追加片段、TEST-029-04、四个其它任务），再生成视图并 relock。副本中的 APPROVED 是机械实验占位，不是批准；副本与它的锁不带回。脚本与原始输出留在工作树的 `.hoh-dev/self-tests/m5t01/cr030r2/`（fix1 至 fix6 的在其下 `fix1/` 至 `fix6/`，不提交）。

| 命令 | 退出码 | 结果 |
|---|---:|---|
| 副本：`apply_r2.py`、`tools/gen_spec_views.py`、`tools/baseline.py relock --cr docs/cr/CR-030-m5-detailed-spec.md` | 0 | 副本 revision 44，31 个受锁文件 |
| 副本：`tools/validate_bundle.py` | 0 | BUNDLE_ONLY PASS：70 项需求、60 项 detailed、280 条 AC、80 个任务，product_accepted=false |
| 副本：`probe_r2.py` | 0 | 43 行闭包表与任务、场景的 owner/check 一致，能力提供者都是祖先或本任务；237 个具名子例与通过标准逐一对应；其余需求、场景、任务与 policy、check-plan、protocol、execution.schema、openapi 未变 |
| 副本：`python3 -m unittest`，模块 test_bundle、test_traceability、test_trace_export、test_gate、test_independent | 0 | 分别为 56、77、9、110、15 项，OK（共跳过 2 项，跳过不计 PASS） |
| 副本：`bash scripts/check.sh --bundle`（应用后的整套自检） | — | r2 定稿（`65d5541e`）时退出 0，1886 项 OK（跳过 3 项）；fix1 至 fix6 的结果写在各自的交付报告里 |
| 临时目录：`scope_patch.py`（jsonschema） | 0 | `evidence_scope` 补丁 12 个正反例符合预期；未打补丁的 schema 拒绝该字段 |
| 临时目录：`disk_space_patch.py`（jsonschema） | 0 | `disk_space` 补丁 18 个正反例符合预期，含阈值区间两端与越界值；`lowest_available_bytes < min_free_bytes` 的窗口判定 6 例、阈值绑定 7 例一致；未打补丁的 schema 拒绝该字段 |

每次提交前的整套 bundle 自检结果与日志路径写在交付报告里，不写进本文件，以免提交后再改动。正式应用时须在当时的 main 上重新核对并完整运行 bundle 与 `cargo test --workspace --locked`。

### r1 第 4 稿的验证（历史）

以下是 r1 的记录，其中的工作树、revision 与计数（39 条 AC、244 AC、71 tasks）只对当时的输入成立，不代表 r2。

本次为**文档机械自测，非验收**。拟议39条产品AC、scope实现、live Agent、插件、双OS/浏览器、soak与Rust产品回归均 **NOT_RUN**。第3轮设计FAIL是修订输入；第4轮尚未启动，CR保持DRAFT。真实工作树仅改本CR，不更改产品源码、锁定契约、检查计划、任务板或全局PROGRESS；不push。

全部本轮证据在 **`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/`**：原生第3轮记录/原始会话/最终报告、绑定DC-1、最新CTO决定、输入版本与摘要、复现脚本及逐命令argv/cwd/退出码/耗时/原始合并stdout-stderr。`r3-report.json`取自已核对stdout_sha256的最后result之hoh-report；报告仍是FAIL，不把native completion当设计通过。`source-bindings.json`、`cited-source-bindings.json`记录当前基线、已读源码与M4/M6/M7/CTO来源；`unchanged-source.json`核对其余1255个跟踪文件与draft3逐字节相同，`fix-scope.json`记录状态行与JSON修订范围。

实际以 `mktemp -d /home/ai/dev/m5spec-XXXXXX` 创建 **`/home/ai/dev/m5spec-2QXrW0`**，根及证据目录的 `ownership.json`登记任务与确切路径；`repo/`是draft3 commit `f0c2ff12e8264b9ad8b92c349a88869bdade8282`的本地共享对象克隆。先校验原副本，再复制本CR并仅在副本应用9个REQ对象、39个场景和10个M5任务。副本CR头的APPROVED是带显式说明的机械实验占位，不是CTO批准；真实工作树状态行不变。副本重锁从revision22到23、27个受锁文件，锁不复制回真实工作树。TMPDIR固定为登记根的`tmp/`，非root执行，工具/受测输入记在 `suite-inputs.json`。只按确切登记根清理，结果留在 `cleanup.json`。

副本没有应用DC-1的生产代码或execution.schema字段；这些由M5-T07实施。M4原文由 `git show prep/M4-T01-spec:docs/cr/CR-028-m4-detailed-spec.md`取得并保存为 `m4-cr028.md`，probe仅将其任务图覆盖到内存核对闭包，没有应用完整M4契约/产品实现。正式M4+M5合并仍须重验；M6/M7的批准也不等于实现或验收。

复现脚本：apply.py (`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/apply.py`)、probe.py (`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/probe.py`)、audit.py (`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/audit.py`)、run-command.py (`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4/run-command.py`)。apply要求登记的scratch根并拒绝真实工作树；probe的M4输入显式传入。下表E=`/home/ai/dev/hoh/.hoh-dev/evidence/m5-spec-d4`，S=`/home/ai/dev/m5spec-2QXrW0`；同名JSON/log保存完整展开命令与原始输出。

| 位置 / 实际命令 | 退出码 | 结果与记录 |
|---|---:|---|
| S/repo（应用前）：`python3 tools/validate_bundle.py` | 0 | 原基线结构校验；baseline-validate.json/log |
| 工作树：`python3 E/audit.py /home/ai/dev/hoh-wt/m5-spec` | 0 | 39AC/39场景、166具名子例、39行闭包、DC-1正反对照/应用清单/T07/审查待办齐备；其他REQ/场景/任务JSON与DRAFT状态不变；draft-audit.json/log |
| S/repo：`python3 E/apply.py S/repo` | 0 | 9REQ/39场景/10任务，只在副本应用；apply.json/log |
| S/repo：`python3 E/probe.py S/repo E/m4-cr028.md` | 0 | 8 implement、唯一AC/check owner、每任务≤2REQ/≤8AC、能力闭包及M4图覆盖均0错误；policy/plan/protocol不变；probe.json/log |
| S/repo：`python3 tools/gen_spec_views.py` | 0 | 生成docs/02与docs/18；generate.json/log |
| S/repo：`python3 tools/baseline.py relock --cr docs/cr/CR-030-m5-detailed-spec.md` | 0 | 仅副本revision23；relock.json/log |
| S/repo：`python3 tools/validate_bundle.py` | 0 | BUNDLE_ONLY PASS：70REQ、52 detailed、244AC、71 tasks，product_accepted=false；validate.json/log |
| S/repo：`bash scripts/check.sh --bundle` | 0 | 570 tests，2590.187s，OK (skipped=2)；applied-bundle.json/log |

suite的跳过项及原文见 `bundle-summary.json`：`test_ledger_outline_requirements_not_ready`（M3 already detailed）、`test_repository_packages_verified`（Pi packages not installed here）。跳过不记PASS；没有将bundle中的fixture/fake CLI当live。纯文档修订不声称产品TDD，后续实现仍需逐场景红→绿及独立验证。

11个JSON fence规范化SHA-256为 **`8a39a8e980f4b3693e9ef237df194e4cd54d361dc369271735d8094b6acb37fe`**，与完整suite的受测片段一致。补齐验证叙述后同步最终CR到副本，只重算副本CR锁并复核fence摘要、probe、audit、validate_bundle、baseline verify，以及真实工作树原锁/validate/diff；逐命令退出码及最终摘要见 `final-checks.json`，命令索引为 `commands.json`。只变更验证叙述/来源事实时不重复运行已通过且输入未变的完整suite；最终文档不作为产品通过证据。下一步为全新会话第4轮修复diff审查。

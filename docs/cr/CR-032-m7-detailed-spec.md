# CR-032 · M7 跨天稳定性、性能、交付真实性与维护规格细化

ID：CR-032
状态：APPROVED r2（2026-12-17，CTO 依 CR-003 D1；OQ-M7-1、OQ-M7-2、OQ-M7-3 除外，仍待所有者决定；r1 已于 2026-11-21/22 批准）；尚未应用：M7-T01 领取时（M6-T04 之后）按当时的 main 与已应用的 M4–M6 规格重新核对后应用并 relock，所有者对 OQ-M7-1..3 的决定在应用之前
批准人：r2：CTO 依 CR-003 D1 批准（2026-12-17）。独立的非 Claude 差异审查共三轮（都是新的 Codex 会话）：第 1 轮 FAIL，修正 1；第 2 轮 FAIL，修正 2；第 3 轮（修正 2 的差异）PASS，无任何发现；审查记录 `reports/reviews/M7-T01-CR-032-r2.md`。OQ-M7-1、OQ-M7-2、OQ-M7-3 由所有者决定，不在 CTO 的批准之内。r1：CTO 依 CR-003 D1 预授权批准（2026-11-22；批准提交 `4f5a7c56` 的日期为 2026-11-21，两个日期都保留）：设计审查第 1 轮（Grok）FAIL，第 2 轮（Claude，修正差异）PASS，其两条 medium 与四条 low 由第 3 稿修正并经 CTO 核对（审查收敛规则，所有者 2026-11-21）；D1–D9 已采纳。批准不是应用：本 CR 在 M7-T01 领取时（M6-T04 之后）按当时的 main 与已应用的 M4–M6 规格重新核对后应用并 relock
日期：2026-11-22（第 3 稿；按第 2 轮修复 diff 审查与 CTO 决定修订）；r2 增量：2026-12-17
输入基线：`303a81a03899f0baf1889f1ece3516f419148db8`（第 2 稿；受锁基线仍为 `8d9ae599d30982fd431b950dec229786cdc15379` 的 revision 22），分支 `prep/M7-T01-spec`。以上是 r1 的输入（历史）。r2 输入基线：main `8fff6bc71`（锁 revision 44，31 个受锁文件；70 项需求、51 项 detailed、246 条 AC、73 个任务），加上已批准、尚未应用的 CR-030 r2（`prep/M5-T01-spec-r2` 的 `55f7aad8`）与 CR-031 r2（`prep/M6-T01-spec-r2` 的 `53838ae4`；OQ-M6-1 仍待所有者）；本文的“CR-030 r2”“CR-031 r2”都指这两个提交。r1 副本由 `4f5a7c56` 逐字节带入（提交 `9d3975a5`），分支 `prep/M7-T01-spec-r2`
适用任务：M7-T01 的规格准备；正式应用仍依赖 M6-T04，未领取或推进全局任务

本次只提交本文件。下文把 REQ-067、068、070 各细化为 4 条、REQ-069 细化为 5 条，共 17 条可判定 AC（r1 为各 4 条，共 16 条）；保留原有四条 AC/TEST ID 与原范围，`required_release=true`、`release_class=required`、`release_targets=["v1"]`、P1 和 summary 不变。实际工作树的需求、场景、任务图、检查计划和基线锁均不改。提案仅在临时副本应用并机械验证，产品/性能/soak/升级结果全部 NOT_RUN，不能用包自测代替验收。

## r2 修订（2026-12-17）

r2 是 r1 之上的增量。它不缩小范围，不降低门禁，不改 CONTRACT，D1–D9、C1 与 CR-001 照旧；除本节和各处标有“r2”的位置之外，规范文字与 r1 相同。输入是主会话的刷新清单 `.hoh-dev/m7-planning/cr032-refresh/refresh.md`（下称“刷新”，sha256 `4240d608…`）与 CTO 裁定 `.hoh-dev/m7-planning/cr032-r2-decisions.md`（下称“裁定”）；二者不同之处以裁定为准。每一条先对照 main `8fff6bc71` 或所引的分支核实，再写入；清单与实际不符的写明并改写。

结果：M7 四项需求 17 条 AC、17 个 TEST，新增的只有 AC-069-05/TEST-069-05；这个编号在 main、CR-030 r2 与 CR-031 r2 中都没有被使用。M7 仍是 r1 批准的六个任务，ID 不变；M7-T02 有 5 条 AC，其余三个实现任务各 4 条。应用后的总数：在 main 加 CR-030 r2 与 CR-031 r2（301 条 AC、66 项 detailed、84 个任务）之上为 314 条 AC、70 项 detailed、86 个任务；只按 main（246、51、73）计算则为 259、55、75。

| 刷新项 | 改了什么 | CR 位置 | 核实依据 |
|---|---|---|---|
| CR032RF-001 | A1–A7 与 K1–K6 按已落地的 M4 和两份已批准的前序 CR 重写；逐 AC 闭包表改写为具体的任务 ID；M7-T04 在同一最终候选上收取所有拆分行，两项期中例外只作历史 | “r2 重核：A1–A7 的现状”；移交表；能力前提表与闭包表；M7-T04 | CR-030 r2 的任务表与 M5-T04；CR-031 r2 第 7、8 节；`contracts/development-tasks.json` |
| CR032RF-002 | 发布审计只读一个持久的 (C,V)；两份独立报告的读取快照、traceability 最后运行、成员清单的次序与摘要、历史与全局 INVALID | 共同约定 9；REQ-069；M7-T02、M7-T04 | CR-030 r2 共同约定 7；CR-031 r2 第 2a 节；`scripts/product/independent.sh`、`traceability.sh` 的 argv 仍为 v0.1 |
| CR032RF-003 | 封存的磁盘采样、未了结的收取与账本规则 U1–U12 贯穿两个驱动与两道门禁；丢失的结果没有重跑资格 | 共同约定 10 与 U 表；AC-067-04、AC-069-01、-04、AC-070-03 | CR-030 r2 共同约定 11；DC-CR030-UNKNOWN；main 上 `tools/run_check.py` 尚无账本与 `disk_space` |
| CR032RF-004 | 最终提交 F 即使 tree 相同也以新的 C'、V' 完整重验；绑定实际父提交、核验 checkout 的生命周期、releases 与 run.result；依赖封存的断言移到记录存在之后 | 共同约定 11；AC-067-01、AC-069-03；M7-T04 | `tools/run_check.py` 在命令返回之后才写 `finished_at` 与 `execution.json`；CR-031 r2 的 C26、C27 与 REQ-065 |
| CR032RF-005 | VM 设施复用 M5-T08；双平台 tui-pty 的驱动、交集与声明的证据在 M7-T04 之前由 M7-T02 交付；D10 全文并入 M7-T04；两个平台的 B 与 A→B→A 在最终候选上重新核对 | 共同约定 12；M7-T02、M7-T04 | main 的 M7-T04 `done_when`（r1 的替换对象会丢掉 D10）；`scripts/product/tui-pty.sh` 只读当前平台的 manifest，仓库里只有 26.04 的一份 |
| CR032RF-006 | TEST-047-03 的正向升级与 D9 的拒绝矩阵都保留；没有找到同时满足两者、又已经是既定交互的授权路径，标为 OPEN - owner decision OQ-M7-3，旁边写出建议的写法（PROPOSED, pending owner）；共同的 deployment 预算列全所有场景 | “升级路径与维护边界”；REQ-070；M7-T06；共同约定 8；OQ-M7-3 | 该节的逐项证据 |
| CR032RF-007 | 性能按已落地的五阶段 integration、一次共用测量、逐组统计与 SSD 证明改写；上游先登记五项发布义务，阶段预算先实测 | 共同约定 4；REQ-068；M7-T05；OQ-M7-1 | `scripts/product/m4measure/derive.py` 的 `REQUIRED` 仍有五项 `release: None`；`phases.py` 的阶段上限；CR-042；docs/19 |
| CR032RF-008 | 吸收表增加九条 docs/24 教训，各有承接任务；交付的二进制、manifest、资产、声明与 SBOM 对照真实的 build 归档，在干净来宾中核对，命令与文档一致 | docs/24 经验吸收的 r2 表；AC-069-02、AC-070-01、-04 | docs/24 各节；CR-030 r2 吸收表的 CR-032 列 |
| CR032RF-009 | 独立期望值与真实显示的断言进入 AC、审计与 M7-T04；占用、用量、费用、模型、历史、活动与时间分开 | “独立期望值与显示断言”；四项需求的 AC 与 TEST；AC-069-05 | DC-CTXUSE 第 2、3 部分；IAUD 审计的裁定；CR-031 r2 第 9 节；`crates/hoh-agents/src/public_stream.rs`、`verification/activity_view.rs` |
| CR032RF-010 | soak 绑定真实的原生身份、被接受的 join、分布与外部连续性；M7-T03 的运行与 M7-T04 的最终收取分开，各占一个受保护的窗口 | 共同约定 2、3、13；REQ-067；M7-T03、M7-T04；OQ-M7-2 | `persistence/closing.rs`、`persistence/join.rs`；ADR-045、CR-061；`tools/preflight.py` 的 `SNAPSHOT_SCOPE` 不含 soak |
| CR032RF-011 | 门禁的调用改为 `python3 tools/release_gate.py --manifest <path>`，profile=v1 写在清单里；14 项检查、全部产物、started 语义、检查与 diff 的来源、独立会话、降级边界逐项保留 | 共同约定 14；AC-069-04；M7-T04 的标题与 done_when | `tools/release_gate.py` 的参数只有 `--manifest`；`contracts/release.schema.json`；CR-038、CR-060；`contracts/release-policy.json` |
| 应改 1 | 两条没有定级的后续项收口：断网子场景的外层窗口≤120s、超出即失败；“先测五阶段成本”从 TEST-068-01、-02 的步骤移到 M7-T05 的 done_when。CR032-OBS-01 已由 `fa56c1822` 修复，FLAKE-58 是另一处竞争。low 清理在最终冻结之前 | 共同约定 2；AC-067-03；TEST-068-01、-02；M7-T05；审查记录 | `tests/bundle/test_tools.py` 的两处注释 |
| 应改 2 | 每次就绪检查记录实测值，取代盘点的预测 | 共同约定 13 | 刷新 §6 |
| 应改 3 | 遗留项与独立审计的回归清单，分列发现、复现、修复、合并与验收 | “遗留清单与独立审计的回归清单” | 刷新 §5；main 的提交记录 |
| CR032R2-R-100（修正 1） | 共同上游修复之后，各分支在写租约下 merge 主线（新提交，第一父为原分支头，历史保留，不 rebase、不 force push），再重新冻结与完整重验；单一阻断、一次授权改动与其他分支的暂停保留；外部有权者以 rebase 方式合并 PR 之后对 F 的重新绑定仍是另一个用例 | L2；AC-070-01、TEST-070-01；REQ-070 的 r2 决定；M7-T06 | CR-031 r2 的 REQ-065 行为与 AC-065-03、-05，RF-009 的补充说明，C8、C23、C26；docs/24 §2.25 |
| CR032R2-R-101（修正 1） | 写明 ADR-042 已记录的事实（测量的构建不带 `HOH_BUILD_COMMIT`，摘要与归档不同）；正式测量之前先统一构建输入，身份链 A=B=M=P 成立才可测量；没有默认回退，链不能成立即 BLOCKED，放宽由所有者决定 | 共同约定 4；L7；AC-068-01、-069-01 与其场景；REQ-068 的行为与失败模式；M7-T05 | `docs/adr/ADR-042.md` 503–522、2644–2645 行；`scripts/product/build.sh`、`build-commit.sh`、`bundle.sh`；`m4measure/fixture/build.py` 38–47 行、`release.py` 77–107 行、`backfill.py` 615 行、`measure.py` 96–98 行 |
| CR032R2-R-102（修正 1） | 核对分两个阶段：独立会话在交报告之前核对原始事实、期望表与断言清单；V 的正式 traceability 封存之后由 M7-T04 比较真实导出、封存记录与门禁输出；可选的封存后核对另作一份记录 | 共同约定 9；“独立期望值与显示断言”；TEST-069-01；M7-T04 | CR-030 r2 共同约定 7；`scripts/product/independent.py` 86–90 行 |
| CR032R2-R-103（修正 1） | 十一个 started 用例写明状态与原因，进入两条 AC 与两个场景，各为必需单元格；两项时长都核对；不改门禁 | 共同约定 14 的用例表；AC-069-01、-04 与其场景 | `tools/release_gate.py` 90–95、156–158 行；`contracts/execution.schema.json`；CR-038；ADR-027 开头的更正；`verification/acceptance.rs` 的 `check_label`；用现有门禁与 traceability 对前九例各跑一次，结果一致 |
| CR032R2-R-104（修正 1） | 遗留清单重写：补 S2D3-RCA-003..006、FLAKE-79、FL79-R-102、FLAKE-80、FLAKE-62、CI-SPLIT，IORA-A-004 补任务与断言；每行有处置、提交主题、正式候选与任务 | “遗留清单与独立审计的回归清单” | main 的提交记录；`m4-low-backlog-lead.md`；PR #294 在修正期间合并，FLAKE-80 一行按合并后的状态写 |
| CR032R2-R-105（修正 1） | 三种发布历史分开：没有结论后的重验、未解决的 FAIL 仍阻断、返工的新候选通过；三次读取各有水位；被测的 HoH 与隔离项目的发布夹具分开 | AC-069-05、TEST-069-05 | CR-030 r2 共同约定 7 的“历史不能洗白”与 TEST-056-02 |
| CR032R2-R-106（修正 1） | 测得的 0 按完整的 `refused_unused` 条件写，另列四种反例；远程压缩只写统计边界 | “独立期望值与显示断言”第 2 类；遗留清单 | ADR-037 咨询用量第 3–6 条 |
| CR032R2-R-107（修正 1） | REQ-065 的检查归属改正（065-02 在 recovery）；Web 慢客户端限值归 TEST-059-04；写明 29 行只指 M6-T04 | 移交表 H02、H05；REQ-068 行为；M7-T04 | CR-031 r2 的场景 JSON 与 REQ 对照表；用脚本数得 29、42、59 |
| CR032R2-R-108（修正 1） | v1 的限定只用于最终完成的判定；v0.1 正对照用自己的清单；拒绝时没有 `release_status` | AC-069-04、TEST-069-04；REQ-069 行为；共同约定 14 | `contracts/release-policy.json` 的两个 profile；`tools/release_gate.py` 307–320 行 |
| CR032R2-R-109（修正 1） | 改正对 traceability 检查的描述；拆分保留 | “与刷新不同的写法”第 2 条；REQ-069 决定 | `scripts/product/traceability.py` 541–552 行 |
| CR032R2-R-110（修正 1） | M4 为 12 个任务，十一个不含 M4-T01；门禁旧命令有两种字符串 | A1；“与刷新不同的写法”第 3 条；应用步骤第 3 步 | `contracts/development-tasks.json`；对 `profile v1` 的检索 |
| OQ-M7-3（修正 1） | PROPOSED 的 (1)、(2) 经 lead 确认，补 (3) schema 迁移与 (4) 在线备份；仍待所有者决定 | “升级路径与维护边界”；REQ-070 的 OPEN 行为；所有者决定行 | CR-030 r2 的 AC-063-01、-04；`persistence/mod.rs` 的 `migrate` |
| CR032R2-R-200（修正 2） | COMMON-TERMGROUP 一行写明承接者：M4 的 QA 前 low 与抖动修复包先写失败测试确认，再按它自己另行批准的 CR 修复；M7-T04 在最终冻结之前核对已收口，仍未收口即 BLOCKED，交 CTO；本 CR 不授权修改 `tools/common.py` | 遗留清单的 COMMON-TERMGROUP 行 | main `196e88d26` 的 `tools/common.py` 49–61 行与 `contracts/baseline-lock.json`；`m4-low-backlog-lead.md`；`dc-flake68.md` 的 S1 与 Amendment 1（A3） |
| CR032R2-R-201（修正 2） | FLAKE-81、84 一行补上分支上的诊断提交，分开写失败测试、诊断与未证实的触发原因；清单的时间重读为 2026-12-17T07:29Z，FLAKE-80 一行的状态随包 B 的自测更新 | 遗留清单的首段、FLAKE-80 行与 FLAKE-81、84 行 | `task/M4-flakefix-b` 的提交记录；包 B 的交付报告 `.hoh-dev/flakefix-b/claude-final.txt`；PR 与分支的当时状态 |
| CR032R2-R-202（修正 2） | S2D3-RCA-005 的边界按 main 的实现写明：取消之前已提交的部分中最大的 `received_offset`，只对严格小于它的帧要求对应部分；加等值一例；反方向的核对保留；写明兄弟职位今天还没有这个边界 | 遗留清单的 S2D3-RCA-005 行 | main `196e88d26` 的 `public_streams_live/driver.rs` 1340–1359、2332–2347 行，`judge.rs` 603–674 行；ADR-045 第 204 行 |
| CR032R2-R-203（修正 2） | FLAKE-62 一行把两个检查分开：存储形状与逐部分长度的证据来自 integration 的 `m4t05_s5b`，tui-pty 只收界面观察 | 遗留清单的 FLAKE-62 行 | main `196e88d26` 的 `m4t05_s5b.rs`；`cargo-tests.sh` 15、71 行；`tui-pty.sh` 23、31 行 |
| 备注 | D7 的实施次序不变；期中诊断与较早里程碑的运行不给最终资格；CI 的 bundle 时限与 kit 的 manifest 各有用途，不并入 14 项检查；缺省交付仍是本地产品归档；不假设发布、付费服务或网络许可 | 各处 | 裁定 Notes |

**与刷新不同的写法。**

1. 刷新写作时（main `841d1cdb2`）CR-065 与 IORACLE 第 1 部分还不在 main；现在已合并（`626cc3c7`、`39f0797d`），本稿按已合并写。CR-064 与 CR-066（历史绑定与迁移 007，`task/M4-ctxhist`）和上下文占用的修复（P1，`task/M4-ctxuse`）仍只在分支上。
2. 刷新建议把交付事实在真实界面上的比较加进 AC-069-01。TEST-069-01 在 traceability 的 Python 自测中核对交付报告；该检查另外只为 TEST-032-01 运行一步 Rust 产品导出，没有浏览器设施。本稿把界面部分写成 AC-069-05，复用 web-e2e 的真实浏览器设施，另有真实 PTY；AC-069-01 只比较导出的报告与原始记录。这是加严，没有减少 AC-069-01 的内容；第 1 轮审查同意保留这一拆分。
3. 门禁命令的旧写法除刷新所列的 docs/08、goal.md 外，还在 docs/23 与 README.md 中，而且是两种字符串：docs/08 第 31 行、goal.md 第 26 行、docs/23 第 7 行为 `release_gate --profile v1`，README.md 第 16 行为 `release_gate.py --profile v1`（含 `.py`）。应用步骤分别列出。
4. 性能测量的二进制与 build 归档中的二进制是两次构建。ADR-042 已记录两者的 sha256 今天不相等：测量的构建不带 `HOH_BUILD_COMMIT`，报告的 commit 是 `unknown`。本稿要求共同约定 4 的身份链 A=B=M=P：M7-T05 在任何正式测量之前先交付经审查的构建输入统一；链不能成立就是 BLOCKED，没有默认的回退。刷新只写“关联”。

## 背景、已定事项与授权边界

M7-T02 原跨 REQ-068/069/070 三项，超过每实现任务两项上限；M7-T03 承担 soak，M7-T04 是全范围 verify。本稿保留这些 ID，新增 M7-T05（性能）与 M7-T06（维护）；每条 AC 只归一个实现任务。spec/verify 按原规则覆盖多需求，不受实现任务的两项/八条限制，verify 不写 acceptance，也不重复认领 check。

依据包括 CONTRACT（含 CR-001）、goal、CLAUDE、docs/02、06、07 §6–8、09、10、19、21、24，当前 requirements/scenarios/tasks/check-plan/release-policy，以及 ADR-004/009/010（独立验收、备份与真实生产验收）、ADR-019/020/021（恢复、退避与客户端生命周期）、ADR-023（安装版本）、ADR-027/028/029（候选、证据、验证汇合）、ADR-030（兼容与fallback）和 CR-029（原生会话独立）。这些来源是约束，当前代码/脚本只是现状证据。

所有者已定事项不再提问：Rust 模块化单体/native agents/单写者；Shell 面只有 hoh、hoh -p、attach、web、doctor；不加外层无限继续循环；只有用户批准产品规格（CR-026 O1），无人值守只采用已授权配置默认（O2）；未提交用户改动不覆盖（O3）；用户规格 Markdown/index 单一事实源（O4）；Skill 不装进原生用户目录（O5）；任何规格修订使全部旧验收失效（O6）。本项目 CTO 的细化 CR 预授权不等于产品可代用户批准规格。额度耗尽等重置、不自动fallback沿所有者 2026-11-16 决定；2026-11-21 审查轮数与low清理包沿 CLAUDE/docs/19，M5负责落入产品，M7不放宽门禁或擅自重定义轮数。

M4 CR-028 的已绑定性能/资源/输入/终端决定继续生效；150MiB/100ms/500ms、72h/20轮、critical/high为零、独立QA/Review、70需求/14检查、三插件降级的唯一例外全部保留。未发现必须改变 CONTRACT 才能细化的事项；如应用时出现此冲突，相关项 BLOCKED，由 CTO 提交正式范围/架构问题，不把假设变成授权。

## 前序规格假设台账与应用重核

r2：本节的第一张表与其后的快照是 r1 的记录，现状以“r2 重核：A1–A7 的现状”为准。

批准不代表应用，实现任务标题也不代表能力已交付。下表记录**尚未应用的能力前提，M7-T01 应用时按最终 main 复核**；D1–D7 与 C1 的决定已采纳，不属于待回答问题；可通过修订本稿及其任务边界调整，不可在测试时放松阈值。引用的前序任务 ID 若改变，先按能力重新映射，再验证闭包。

| ID | 来源/当前状态 | 假设及影响 | 应用时的核对与不成立的处置 |
|---|---|---|---|
| A1 | CR-028，APPROVED、未应用，精确输入见下 | M4-T03/T10 提供 integration 五阶段/排他/私有manager/百万库与原始样本；M4-T07 完整终端矩阵；M4-T04 对这些任务收口。影响全部068与067观察 | 核对实际runner、环境字段/工件及各阶段预算；M7不得复制第二套测量器。不存在则前序补齐，M7性能BLOCKED |
| A2 | CR-028 §5.1、REQ-015矩阵 | 同一参考profile才可正式integration PASS；M7补本地SSD证明；M6准备24.04，M7-T04一次最终tui-pty收两平台/完整宽度交集 | 核对实际硬件/限制和平台manifest，rotational不能证明后端；证据或预算不足交D3/CTO，不改参考值来通过 |
| A3 | prep/M5-T01-spec 的 CR-030 DRAFT第2稿提交8cd48eab（精确绑定见下）；未批准/未应用 | M5-T05/REQ-063备份迁移，T06/REQ-044恢复与STEER，T02/REQ-055回归，T07/REQ-056发布门禁，T08/REQ-057目标项目fresh-VM验证；T03/T09/T10插件安装/集成或合规降级，T03独占三底座provider_content_filter诊断映射。影响067/069/070 | 当前草案的接口是open假设。应用时按最终CR重核逐AC、owner与产物格式；M5-T04须覆盖全部8个实现owner。M5目标项目Web验证不等于M6 HoH Web GUI；缺能力先阻塞相关任务 |
| A4 | CR-026 应用时的更正、docs/24 §2.3/2.7 | CR-030 AC-055-04/M5-T02负责两轮设计修正和审查轮数；AC-044-04/05/M5-T06固定code_target={git_commit,tree_sha256,candidate_id或null}；067恢复不得继续旧身份，069导出真实审查历史 | 逐项核对M5的AC或明确不吸收理由；M7不默认为已完成，不擅改REQ-017/021/044/055/056。未落实且影响当前验证时交CTO补前序CR |
| A5 | prep/M6-T01-spec 的 CR-031 DRAFT，第2稿39386bf0；第3稿ce5260a9及已采纳C25/C26列入应用重核（精确绑定见下）；未批准/未应用 | M6-T02提供Web外壳/资产；M6-T05负责重连/重新授权/多客户端；M6-T06负责Git交付与合并提交身份；M6-T03负责Ubuntu 24.04/26.04全新VM、安装/文档和资产一致性；M6-T04依赖T02/T03/T05/T06收全 | 069-02与070-01..04共用M7-T01应用时检查计划中的deployment.timeout_seconds，按共同约定8先测全部成本；任何调整只按CR-031 C12先实测再由CTO决定，M7不自行调整，不删AC；现deployment.sh只强制test_005_06，新增测试的NO_TESTS责任见T02/T06。C1按所有者2026-11-22批准：静态外壳无需token、Host/Origin仍校验、每个/v1请求均需token，token不进服务日志或Referer；不再列为待批准。缺能力由M6补齐，按最终CR复核闭包 |
| A6 | M3 CR-026规格已应用；实现任务尚需完成 | M3-T02/03/07/09提供spec identity/资源版本/追踪/运行中输入；M3-T05完成是M4入口 | 依最终主分支核对实现与已批准字段；本文不把M3规格提交当可用于旧版本升级的产品release |
| A7 | CR-017/ADR-027现有移交 | M7-T02切三个检查的profile为v1；M7-T03交付soak，发布前全量运行 | 检查已应用前序计划的argv/产物；保留其他新增产物，不用本基线的整份check-plan覆盖前序变更；确认D7的实施诊断与最终验收顺序 |

M4来源：`prep/M4-T01-spec` 的提交 `dde5109f43a2081b5d5e5c507b91a14b12c62143`，CR-028 字节sha256=`e442f111eb14227ba2fc5496dafe812e8eca1ee070b3ee7208f9c3ca560e1800`。本稿改用已提交的CR-030第2稿 `8cd48eab4646bf46dfa6f399dca35aca4cbf7ea8`，字节sha256=`7b99e45375276d0b8fe33a945a2d4b5a22e77b5eee4d75c433cb1cb44b12463d`；其REQ-051 behavior明确由M5-T03交付Codex/Claude/Pi共用的provider_content_filter诊断映射，M7只消费。第2稿所用CR-030第1稿未提交快照保留在历史证据，不再作为分类归属的当前依据。

CR-031第2稿输入就是提交 `39386bf0a04ee1d35e95a3b71b7c8b664996d97e` 的文件，字节sha256=`008349e656768c6e7a12ade4f4afdc858f9c7ca633e48cfd5d354a2603d677d1`；第2稿所写“HEAD 05b2ef6c上的未提交修订”已更正。另读取第3稿 `ce5260a926277de03f3d7009345660b4281f8f21`，sha256=`7071caf96840ae20b0e6d338d50498e061ac31ec5e33c84590d0ce1795d3bfd6`。A5应用重核须包括C25的403 details.reason与C26的项目外核验checkout/独立对象库根/source_path仍为导出对象；该稿正文尚写待定，CTO决策记录已于2026-11-22采纳，附第3轮设计审查条件，不把它当成已批准/已应用。当前任务图探针仍以第2稿为主，并核对第3稿相同的M6 owner/依赖；接口按最终获批稿重核。

上述固定快照保存在 `/home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d3/` 的 `CR-028-input.md`、`CR-030-input.md`、`CR-031-input.md`、`CR-031-draft3-input.md`，摘要与提交见 `source-bindings.json`。CR-031 C12继续有效：M7采用M7-T01应用时计划中的deployment timeout；任何变更须先测量，再交CTO按C12决定并绑定新计划/候选，不能由M7自行覆盖。所有前序能力假设的责任人为CTO；已有范围约束，具体实现/接口待核；批准或提交不等于生产能力已交付。

### r2 重核：A1–A7 的现状（以此表为准）

上面的表与快照是 r1 写作时的状态，保留为历史。下表在 main `8fff6bc71` 与两份已批准的前序 CR 上重核。M7-T01 领取时再对已应用的结果核对一次；CR-031 r2 以后的任何改动都要求重查引用它的各项。

| ID | 现状 | M7 的消费与应用时的核对 |
|---|---|---|
| A1 | CR-028 已应用。M4 共 12 个任务，除规格任务 M4-T01 外的十一个是：T09（归属与公开流）、T03（查询与 SSE）、T02（界面）、T05（公开块）、T06（时间线与状态行）、T07（终端）、T08（无障碍）、T10（性能与百万事件）、T11（live）、T12（小屏验收）、T04（收口） | 五阶段为 debug_integration、release_build、fixture_verify、backfill、measure（CR-042），正式测量只经 `m4measure exclusive`。`derive.py` 的 `REQUIRED` 仍有五项没有发布测量：TEST-012-01、TEST-015-03、TEST-015-05、TEST-064-01、TEST-064-02；它们由 M4 的原 owner 交付并经 M4-T04 验收，未交付时 M7-T05 为 BLOCKED，不由 M7 补写 |
| A2 | D10 的终端矩阵在 26.04 上有 manifest（`tests/fixtures/tui-matrix/ubuntu-26.04-x86_64.json`），24.04 没有；`tui-pty.sh` 只取当前平台 | 双平台的驱动由 M7-T02 写（共同约定 12）。SSD 证明仍缺：来宾内只见 `QEMU HARDDISK`、ROTA=1，既不能证明也不能否定宿主介质（OQ-M7-1） |
| A3 | CR-030 r2 已批准、未应用：九个实现任务 M5-T02、T03、T05–T11 | T02 交付封存与账本，T03 交付过滤分类，T05 备份恢复与维护，T06 恢复与 STEER 的承接，T07 两道发布门禁与 scope，T08 全新 VM 设施，T09、T10 插件，T11 的 AC-029-04。M5-T04 把 AC-057-05、AC-056-06 记为 NOT_RUN，只作历史 |
| A4 | AC-055-04（审查系列）与 AC-044-04、-05（writer 的 STEER 承接）已写入 CR-030 r2 | M7 不重新分配；恢复后继续旧身份、跨分支的承接都按 AC-044-04、-05 拒绝 |
| A5 | CR-031 r2 已批准、未应用（OQ-M6-1 除外）：六个实现任务 M6-T02、T07、T05、T08、T06、T03，M6-T04 收 29 行 | “CR-030 r2 的 M6-T03”在合并重验一项上对应 M6-T06，AC-057-05 归 M6-T02。C26、C27 的核验 checkout、C29 的 403、C31 的预算照用。OQ-M6-1 未决定前，M7 沿用拒绝转发批准的现状 |
| A6 | M3 已完成。D4 的旧版本须是真实交付、可安装的包 | 旧规格提交、002 夹具与 TEST-047-03 的合成 v2 都不算旧产品；第一个带 Web 的 vA 由 M6-T02 记录构建来源 |
| A7 | 三个检查的 argv 仍为 v0.1：`independent.sh qa v0.1`、`independent.sh reviewer v0.1`、`traceability.sh v0.1` | M7-T02 只改这三个 profile 参数，保留角色参数、mode、timeout 与产物；integration 的三件测量产物与 traceability 的四件 trace-export 都保留 |

### 前序移交的承接（r2，CR032RF-001..005）

| 编号与来源 | M7 怎样承接 | 落点 |
|---|---|---|
| H01 最终验收的唯一性 | M7-T04 是最终候选的唯一收取；M7-T02 的诊断与 M7-T03 的运行都不给最终资格 | 共同约定 7、9；M7-T04 |
| H02 拆分行与例外 | 同一最终候选上同时收取 057-01..05、056-01..06、029-01..04（15 行）与 CR-031 r2 的 M6-T04 的 29 行；29 只指 M6-T04。两组重叠 056-06 与 057-05，去重为 42 行，加本 CR 的 17 行共 59 条 AC；不再按行过滤 | M7-T04 |
| H03 目标项目的四条 | 057-01、-03 走 deployment，057-02 走 tui-pty，057-04 走 integration，每个平台、故障名与正例各有自己的行与原始路径 | M7-T04 |
| H04 HoH 自己的浏览器（057-05） | 每个平台上，从未安装过的 B 与 A→B→A 的升级回滚互相隔离；逐次核对网络资产与已安装 CLI 的版本和摘要，各有三个不同的 key，每个恰有一次被接受的命令；六个命名的反例照旧 | 共同约定 12；M7-T04 |
| H05 发布拆分与合并重验 | 056-01..04 与 056-06 在 integration，056-05 在 recovery；REQ-065 的 065-02 在 recovery，065-01、-03、-04、-05 在 integration；父提交过期的 CI 被拒 | 共同约定 11；AC-069-03 |
| H06 核验 checkout | 登记、持有、跨清扫与重启的保留、按身份删除照 C26、C27；本文不把它记作 V | AC-069-03 |
| H07 全新 VM 设施 | 使用 M5-T08 的镜像、来宾生命周期与浏览器、PTY、service 驱动；缺口补进该设施 | 共同约定 12 |
| H08 D10 | main 上 M7-T04 的 D10 条款原文并入 | M7-T04 |
| H09 共同预算 | 工作≤3000 s、收尾 600 s，含下面共同约定 8 的全部场景；超出交 CTO 重规划 | 共同约定 8 |
| H10 scope 的选择 | 由持久的生产者决定，缺失即 incremental；不从目录推断，不改冻结的 argv | 共同约定 9 |
| H11 次序与提交 | traceability 最后；提交时以 CAS 复核身份、清单、产物、账本与 Issue | 共同约定 9 |
| H12 历史与全局否决 | 增量与各 V 分列；任何 scope 的完整性 INVALID 否决 C | 共同约定 9；AC-069-03 |
| H13 磁盘与收取 | `disk_space`、LOW_SPACE、`seal_deferred` 与未了结的收取 | 共同约定 10 |
| H14 必需单元格 | 场景步骤列出全部子例与矩阵格；少一格即该 TEST 的 FAIL 覆盖行与非零退出，以删除一格为反例 | 共同约定 13 |
| H15 恢复与快照 | 审查系列与验证轮次分开；恢复不覆盖仍在的账本；新 epoch 重新核对授权与承接 | AC-067-03、AC-070-03 |
| H16 过滤分类的 owner | M5-T03 独占，M7-T03 只观察（D5） | AC-067-03 |

### CR-030 DRAFT 的具体承接（不提前批准）

r2：CR-030 r2 已批准；下表的各行仍成立，另按上面的移交表与共同约定 9–12 承接 r2 增加的内容（五条 AC-044、五条 AC-051、六条 AC-056、五条 AC-057、四条 AC-063）。

| M5提案 | M7消费与未定边界 |
|---|---|
| AC-044-02/03：operation恢复、活动工作/唤醒/next_action；AC-044-04/05：code_target和UNKNOWN_EFFECT | AC-067-03/04按真实状态恢复；AC-069-03保留旧身份历史；不从恢复摘要认定完成，不重绑旧STEER |
| AC-051-02/03：活动组合锁与原子更新；051-04：failure_class=provider_content_filter | AC-070-02沿旧插件锁；067-03只在soak中观察并核对M5-T03产出的三底座原生Attempt分类，不交付或改写共用映射，不新增枚举或自动耗尽过滤重试；若最终M5缺原生覆盖，按A3先由CTO安排前序补充CR，相关M7验证BLOCKED，不把分类写责任转给M7 |
| AC-055-02/03/04/05：影响闭包、候选外缓存/证据隔离、审查系列、Flaky新候选 | 067负例与069审计保留首失败；采用现有系列/栅栏，不以新提交重置审查计数；所有check子环境按M5隔离 |
| AC-056-01..05/M5-T07：fixture判定器与Runtime最终全范围验证分离、原子manifest/run.result | 069测试可证明判定器且实际未齐时报告未完成；真正70需求/14检查由M7-T04收取。它提供发布后置义务，不能自动证明D7的前序traceability已通过 |
| AC-057-01/03/04、063-01..04：fresh VM目标项目、备份/迁移/拒读/维护边界 | 070复用相同一致性备份与恢复规则，HoH自身安装包/两平台由M6补齐；不固化未来migration编号或旧产品commit |

## docs/24 经验吸收

| 条目 | M7处理 | AC/归属 |
|---|---|---|
| §2.4 provider内容过滤截断 | 显式诊断原始原因，不当能力不足、不假成功、不改变额度等待决定；诊断工件字段不扩协议枚举；D5已由CTO于2026-11-22采纳 | AC-067-03；复用CR-030 AC-051-04/T03的failure_class，重核A3；不再另造原因名或双重写者 |
| §5 打包猜路径混入旧二进制 | 构建工具输出路径+源码/输入/产物哈希链，真实build包正例、旧binary与资源错配负例 | AC-069-02；沿现有release-exe.sh/bundle.sh，不回退猜路径 |
| §1.2/§2.6 恢复与资源归属（跨阶段复核） | 心跳/恢复记录有在途工作与下一步；故障与清理只按登记身份，备份保全 | AC-067-03/04、070-03/04；产品恢复点结构由M5 REQ-044提供 |
| §2.3/§2.7 CR-026移交的部分覆盖 | 不重新分配需求；显式前提A4，M7轮次审计读取前序真实版本/审查历史 | AC-067-02、069-01/03/04；本次DRAFT映射为055-04/T02、044-04/05/T06，正式应用仍需逐项重核 |
| §3.3/§4 记忆与压缩 | 不用摘要作验收事实；插件能力由M5实现/降级，M7只验证事实链 | AC-067-02、069-01；不新增第二全局账本 |
| §5 低空间、信号/嵌套证据与规格影响闭包 | 沿M4/M5容量与隔离；soak子检查去掉外层HOH_CHECK_*证据身份后再建立自身身份，外层仅收引用；应用规格时对受影响代码/测试跑完整Rust回归 | AC-067-03/04、069-01/03；正式应用清单点名cargo全套 |

r2 增加的九条（CR032RF-008），都由 CR-030 r2 的吸收表指给 CR-032：2.10、2.25、6.2、6.7 各有一行，其余五条是该表“CR-032：REQ-068、069、070”一行的第 5 节条目：

| 条目 | M7 处理 | 承接任务与落点 |
|---|---|---|
| L1 §2.10 说明文字泄漏进产品 | 已安装的包在没有开发检出、没有固定 home 的来宾中使用，逐条走安装说明与内嵌资源的引用；植入的工作站路径与只有开发者可见的链接都使检查失败；静态守卫保留 | M7-T02；AC-069-02 |
| L2 §2.25 共同的上游失效 | 两个分支受同一条被撤回的依赖影响：只登记一个共同阻断，由一次已授权的主线改动更新锁与兼容摘要，其他分支在此期间暂停改动该依赖；主线修复验证之后，各分支在写租约下把主线 merge 进来（新提交，第一父为原分支头，历史保留，不 rebase、不 force push），再各自重新冻结、完整重验并比较新旧回归。依据是 CR-031 r2 的 C8，以及它对 docs/24 中“rebase”一词的说明：只表示取得最新基线。外部有权者以 rebase 方式合并 PR 之后对最终提交 F 的重新绑定是另一个用例，见 AC-069-03（CR-031 r2 的 C23、C26）。单一 owner 的调度已在 CR-031 r2 的 REQ-065（TEST-065-03、-05），这里只消费 | M7-T06；AC-070-01 |
| L3 §5 量引擎自己的工作 | 同一逻辑页在两个规模下记录 SQLite VM 步数与全表扫描步数；返回行数相同而步数增长超出已审查界限的即失败。沿 `persistence/pages.rs` 已有的计量，在 debug 阶段取得 | M7-T05；AC-068-02 |
| L4 §5 写预算前先量可行性 | 阶段预算冻结之前，先在真实规模上量五个阶段，测量结果与预算一起审；加入 M7 负载后再量一次 | M7-T05 的 done_when |
| L5 §5 版本白名单过时 | 每次 live 之前按已装版本核对审查过的原生格式；doctor 与状态页直接显示“未验证”；未审查的漂移被拒，格式变化意味着新的绑定与新的运行 | M7-T06；AC-070-04 |
| L6 §5 查询的访问路径 | 基准每新增一条持久或分页读取，列出身份键、索引与上界，从第一个切片起带 EXPLAIN 与两个规模的断言；schema 变化另审 | M7-T05 |
| L7 §5 测量的二进制不是交付的二进制 | 被测 hoh 单独按交付形式构建（ADR-042 的 D-R2-1）。ADR-042 已记录它今天与归档内的二进制摘要不同；M7-T05 先统一构建输入，使共同约定 4 的身份链 A=B=M=P 成立，再做正式测量；同名重建不能代替归档 | M7-T05、M7-T02；AC-069-01 |
| L8 §6.2 重测试先实测 CI 耗时 | 每次加入重测试之前记录 CI 步骤与整项检查的增量、所属层级与决定；CI 的时限与产品检查的预算分开 | M7-T05、M7-T02 |
| L9 §6.7 按切片边界跑平台矩阵 | 长分支在切片边界跑目标平台；要求的宿主前提写明，隔离测试使用注入的宿主事实；测试放在被测源码摘要集合之外；最终 SHA 上重跑正式检查 | M7-T02 |

其余明确分配M3/M4/M5/M6的条目不在本CR重写AC：权限/角色分离由既有Runtime，界面由M4/Web由M6，备份/Flaky/插件由M5；上表列出M7会重新观察的交界。正式应用本CR后在docs/24相关条目追加“CR-032”，本次只交CR不改经验库。

## 共同测量、证据与实现约定（D1–D9 已采纳，来源见决策节）

1. **证据层次。** 下述check_id均已存在：soak=live；integration/deployment/traceability=product。模式由冻结计划决定，fault-injection/mock是子场景的明确标签，不篡改execution.mode。`test-result.status`只有PASS/FAIL/DEGRADED/SKIPPED；NOT_RUN/BLOCKED属于汇总/原因，不写非法枚举。测试名含相应test_NNN_MM，逐TEST输出和原始工件不共用一条空泛总结。
2. **soak持续性（D1/D2）。** 观察者每60s持久记录一次，正常间隔≤120s。故障前先登记kind/目标身份/触发条件/预期恢复/最大窗口，从kill触发到reconcile完成与host-ready各≤30s；外层受控host故障观察窗口≤120s，必须包含这两项30s证明且观察者持续记录，120s不是恢复时限的替代；缺口有注入开始/结束及外部观察佐证才可视为受控故障。未登记缺口、观察者丢失、无法证明的时间均不能补心跳；取消、未结束执行或候选漂移不能延长旧窗口。没有为了达到时间而暂停deadline/预算。预定kill/recovery是已标记受控故障，任何实际未处理崩溃或重复效果FAIL。20轮必须分布在整个窗口：有效执行窗口取本次soak的execution.json.started_at至finished_at，每个完全位于此窗口内的连续24h区间均至少一个计入上述≥20总数、唯一且可追溯的有效live iteration.accepted（按半开区间[t,t+86400s)及原始时间戳判定），不足不靠重复记录补数。以总数≥20但开头集中完成后空转的审计副本作为分布负例，仍须拒绝；这是已采纳D1，不改变最低20。额度等待仍按既定重置时刻、不切fallback；若超过24h而形成无有效轮次的完整区间，本次soak窗口不满足，保留失败后重新跑完整窗口，不能延长/暂停原窗口来豁免分布条件。 r2：断网子场景在注入前登记时长、端点与预期的恢复证据，外层观察窗口同样≤120s，超出即失败；两项30s只用于host故障。
3. **soak故障记录。** 真实网络临时中断、host SIGKILL、重投与客户端断开在隔离项目执行。503/reset/filter等确定性分类边界可用有已验证版本/来源实录摘要、明确fault-injection的原生协议夹具；缺来源格式即相关子场景BLOCKED，不猜字段。不能声称真的向provider制造过滤/429；真实provider出现的失败按实际记录另列。三Agent live工程活动须独立有原生证据。原始时间线按既有soak-event schema，扩展数据放details，不假造新的协议字段。观察者/驱动均有deadline，没有另建产品全局编排循环。 r2：iteration.accepted 只由持久的 accepted join 及其 CandidateAccepted、TaskAccepted 与 passable 轮次导出；`iteration.completed` 在 repair 与 invalidated 时也会写入，不能当作被接受。run、iteration、task、attempt 与夹具候选各自保留，与 harness_candidate_id 分开；两个 id 指向同一个来源只算一个。
4. **性能（D3）。** 延续M4的release、串行、唯一integration、真实service/scope/Attempt cgroup与guardian；保留debug功能测试及全五阶段成本。150MiB是host+TUI之和；input/commit到真实屏幕计时，冷样本不删，p95第ceil(0.95N)项。终端每组≥1000样本，原值不可因CPU包络、SSD未证实或预算不足降低。正式参考profile仍是M4批准的profile，不把24.04功能回归冒称参考性能。SSD证明记录宿主/虚拟化磁盘后端配置与设备映射，无法取得则BLOCKED；若必须换参考硬件，另修订并审查，不在运行中改清单。 r2：入口是已落地的 `m4measure exclusive`，五阶段 debug_integration、release_build、fixture_verify、backfill、measure 各一次；工作≤3000 s，其中 fixture_verify 与 backfill 各≤600 s，另有清理 300 s 与调度 300 s，外层 3600 s 不变。百万事件夹具是预制、绑定来源的 002 库（CR-042）。一次测量同时供 TEST-015-05、TEST-064-02 与 TEST-068-01、-02 使用，逐组单独判定，不合池、不重测。阶段上限写进冻结的 environment，先实测再定值；新增的发布义务先在 `derive.py` 的 `REQUIRED` 登记 owner 与样本组，再实现。 **二进制身份链（CR032R2-R-101）。** A 是 integration 独立 release 构建的 hoh，B 是随后构建测量 example 之后重算的同一二进制，M 是 backfill 与 measure 实际运行的二进制，P 是同一候选 build 检查封存的归档内的二进制。ADR-042 的 D-R2-1 已要求 A=B=M，并记录了今天的事实：测量的构建只保留五个环境变量，不含 `HOH_BUILD_COMMIT`，报告 `commit unknown`；交付构建嵌入该提交，所以 A 与 P 的 sha256 不相等。任何正式测量之前，M7-T05 先交付一份经审查的构建输入统一（commit 身份、cargo 参数、环境、工具链、源码与 target 路径，含对 ADR-042 的修订），使 A=B=M=P 成立；独立的 release 构建、example 的特性隔离、每一个摘要与同一轮五阶段都保留。只有整条链成立时才可以直接测量 P；被测对象一变，先前的 backfill 与样本全部作废，五阶段从头再跑。P 只取同一 scope 中已封存的 build 记录，找不到即失败。链不能成立时为 BLOCKED，交 CTO；放宽其中任何一个身份约束由所有者决定。没有默认的回退。
5. **长期维护（D4）。** 复用M5恢复/备份、M6安装与版本manifest；固定回归集覆盖Greenfield/Brownfield、Plan/Build/Auto、拒绝与恢复、候选/QA/Review、TUI/Web和插件诊断。每个Adapter/Prompt/调度策略变更的旧新对照使用同一固定集；产品路径可用明确fixture，原生协议兼容和最终发布所需live检查仍真实执行。具体旧产品版本必须取已交付、可构建/安装的commit与包，不把本草案或M3规格提交充作旧产品。已有M4 pre-003生产者不自动成为全部升级路径的旧版本。
6. **计划与工件。** M7-T01不提前替换soak占位命令。M7-T03在驱动交付同一提交替换该argv，保留live/345600秒与三件既有产物。测量、维护、build清单等额外原始文件须由对应检查的已声明工件携带或在驱动交付时追加声明；不删除既有声明，不把仅落盘但未哈希的文件当门禁证据。M7-T02切换profile不改任何policy/阈值。前序计划可能已扩展，应用时只做最小字段合并。 r2：integration 的 m4-measurements.json、m4-environment.json、m4-samples.jsonl 与 traceability 的四件 trace-export-*.json 都保留。
7. **阶段与最终验收（D7）。** traceability在v1配置下会要求包括soak在内的全范围结果；不能把M7-T02“先拿全v1 traceability PASS”作为M7-T03可开工的条件，形成环。T02先交付审计实现/绑定的逐测试诊断与独立范围审查，未满足的全量检查如实保留；AC仍未验收。任务板的实现交付与产品AC accepted不同。T03驱动和真实soak完成后，T04在最终同一候选重新收全部检查、traceability及独立报告。CTO于2026-11-22已采纳此自举实施路线：AC保持未验收，只由M7-T04收同一最终候选全量证据；不伪造PASS、不改Runtime门禁，也不把任务板实现交付状态写成Runtime的accepted。将来迁入正式Runtime若仍受deps accepted约束，须另有经批准的合法批次设计；本稿未授权修改eligible规则，也不以该未来条件重新阻塞当前已选路线。实现任务之间仅依赖已提供的能力，不依赖未来最终发布结果。

8. **共享deployment预算与测试发现（D4/D6，CR32D-04）。** 唯一deployment检查的总时限采用M7-T01应用时`tests/check-plan.json`的`checks.deployment.timeout_seconds`（本输入基线为3600s，仅是当前值），计入原TEST-005-06、CR-031的两平台fresh-VM/文档/资源场景、TEST-069-02以及TEST-070-01..04的三类变更对照、正常/失败/取消/恢复、构建/启动/收证/清理；不能按任务各自领取一份完整时限。M7-T06在编码完整矩阵前先记录M6现有各阶段实测成本及M7代表路径增量，再冻结完整矩阵的分段预算并实测全量；M7-T02加入069-02时再测合并成本。测量不是验收，不足/超时如实FAIL或未执行，保留首失败和耗时；装不下则在冻结正式验收候选前提交实测阶段耗时与完整负载给CTO，按CR-031 C12先测量再决定是否调整timeout或重规划驱动/准备步骤；M7任务不得自行调整，获准变更须更新计划并冻结新候选。无论timeout是否调整，都禁止删除/跳过AC、改变判定阈值或把两次检查拼成一次PASS。NO_TESTS白名单只追加：T06要求test_070_01、test_070_02、test_070_03、test_070_04，T02要求test_069_02；保留test_005_06与M6加入的全部测试。没有测试通过或缺任一必需TEST的实际通过记录时以3/NO_TESTS非成功退出；已有失败仍FAIL，不能由存在函数名、空结果或ignore满足。更改驱动与对应测试在实现任务同一提交，当前草案不改脚本。 r2：同一个 3600 s 现在由这些场景共用：TEST-005-06、TEST-029-03、TEST-047-03、TEST-057-01、TEST-057-03、TEST-061-03、TEST-066-01..03、TEST-069-02、TEST-070-01..04，以及以后增加的 deployment 场景；工作≤3000 s、收尾 600 s（CR-031 C31）。main 的 deployment.sh 已单独要求 `test_005_06_*` 与 `resource_upgrade::test_047_03_*`，缺任一即以 3 退出；M7 的追加不得覆盖它们。web-e2e 与 tui-pty 各有自己的时限，分别实测。超出时按 C31 先提交完整的实测负载由 CTO 重规划，不自动延长、不删场景。
9. **发布证据只读一个 (C,V)（r2，CR032RF-002）。** C 是候选，V 是持久的 `release_validation_id`。CR-030 r2 共同约定 7 与 CR-031 r2 第 2a 节规定了模型，M5-T07 交付实现；M7 只消费，不另写账本、读取者或门禁。证据在 `.hoh/evidence/<candidate>/release/<V>/<check>/<record>/`，`HOH_EVIDENCE_SCOPE` 与 `execution.json` 的 `evidence_scope` 由持久的生产者决定，缺失即 incremental。QA 与 Reviewer 的提示、判断、报告与收取都绑定 (C,V) 和各自的读取快照。其余 required 记录与两份报告入库之后，最后运行该 V 的 traceability；它读的成员清单（次序、路径、记录 id、摘要、scope）随结论保存。核对因此分两个阶段（CR032R2-R-102）。第一阶段：QA 与 Reviewer 的独立会话在交报告之前，核对自己快照内的原始事实、独立期望表与完整的断言清单；这时该 V 的正式 traceability 还没有运行（`independent.py` 给 QA 的提示已写明这一次序），两份报告不声称核对过它，会话自己的诊断运行也不能代替它。第二阶段：该 V 的正式 traceability 封存之后，M7-T04 用同一份期望表与断言清单比较这个 (C,V) 真实导出的字节、封存记录与门禁输出。如另要一次独立的封存后核对，它是单独的一份记录，写明自己的原生会话 id、CLI 与模型，C 与 V，成员清单的摘要，traceability 的记录 id 与摘要，以及门禁输出的摘要；它存放在 M7-T04 的核对记录中，不进入 V 的成员目录，不改两份已封存的报告，也不补任何缺项。输入变了就重新验证。提交时以 CAS 复核身份、清单、产物、账本与 Issue 快照。增量记录与其他 V 单列为历史，不能补上缺项；另一个 V 的普通失败不污染它；任何 scope 的完整性 INVALID 立即否决 C，只有新提交的新候选能继续。
10. **低空间、未了结的收取与账本（r2，CR032RF-003）。** 规则在 CR-030 r2 共同约定 11 与 DC-CR030-UNKNOWN，M5-T02 交付 `disk_space`、待收取与账本，M5-T07 交付门禁的核对。发布记录须有封存的 `disk_space`：启动时绑定阈值（16 MiB 至 1 GiB，工具驱动固定 32 MiB），在前、中、后采样证据根与工作树两个文件系统。窗口内本来的 PASS 或合规 DEGRADED 是无结论的 LOW_SPACE，空间恢复后重跑可以补上；明确的 FAIL 与 INVALID 不受影响，FAIL 之后的 PASS 是 FLAKY。未了结的收取（含 `seal_deferred`）在任何 scope 中都阻断发布与该检查的重跑。M7 的故障例子在隔离的、明确标注的输入上做，不写进正式候选的账本。

| 规则 | M7 怎样消费 | 必须能看到的失败 |
|---|---|---|
| U1 启动之后没有留下结果即 RESULT_UNKNOWN | C 在任何 scope、任何 V 下都被阻断；交付汇总写明丢失的是哪次执行 | 之后的 PASS 解除了阻断 |
| U2 只有产品对账取得的正面证据才能证明中断 | 证实后可在同一 V 重跑该检查；soak 即使有资格也从零开始计时 | 只凭子进程或 unit 不在就重跑；soak 接着旧窗口计时 |
| U3 结束标记不给予资格 | 审计、报告与页面都不读它 | 过期的“运行中”换来重跑 |
| U4 每个候选一本账本，两道门禁读整本 | soak、deployment 的来宾与 checkout 都不拆分它；清单带 `ledger.path` 与 `ledger.head_sha256`，清单之后追加的行也核对 | 只列 PASS 的清单被接受 |
| U5 恢复原结果的出口未启用 | 拒绝 `recovered` 行；丢失结果的候选只能换新候选 | 以它满足了检查 |
| U6 七类故障由 M5 举证 | 交付审计重跑其中与发布有关的读取：丢失的 build 结果、断链、账本 head 不延伸；合并后的 F 也有一例 | 漏列丢失的 build 而放行 |
| U7 中断既不满足也不阻断 | 不把 interrupted 计作通过，也不放宽门槛 | 中断被记为通过 |
| U8 账本按字节只追加 | 备份、恢复、清理都不截短、不改写；前后摘要进入证据 | 残缺的末行被去掉后继续 |
| U9 写不下中断事实时等待再次对账 | soak 的报告显示“等待对账”，不下结论 | 提前判为失败或通过 |
| U10 不区分哪个驱动丢了结果 | `tools/run_check.py` 丢失的结果同样阻断产品的发布，反之亦然 | 另一个驱动的 PASS 盖过它 |
| U11 账本字节与所绑定的记录决定判定 | `ledger_unconfirmed` 只作诊断；M7 的报告不采用驱动的退出码 | 退出报告被当成结论 |
| U12 每种断链形状都拒绝追加 | 末行缺换行、中间行不能解析、摘要断链三种各一例，两个写者都不启动命令 | 断链之后仍启动了命令 |

11. **封存前后的断言分开（r2，CR032RF-004）。** `tools/run_check.py` 在检查命令返回之后才写 `finished_at` 并封存 `execution.json`，所以检查内的测试读不到自己的封存记录。检查内只断言自己的原始观察；依赖封存的断言（soak 的时长、首尾区间与每行落窗，各记录的摘要，最终门禁的输出）由两处完成：该 V 最后运行的 traceability 审计，与 M7-T04 对门禁的核对。下游发现不符时，该 V 不满足，原来的记录与逐 TEST 行都不改写。traceability 自己的封存由门禁核对，它不声称已读到自己的结果。
12. **共用的 VM、终端与浏览器设施（r2，CR032RF-005）。** 全新 VM 用 M5-T08 的镜像准备、来宾生命周期、登记与清理，浏览器、PTY 与 service 驱动同源；镜像来源与官方摘要、KVM、浏览器和工具的版本写进冻结的 environment。每次从空缓存证明准备过程，各来宾有独立的 overlay、seed、端口与进程登记，提前失败时也证明已清理。不共用装过产品的来宾，不以容器或 TCG 代替。正式的 tui-pty 双平台驱动、宽度交集与每平台的证据声明由 M7-T02 在最终冻结之前交付，检查的归属仍是 M1-T08；用 `--features tui-acceptance --test tui_matrix`（CR-057），不用 cargo 的 required-features。M7-T04 只运行与核对，不写驱动。
13. **必需单元格与就绪检查（r2，CR032RF-010、应改 2）。** 每个 TEST 的步骤列出必需的子例与矩阵格，实现断言恰好等于该集合；少一格写出该 TEST 的 FAIL 覆盖行并以非零退出，以删除一格为反例。M7-T05、T06、T03、T04 开始前各记录一次就绪检查：实际安装的版本、浏览器与镜像、旧版发布包、CI 与检查的分开耗时、两个文件系统的余量、工作负载的实测时长与额度读数。实测值取代盘点中的预测，没有量过的写未知。检查计划的 14 个 timeout 合计 421,200 s（117 h），其中 soak 345,600 s，其余 13 项 75,600 s（21 h）；它们是上限，不是预计耗时。
14. **门禁的调用（r2，CR032RF-011）。** 唯一的命令是 `python3 tools/release_gate.py --manifest <path>`，最终完成的判定用 `profile` 为 `v1` 的清单；v0.1 的正对照用自己的清单；该工具没有 `--profile` 参数。通过时，PASS、profile、候选、计数、归档摘要与 release_status 都取自它的输出；拒绝时它以 1 退出，只在标准错误写 `{"status":"FAIL","error":…}`，没有 release_status，缺项与原因从这条错误与原始证据读取。14 项检查、各自声明的全部产物、`started` 的语义（`started=false` 须为 127、未超时、没有产物，且记录的 `duration_seconds` 与起止时刻之差两者都在 0 至 5 s 的闭区间内；它从不满足检查；已启动的 127 是真实失败；用例见下表）、检查块与 diff 的登记来源（CR-060）、CR-029 的会话独立都保留。只有 plugin-live 与 REQ-048、049、050 可以按 CR-001 降级，须有原因、上游引用与自己的诊断；REQ-051、067–070 从不降级，也没有 PASS 引用已降级的检查。

**`started` 的必需用例（r2，CR032R2-R-103）。** TEST-069-01 与 TEST-069-04 各自核对全部十一例，每例是一个必需单元格，删去任何一例都使该 TEST 写出 FAIL 覆盖行并以非零退出。规则已经在 `tools/release_gate.py` 90–95、156–158 行、`contracts/execution.schema.json` 的 `started` 条件与 CR-038 中，不改门禁。

| 例 | 输入 | 状态与原因 | 发布门禁对该记录 |
|---|---|---|---|
| S1 | 合法的未启动：`false`、127、未超时、没有产物，记录时长与起止差都是 5 s | FAIL，原因 NOT_STARTED；没有结论，从不足以发布 | 拒绝：command not started |
| S2 | 未启动，记录时长 1 s，起止差 6 s | INVALID | 拒绝：inconsistent not-started execution |
| S3 | 未启动，记录时长 6 s，起止差 1 s | INVALID | 拒绝：schema 的 `duration_seconds` |
| S4 | 缺 `started` | INVALID，不从 127 推断 | 拒绝：schema 的必填字段 |
| S5 | `started` 类型错误（字符串或数字） | INVALID | 拒绝：schema 的类型 |
| S6 | 未启动，退出码不是 127 | INVALID | 拒绝：schema 的 `exit_code` |
| S7 | 未启动，`timed_out` 为真 | INVALID | 拒绝：schema 的 `timed_out` |
| S8 | 未启动，带产物 | INVALID | 拒绝：schema 的 `artifacts` |
| S9 | 已启动，退出 127 | 普通 FAIL，不标 NOT_STARTED | 拒绝：command failed |
| S10 | 同一检查先 S1、后 PASS | 检查级可为 PASS | 只列 PASS 的记录时不因 S1 被拒；账本按 U1–U12 另核 |
| S11 | 同一检查先 S9、后 PASS | 检查级为 FLAKY，不能以后来的 PASS 抵消，只有新候选能继续 | 不得只列 PASS 而隐去 S9（U4） |

S10、S11 是检查级的判定（ADR-027 开头引用 CR-038 的更正；产品的 `check_label`），与逐 TEST 行的结论分开。今天 traceability 的报告只判逐 TEST 行，没有检查级一列；交付报告的这一列由 M7-T02 按同一规则交付，不新立判定。

### 恢复观察与时钟对齐（D2，CR32D-53）

观察定义沿已读实现，不新增产品ready事件：`crates/hoh-app/src/host/mod.rs` 先等待reconcile、再服务与写host.json；`host/reconcile.rs`最后调用持久层，`crates/hoh-core/src/persistence/reconcile.rs`提交`reconcile.completed`及payload.host_epoch。`crates/hoh-client/src/client.rs`与ADR-023决定6以host.json的pid匹配systemd MainPID且`/healthz`返回200作为就绪；`host/http.rs::health`在DB writer结束后返回503。

- **reconcile完成**：观察者首次读到本项目、本次重启的新host_epoch对应的已提交`reconcile.completed`事件，保存seq、host_epoch及原始事件引用；旧epoch、仅日志文字或进程存活不满足。首次读到的时刻是完成时延的保守上界。
- **host-ready**：读取本项目新host_epoch的`.hoh/host.json`，pid与本次登记单元的当前MainPID一致（无单元路径则与登记的新子进程一致），再核对boot_id/PID/start_time身份和该host的`/healthz`实际200；请求前后身份不变才记首次就绪。保存身份字段与响应证明，不以文件出现或`systemctl start`退出0代替。
- **计时与对齐**：故障前后由同一持续外部观察者记录UTC读数及包住该读数的单调时钟前/后值，覆盖观察开始、kill发送前后、首次看到完成事件、首次就绪与结束，保留原始采样区间及observer boot_id。kill起点取发送前的单调值，两个终点取各首次成功观察之后的单调值，差值各≤30s；外层窗口同钟≤120s。不能拿host重启后重置的进程时钟或事件UTC相减替代这两个时延。UTC配对样本把故障/事件seq定位到本次execution.json.started_at/finished_at窗口，轮次分布按原始occurred_at核对，时长仍取墙钟跨度与duration_seconds较小者。观察者重启、boot_id变化或墙钟跳变致对应关系无法证明时该窗口不满足，不倒推/修饰时间或拼接。

## 各需求与场景的替换片段

应用时按id替换四个需求完整对象；按requirement_id替换它们的场景（不是删除其他需求场景）。每个JSON片段均可机械解析。旧AC-NNN-01/TEST-NNN-01的ID保留；原整项由该需求的全部AC共同覆盖，不能只凭AC-01签收整项。原summary逐句承接如下，新增条目细化错误、边界与恢复，范围不减。

| 原需求条款 | 覆盖AC |
|---|---|
| REQ-067 无未处理崩溃/重复写；服务暂不可用可恢复；≥20个真实工程轮次 | 067-01/03；067-03/04；067-01/02 |
| REQ-068 idle core RSS≤150MiB；TUI输入p95≤100ms；事件可见p95≤500ms | 068-01/02；068-01/02；068-01/02，03/04核对准入/统计真实性 |
| REQ-069 区分真实/模拟/跳过；未通过绝不称生产完成 | 069-01；069-01/04，02/03核对产物与候选身份；r2：069-05核对用户在界面上看到的交付状态 |
| REQ-070 锁版本与固定回归；每次变更跑对照；活跃Run不自动升级 | 070-01/02；070-01；070-02，03/04覆盖升级/恢复/拒绝 |

### REQ-067 · 跨天稳定性（4 条 AC）

<!-- fragment:requirement:REQ-067 -->

```json
{
  "id": "REQ-067",
  "category": "NFR",
  "priority": "P1",
  "milestone": "M7",
  "title": "跨天稳定性",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "无未处理崩溃/重复写；服务暂不可用可恢复；至少20个有证据的真实工程轮次",
  "acceptance": [
    {
      "id": "AC-067-01",
      "given": "同一冻结候选、真实 host、三种已认证原生 Agent 和已批准的工程夹具规格，soak 检查有连续观察者",
      "when": "经冻结计划运行一次不少于 72h 的 soak 并在结束后核对全部记录",
      "then": "min(墙钟跨度,duration_seconds)≥259200 秒，心跳满足共同约定；至少 20 个唯一且可追溯的 live iteration.accepted，且有效执行窗口取本次soak的execution.json.started_at至finished_at，每个完全位于其中的连续24h半开区间[t,t+86400s)至少一个计入上述≥20总数、唯一且可追溯的有效live iteration.accepted；额度等待超过24h形成无有效轮次区间时本窗口不满足，保留失败并重跑完整窗口，不延长或暂停窗口；没有未处理崩溃、重复写或未关闭 critical/high；每条时间线行绑定本 HoH 候选且有序并位于执行窗口，任一条件缺失不 PASS；r2：检查内的断言只用外部观察者自己的起止、原始时间戳与被接受的轮次，封存之后由下游按共同约定11以execution.json的started_at/finished_at与duration_seconds重算时长、每行落窗和每个24h区间（含首尾区间），不符即本次soak不满足、原记录不改；报告与界面显示的进度、最近活动、耗时、轮次总数与分布逐项等于独立期望值",
      "test_id": "TEST-067-01"
    },
    {
      "id": "AC-067-02",
      "given": "同一次 soak 中实际产生的成功、失败、取消轮次及不计数的 fault-injection 记录",
      "when": "从 Runtime 已持久的汇合事实导出轮次清单，再对审计输入的副本分别加入重复轮次、其他候选行、无独立报告行、mock 行和人工补写成功行；r2：另加入裁定为repair而只有iteration.completed的轮次，以及两个iteration id指向同一来源的轮次",
      "then": "原始有效 live 轮次一一关联工程变更/测试/候选/QA/Review，覆盖新建CLI、已有Web增量、跨模块Bug修复三类固定工程场景与至少3个独立seed/初始目录，并逐轮记录功能正确性、回归捕获、错误验收、总资源和人工干预（无发生项有明确零值/不适用依据，资源未知标unknown，不猜成本），单Agent同预算对照单列不计HoH轮次，三种原生 Agent 的真实身份可核验；五种伪计数变体均不能增加有效轮次或满足门槛；审计副本不污染正式时间线，原始失败仍可查；r2：每条iteration.accepted由一个唯一的工程改动导出，有持久的accepted join、候选与任务事实和对应的passable轮次，r2的两种变体同样不增加有效轮次；每个Attempt的上下文占用、消耗token、报告的USD、解析出的模型、活动、用时与缺失原因分列，逐项等于独立期望值，已被取代的Attempt的值不显示为当前",
      "test_id": "TEST-067-02"
    },
    {
      "id": "AC-067-03",
      "given": "登记了精确资源身份的真实 host/隔离工程仓库、已开始的写 Attempt，以及独立 fault-injection 子场景",
      "when": "依次执行 host SIGKILL 后重启、同一效果消息重投、断网后恢复和客户端重连；再通过标注的协议夹具观察 503/Retry-After、额度 reset 与内容过滤截断",
      "then": "host 恢复沿既有 reconcile，从kill触发到本项目新host_epoch的已提交reconcile.completed首次被观察、到同epoch host.json的进程身份匹配且/healthz实际200的首次就绪各≤30s（按“恢复观察与时钟对齐”的同一外部单调时钟与UTC配对记录）；持续外部观察的受控故障窗口≤120s且包含这两项30s证明，120s不替代恢复时限；原效果至多提交一次、旧 writer 被 fence；不能确定的效果保持 UNKNOWN_EFFECT 并阻断重复执行；客户端断开不取消已接受任务；503 与额度不早于持久重试时刻派发，重启不清预算，额度不切 fallback；只观察并核对M5-T03产出的分类，过滤原文与 failure_class=provider_content_filter 诊断可查且不记能力不足/成功，诊断子场景不贡献 live 轮次；r2：断网子场景的时长、端点与恢复证据在注入前登记，外层观察≤120s，超出即失败；界面显示的等待原因、下次可派发时刻与最近活动等于注入的时间表与实际派发时刻，重启前后一致，不提前重试，不把历史用量或推测的模型显示为当前",
      "test_id": "TEST-067-03"
    },
    {
      "id": "AC-067-04",
      "given": "单独的短时负例执行与最终 72h 正例分目录，均有冻结身份和已写原始记录",
      "when": "负例分别取消、超时、结束观察者、变更 HoH 源码/计划的隔离副本；尝试把其记录接到另一个执行窗口或候选",
      "then": "每个负例非成功结束并保留已产生的输出、失败与清理记录，未执行部分不写 PASS；观察者缺口超 120 秒或候选变化使该窗口不满足；拼接被拒；新候选只能重新从零计时，正常结束清理只涉及登记资源；r2：启动之后丢失结果的执行阻断该候选的全部scope与V；经产品对账证实为interrupted的soak也从零重跑；拒绝文字中的中止时刻、最后一次真实观察与部分时长等于外部时钟所记，不与新窗口拼接",
      "test_id": "TEST-067-04"
    }
  ],
  "behavior": [
    "同一冻结 HoH 候选在真实 host 上持续运行至少 259200 秒；有效执行窗口来自本次soak的execution.json.started_at/finished_at；时长取执行记录 duration_seconds 与墙钟结束减开始的较小值，另以连续持久心跳交叉核验。禁止改时钟、拼接不同执行窗口、短时 sleep 后填大时长。所有 timeline 行绑定 harness_candidate_id，不与被开发夹具项目的 candidate_id 混用。",
    "至少 20 个互不重复的真实工程轮次通过候选 QA/Review 汇合；工程夹具覆盖 docs/09 的新建 CLI、已有 Web 增量、跨模块 Bug 修复，至少 3 个独立 seed/初始目录，逐轮记录功能正确性、回归捕获、错误验收、总资源和人工干预（未知资源明确unknown），并记录同预算单 Agent 多轮对照（对照不计 HoH accepted 轮次、不宣称统计普遍最优）；iteration.accepted 来自 Runtime 持久事实，能追到 run/iteration/task/attempt、原生会话、夹具候选、逐测试记录及独立报告。启动一个 Agent、提交一次文件、mock 轮次、失败/取消轮次都不计 accepted。开发、QA、Reviewer 的独立身份沿 CR-029，三种原生 Agent 的真实使用有原始记录。",
    "外部观察者持续记录 host 的 boot_id/PID/start_time、UTC 和单调时长、最后事件 seq、在途 Attempt、心跳和资源归属；按本 CR 共同约定每 60 秒采样，缺口超过 120 秒无法解释为已登记故障时不满足。预先登记的故障注入单列 fault-injection，其恢复不能掩盖未处理崩溃、重复副作用或证据丢失。 每个连续24h区间的分布条件按AC-067-01独立核对，轮次总数通过不能覆盖分布失败。 区间内轮次与≥20总数使用同一唯一、可追溯的有效live集合；额度等待超过24h造成分布失败时保留记录，重新跑完整窗口，不延长或暂停原窗口。",
    "用真实 host/持久层执行 host SIGKILL、重复投递、客户端断开/重连、临时服务不可达的恢复；旧 writer fencing、effect ledger 对账及 UNKNOWN_EFFECT 阻塞沿 ADR-019/020/021。只能清理本次登记的路径/unit/进程身份；取消与超时保留部分原始记录，不能把失败历史删掉后续跑成 PASS。 kill到reconcile完成、host-ready均≤30s，外层受控故障观察≤120s且须包含该证明。 完成事件、新epoch的host.json与实际健康响应、外部同钟计时及UTC配对按“恢复观察与时钟对齐”，旧epoch或不能对齐的记录不满足。",
    "三底座原生Attempt的provider_content_filter共用诊断映射唯一由M5-T03交付，M7-T03只在soak中观察并核对其输出；最终M5缺覆盖先按A3补前序CR，相关M7验证BLOCKED，不转移分类写责任。provider 内容过滤截断单列诊断 failure_class=provider_content_filter（外部诊断工件的原因，不在本 CR 增加协议枚举）；有明确原生证据才分类，不从任意错误猜测。它不表示能力不足，不计成功，也不触发自动降级模型。过滤不自动耗尽重试，交既有决策路径；其它故障的 Retry-After/退避/预算/重试上限保持；额度耗尽按已观测重置时刻等待、不切 fallback。内容过滤在 CTO 决策后才调整后续任务，未决状态不伪装为进展。",
    "soak 驱动是有截止时间的一次受控验收运行，可调度已授权固定工程任务并收取 Runtime 事件，不成为产品外层无限 continue/全局编排器；未知成本、认证或工具条件按既有规则阻塞。源、规格、环境描述或计划变更必须新候选并重新完整 72h，不能借旧窗口通过。",
    "r2：检查内与封存后的断言按共同约定11分开；M7-T03的运行只供本任务，M7-T04在最终候选的新V中重新完整运行，两次各自满足259200秒、≥20轮与分布条件，不合并。",
    "r2：三种原生Agent的实现身份绑定冻结environment中登记的快照与闭包摘要：全程持有，运行前后核对实际启动路径、家族、传输、插件根与摘要（ADR-045、CR-061）。soak加入tools/preflight.py的快照范围。live-session的五个字段不变，逐Attempt的证明放在场景声明的带摘要工件与原始引用中，收取时仍能解析。",
    "r2：soak中的每个显示事实按“独立期望值与显示断言”核对；期望值来自外部时钟、已知的夹具改动与独立审查过的原生格式，不来自产品的解析、派生或API。"
  ],
  "failure_modes": [
    "时长不足、缺原始心跳、时间倒置、跨窗口/候选拼接、重复 iteration、只 mock 或少于 20 个有效 live 轮次、任一完整连续24h区间无有效轮次：soak 不满足。",
    "故障后重复写、旧租约继续生效、未处理崩溃、UNKNOWN_EFFECT 被当成功或资源归属无法证明：FAIL，保留首失败。",
    "缺认证/额度/工具或监控中断：明确 BLOCKED/NOT_RUN 诊断，逐测试用 SKIPPED；取消/超时不补写 PASS，不删除已经产生的 FAIL。",
    "r2：把iteration.completed、repair轮次、同源的两个id或已被取代的Attempt的用量计入，或把旧窗口接到重跑上：soak不满足。",
    "r2：API、界面与报告一致但都不等于独立期望值：FAIL，不以三者一致作证。"
  ],
  "decisions": [
    "保持 docs/10、release-policy 的 72h/20 次、live 模式和 ADR-027 原则一规则 18；96h 检查超时不扩大，恢复必须在同一有效窗口内。",
    "心跳、轮次分布与故障观察/恢复窗口按CTO于2026-11-22已采纳D1/D2，provider原因与处置边界按同日已采纳D5。来源见决策节；所有fault-injection记录显式标注，不贡献live accepted数。"
  ],
  "doc_refs": [
    "docs/09-testing.md",
    "docs/10-acceptance.md",
    "docs/14-resilience.md",
    "docs/adr/ADR-019.md",
    "docs/adr/ADR-020.md",
    "docs/adr/ADR-027.md",
    "docs/adr/ADR-045.md"
  ]
}
```

对应场景（各场景唯一check_id见JSON）：

<!-- fragment:scenarios:REQ-067 -->

```json
[
  {
    "id": "TEST-067-01",
    "requirement_id": "REQ-067",
    "acceptance_id": "AC-067-01",
    "check_id": "soak",
    "fixture": "同一冻结候选、真实 host、三种已认证原生 Agent 和已批准的工程夹具规格，soak 检查有连续观察者",
    "steps": [
      "test_067_01：记录真实起点/候选/环境/会话并启动有界观察者，结束后以本次execution.json.started_at/finished_at固定有效窗口",
      "持续采样并收取真实工程轮次，完成预登记故障表",
      "核对起止、每行身份、唯一轮次及完整性后产生 TEST-067-01 结果",
      "对审计副本构造总数≥20但集中在开头、区间仅有重复/不可追溯/mock轮次、额度等待超过24h而区间无有效轮次的负例，均断言分布不满足；不把它们计为正式live窗口，不延长或暂停窗口",
      "r2：观察者的起止、分布与心跳在检查内断言；封存后的重算由该V最后的traceability审计与M7-T04完成，负例含首个区间有轮次而最后一个完整区间为空、跨日历日的空白区间",
      "r2：运行中与结束后在真实PTY与浏览器中读出该Run的进度、最近活动、耗时与轮次总数，与启动前写定的期望表和外部时钟的区间比较"
    ],
    "pass_criteria": [
      "min(墙钟跨度,duration_seconds)≥259200 秒，心跳满足共同约定；至少 20 个唯一且可追溯的 live iteration.accepted，且有效执行窗口取本次soak的execution.json.started_at至finished_at，每个完全位于其中的连续24h半开区间[t,t+86400s)至少一个计入上述≥20总数、唯一且可追溯的有效live iteration.accepted；额度等待超过24h形成无有效轮次区间时本窗口不满足，保留失败并重跑完整窗口，不延长或暂停窗口；没有未处理崩溃、重复写或未关闭 critical/high；每条时间线行绑定本 HoH 候选且有序并位于执行窗口，任一条件缺失不 PASS；r2：检查内的断言只用外部观察者自己的起止、原始时间戳与被接受的轮次，封存之后由下游按共同约定11以execution.json的started_at/finished_at与duration_seconds重算时长、每行落窗和每个24h区间（含首尾区间），不符即本次soak不满足、原记录不改；报告与界面显示的进度、最近活动、耗时、轮次总数与分布逐项等于独立期望值"
    ],
    "observables": [
      "execution.json 与 timeline.jsonl",
      "持久心跳、UTC/单调时钟原始样本",
      "live-sessions.json、原始 Agent 输出",
      "原始 issue/effect/lease 事件及逐测试结果",
      "r2：期望表的版本与摘要、外部时钟读数、PTY原始字节与可见DOM文字、下游重算的逐项结果"
    ]
  },
  {
    "id": "TEST-067-02",
    "requirement_id": "REQ-067",
    "acceptance_id": "AC-067-02",
    "check_id": "soak",
    "fixture": "同一次 soak 中实际产生的成功、失败、取消轮次及不计数的 fault-injection 记录",
    "steps": [
      "test_067_02：按持久事件提取成功轮次并与原生记录逐项交叉核对",
      "在隔离副本构造五种错误记录并调用同一生产审计逻辑",
      "分别保存真实轮次与负例审计输出，不把负例当 live 工程轮次",
      "r2：另构造repair轮次与同源两个id两种负例；逐Attempt核对占用、消耗、费用、模型、活动与缺失原因，覆盖三种Agent、三类工程场景与单Agent对照",
      "r2：核对正确的Skill阶段与被明确指派的帮助者；嵌套的Agent不继承外层的证据scope"
    ],
    "pass_criteria": [
      "原始有效 live 轮次一一关联工程变更/测试/候选/QA/Review，覆盖新建CLI、已有Web增量、跨模块Bug修复三类固定工程场景与至少3个独立seed/初始目录，并逐轮记录功能正确性、回归捕获、错误验收、总资源和人工干预（无发生项有明确零值/不适用依据，资源未知标unknown，不猜成本），单Agent同预算对照单列不计HoH轮次，三种原生 Agent 的真实身份可核验；五种伪计数变体均不能增加有效轮次或满足门槛；审计副本不污染正式时间线，原始失败仍可查；r2：每条iteration.accepted由一个唯一的工程改动导出，有持久的accepted join、候选与任务事实和对应的passable轮次，r2的两种变体同样不增加有效轮次；每个Attempt的上下文占用、消耗token、报告的USD、解析出的模型、活动、用时与缺失原因分列，逐项等于独立期望值，已被取代的Attempt的值不显示为当前"
    ],
    "observables": [
      "轮次至候选/报告/TEST/原生会话的引用表",
      "五种审计负例和拒绝原因",
      "原始事件与输入文件摘要",
      "三类工程场景、seed与逐轮五项观测及单Agent对照清单",
      "r2：join、候选与任务事实的引用；快照id与闭包摘要；逐字段的期望值、报告值与显示值"
    ]
  },
  {
    "id": "TEST-067-03",
    "requirement_id": "REQ-067",
    "acceptance_id": "AC-067-03",
    "check_id": "soak",
    "fixture": "登记了精确资源身份的真实 host/隔离工程仓库、已开始的写 Attempt，以及独立 fault-injection 子场景",
    "steps": [
      "test_067_03：按预登记触发点逐项注入并保存注入起止、事件水位",
      "重启host后从产品恢复路径核对新host_epoch的已提交reconcile.completed及host.json身份与/healthz 200，不直接改DB；按“恢复观察与时钟对齐”记录同一外部单调时钟与UTC配对",
      "原生格式夹具逐项驱动M5-T03共用错误分类并标fault-injection，M7只观察并核对；核对所有非本次资源未被清理",
      "r2：断网子场景先登记时长、端点与恢复证据，再注入；外层观察超过120s的负例必须失败",
      "r2：重启前后读出界面的等待原因与下次可派发时刻，与注入的Retry-After、reset和实际派发事件比较"
    ],
    "pass_criteria": [
      "host 恢复沿既有 reconcile，从kill触发到本项目新host_epoch的已提交reconcile.completed首次被观察、到同epoch host.json的进程身份匹配且/healthz实际200的首次就绪各≤30s（按“恢复观察与时钟对齐”的同一外部单调时钟与UTC配对记录）；持续外部观察的受控故障窗口≤120s且包含这两项30s证明，120s不替代恢复时限；原效果至多提交一次、旧 writer 被 fence；不能确定的效果保持 UNKNOWN_EFFECT 并阻断重复执行；客户端断开不取消已接受任务；503 与额度不早于持久重试时刻派发，重启不清预算，额度不切 fallback；只观察并核对M5-T03产出的分类，过滤原文与 failure_class=provider_content_filter 诊断可查且不记能力不足/成功，诊断子场景不贡献 live 轮次；r2：断网子场景的时长、端点与恢复证据在注入前登记，外层观察≤120s，超出即失败；界面显示的等待原因、下次可派发时刻与最近活动等于注入的时间表与实际派发时刻，重启前后一致，不提前重试，不把历史用量或推测的模型显示为当前"
    ],
    "observables": [
      "故障清单、host 与进程身份",
      "reconcile/effect/lease/input 事件",
      "Retry-After/reset/内容过滤的原始协议证据和分类结果",
      "资源清理清单",
      "新host_epoch/事件seq/host.json身份与MainPID或登记子进程、/healthz响应；observer boot_id与kill/完成首次观察/首次就绪的单调和UTC配对原样本，≤30s及外层≤120s证明",
      "r2：断网登记、端点的外部探测与恢复时刻；界面的等待文字与派发事件"
    ]
  },
  {
    "id": "TEST-067-04",
    "requirement_id": "REQ-067",
    "acceptance_id": "AC-067-04",
    "check_id": "soak",
    "fixture": "单独的短时负例执行与最终 72h 正例分目录，均有冻结身份和已写原始记录",
    "steps": [
      "test_067_04：以测试夹具启动短时受控执行，分别触发四种中止",
      "核对部分证据与已登记进程/unit 的清理证明",
      "用生产审计器尝试跨执行/候选拼接并保存拒绝；完整正例另行实跑 72h",
      "r2：在隔离的账本副本上分别造成丢失结果与已证实的中断，核对前者阻断全部scope、后者从零重跑；记录被继承忽略的SIGINT的实际处置"
    ],
    "pass_criteria": [
      "每个负例非成功结束并保留已产生的输出、失败与清理记录，未执行部分不写 PASS；观察者缺口超 120 秒或候选变化使该窗口不满足；拼接被拒；新候选只能重新从零计时，正常结束清理只涉及登记资源；r2：启动之后丢失结果的执行阻断该候选的全部scope与V；经产品对账证实为interrupted的soak也从零重跑；拒绝文字中的中止时刻、最后一次真实观察与部分时长等于外部时钟所记，不与新窗口拼接"
    ],
    "observables": [
      "各负例单独的执行记录与首失败",
      "取消/超时/观察缺口记录",
      "跨窗口拒绝及资源终结证明",
      "r2：账本的前后字节摘要、对账结论与新窗口的起点"
    ]
  }
]
```

### REQ-068 · 性能预算（4 条 AC）

<!-- fragment:requirement:REQ-068 -->

```json
{
  "id": "REQ-068",
  "category": "NFR",
  "priority": "P1",
  "milestone": "M7",
  "title": "性能预算",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "idle core RSS≤150MiB(不含Agents/浏览器)，TUI输入p95≤100ms，事件可见p95≤500ms",
  "acceptance": [
    {
      "id": "AC-068-01",
      "given": "满足参考 profile 和 SSD 证明的 4 vCPU/8GiB release 环境，空库与百万事件库的真实 host+TUI，固定离线回放",
      "when": "在本候选同一次integration的CR-028 §5.1重测中串行采集idle RSS以及输入/事件每组至少1000次的完整路径样本；TEST-068-01/02与TEST-015-05/064-02读取同一次重测样本，不另开重复采样轮次",
      "then": "每个采样时刻的 idle host+TUI RSS 总和≤150MiB；每组输入 p95≤100ms、commit到事件可见 p95≤500ms；机器/构建/负载/候选摘要和原始样本完整，任一越界或缺项不满足；r2：idle为10秒内每100ms一次的全部采样；空库与百万库、两种尺寸各自成组；报告中的单位、组名、样本数、时长、RSS与分位数由外部原始时钟和逐进程读数独立重算后逐项相等；报告记录四个二进制摘要与各自的构建输入：integration独立release构建(A)、构建测量example之后的同一二进制(B)、backfill与measure实际运行的二进制(M)、同一候选build检查封存归档内的二进制(P)，四者相等，缺任一个或不等即不满足",
      "test_id": "TEST-068-01"
    },
    {
      "id": "AC-068-02",
      "given": "80×24、180×40 的百万事件项目，含持续50ms增量合并、编辑/滚动/resize，原始输入与关键事件有唯一序号",
      "when": "在同一次§5.1重测中各输入子场景至少1000次并同时提交至少1000个待显示事件，按固定回放序列持续采集直到结束；TEST-068-01/02与M4对应TEST只对同组原始样本分别断言",
      "then": "每个尺寸/子场景单独达到输入100ms及事件500ms的p95门槛，无丢键/重复提交/关键事件丢失；冷启动及慢样本保留且不与其他尺寸/负载混池；活动 host/TUI 各≤256MiB，结束回idle总和≤150MiB；r2：两种尺寸各含编辑、滚动、resize三个子场景，每组输入与事件各≥1000个样本；键、事件与屏幕效果在采集前写定并从正确的行读取，诱饵行、漏键、漏事件、混入其他组的慢样本或没有观察到的峰值都使该组不满足；同一逻辑页在两个规模下的SQLite VM步数与全表扫描步数增长超出已审查界限即失败，返回行数相同不能抵消",
      "test_id": "TEST-068-02"
    },
    {
      "id": "AC-068-03",
      "given": "同一性能驱动的隔离负例环境，分别缺SSD证据、破坏资源限制、竞争锁占用、引入未登记负载，以及有效环境下真实超时",
      "when": "逐项触发准入或执行失败并读取逐测试行和检查退出码",
      "then": "前四类未满足参考条件时逐项 SKIPPED、reason 明确、退出78且无正式性能 PASS；有效环境超阶段或超阈值保留 FAIL/非零，不被重复执行覆盖；无 DEGRADED；退出3仍仅表示既有 NO_TESTS；r2：真实超时由外部时钟夹住，显示的原因、阶段与用时等于注入的原因与外部读数；SSD证明缺失属于前四类，不写成PASS也不写成FAIL",
      "test_id": "TEST-068-03"
    },
    {
      "id": "AC-068-04",
      "given": "保留全部原始样本的测量报告，以及独立构造的1000样本统计边界数据",
      "when": "重算p95，并分别删除慢样本、重复序号、改起止顺序、减少到999条或替换候选/binary摘要",
      "then": "统计边界准确取第950项，恰等阈值通过、大于阈值失败；五种不完整/不一致输入均拒绝，统计负例不冒充产品性能；最终报告的每组值可由原始记录重算且无跨候选复用；r2：边界数据的期望值由手工给出，不由被测的统计代码得出；真实报告与手工输入并排解析，界面上显示的性能数字用同一比较",
      "test_id": "TEST-068-04"
    }
  ],
  "behavior": [
    "在 docs/01 的 4 vCPU/8 GiB/本地 SSD 参考环境、release 构建、离线固定回放上度量真实 host 与 TUI；沿 CR-028 §5.1 的共同 slice、私有 manager、排他锁、身份登记和五阶段预算，不以 renderer 单元测试代替完整路径。M7 另核验 SSD 后端，不能仅凭 rotational=0/1 宣称介质类型。 TEST-068-01/02与TEST-015-05/064-02消费同一候选、同一次integration、同一次§5.1重测的原始样本；不因TEST ID不同重复启动整轮采样，不复用M4历史候选的样本。各TEST仍独立断言并写各自逐测试结果/引用，原始分组不合池。",
    "核心 RSS 包含 idle host+TUI 的逐进程 VmRSS 之和，排除已明确列出的 Agent、浏览器、driver/guardian；不能把 TUI 排除，也不能用 cgroup memory.current 冒称 RSS。空项目和百万事件项目分别 idle 10 秒、100ms 采样，所有样本总和均≤150MiB；活动峰值仍遵守 M4 的 host/TUI 各≤256MiB。",
    "输入从外部 PTY 写入到屏幕出现对应改变计时；事件从事务 commit 到 TUI 对应 seq 可见计时，另保留 M4 快 SSE 观测；两种终端尺寸 80×24、180×40 及编辑/滚动/resize 子场景各≥1000 次有效样本，每组独立计算 p95≤100ms/500ms，禁止合池掩盖慢组。",
    "p95 为升序第 ceil(0.95*N) 项。原始样本携带序号、单调起止、负载、终端尺寸、candidate/environment/binary 摘要；冷启动/首次交互、慢样本不删，丢失/重复/倒序样本使结果不满足。机器参数、软件版本、fixture 摘要和全部阶段耗时随结果保留。",
    "非参考环境/竞争负载/观测缺口按 M4 逐 TEST SKIPPED，detail.reason 明确，检查退出78；有效环境里的超预算或样本错误为 FAIL，不能改成跳过或 DEGRADE。总 integration 3600秒、工作3000秒、清理300秒和调度余量300秒不放宽；加入M7负载前先测前序五阶段成本与新增路径成本，再重测完整五阶段；装不下停止并交CTO重规划，不放宽timeout或删AC。 r2：这里的integration指m4measure exclusive的一次正式运行，阶段名与上限见共同约定4；上游五项发布义务没有登记与验收时，本需求的正式结果为BLOCKED。",
    "r2：一次测量同时采集空库与百万库的idle、两种尺寸×编辑/滚动/resize的输入与事件样本；TEST-015-05、TEST-064-02与TEST-068-01/02分别判定，不因一项通过而签收另一项。Web的慢客户端限值由CR-031 r2的TEST-059-04核对（TEST-059-03是过期游标与快照重新同步），不并入这里。",
    "r2：基准新增的每条持久或分页读取列出身份键、索引与上界，在两个规模上断言EXPLAIN计划与引擎步数；调试用的语句观察只在debug构建中（CR-047），发布测量仍用交付形式的二进制。",
    "r2：ADR-042记录测量的构建不带HOH_BUILD_COMMIT，其sha256与归档内的二进制不同。任何正式测量之前先交付经审查的构建输入统一（含ADR-042的修订），使A=B=M=P成立；独立的release构建、example的特性隔离、全部摘要与同一轮五阶段保留。只有整条链成立才可直接测量归档内的二进制，被测对象改变后先前的backfill与样本作废。放宽任何一个身份约束由所有者决定，没有默认的回退。"
  ],
  "failure_modes": [
    "host/TUI RSS、输入/事件时延任一越界即 FAIL；缺任一尺寸/负载/1000样本不能 PASS。",
    "SSD/CPU/内存包络不能证明、无排他窗口或时钟/样本无效不声称性能通过；已产生 FAIL 保留。",
    "只测渲染函数、只报告均值、排除慢样本、混入 debug/不同候选结果或升级后沿用旧 PASS 均被拒。",
    "r2：身份链A=B=M=P（独立release构建、构建example之后、实际测量、同一候选build归档）有任一处缺失或不等，或示例的特性并入了被测二进制：结果不能代表交付物，不满足；链不能成立时为BLOCKED并交CTO，不改测另一份二进制继续，不沿用先前的backfill与样本。"
  ],
  "decisions": [
    "原有 150MiB/100ms/500ms、至少1000样本不变；沿用 CR-028 已批准的严格 RSS 口径，M4 证据不能代替 M7 新候选证据。",
    "测量场景细分和SSD证明按CTO于2026-11-22已采纳D3（来源见决策节）；不增Shell命令，不引入另一性能检查或放宽现有检查超时。",
    "r2：宿主存储后端的SSD证明是OQ-M7-1，由所有者或宿主管理员提供；未提供时正式性能为BLOCKED，参考值不改。"
  ],
  "doc_refs": [
    "docs/01-prd.md",
    "docs/02-functional-spec.md",
    "docs/07-algorithms.md",
    "docs/10-acceptance.md"
  ]
}
```

对应场景（各场景唯一check_id见JSON）：

<!-- fragment:scenarios:REQ-068 -->

```json
[
  {
    "id": "TEST-068-01",
    "requirement_id": "REQ-068",
    "acceptance_id": "AC-068-01",
    "check_id": "integration",
    "fixture": "满足参考 profile 和 SSD 证明的 4 vCPU/8GiB release 环境，空库与百万事件库的真实 host+TUI，固定离线回放",
    "steps": [
      "test_068_01：读取本候选同次integration的CR-028 §5.1唯一重测样本，独立断言与写本TEST结果，不另开一轮1000次采样；测试只消费M7-T05已冻结的阶段预算，超出即失败（r2）",
      "核对参考环境/SSD/排他与 release 身份",
      "两种库分别采 idle RSS，两种尺寸及各负载收满样本",
      "逐组重算 nearest-rank p95 并核对全部阈值",
      "r2：用独立的脚本从原始时钟与逐进程VmRSS重算每组的单位、样本数与分位数，再与报告逐项比较",
      "r2：测量之前核对A、B与P，测量之后核对M；四个摘要各缺一个、各改一个的隔离负例都被拒，改换被测对象后沿用先前的backfill或样本也被拒"
    ],
    "pass_criteria": [
      "每个采样时刻的 idle host+TUI RSS 总和≤150MiB；每组输入 p95≤100ms、commit到事件可见 p95≤500ms；机器/构建/负载/候选摘要和原始样本完整，任一越界或缺项不满足；r2：idle为10秒内每100ms一次的全部采样；空库与百万库、两种尺寸各自成组；报告中的单位、组名、样本数、时长、RSS与分位数由外部原始时钟和逐进程读数独立重算后逐项相等；报告记录四个二进制摘要与各自的构建输入：integration独立release构建(A)、构建测量example之后的同一二进制(B)、backfill与measure实际运行的二进制(M)、同一候选build检查封存归档内的二进制(P)，四者相等，缺任一个或不等即不满足"
    ],
    "observables": [
      "逐进程 VmRSS/身份/排除项",
      "PTY 与 commit/seq 原始时刻",
      "全部样本、环境和阶段预算记录",
      "r2：A、B、M、P四个摘要，各自的构建输入与来源记录"
    ]
  },
  {
    "id": "TEST-068-02",
    "requirement_id": "REQ-068",
    "acceptance_id": "AC-068-02",
    "check_id": "integration",
    "fixture": "80×24、180×40 的百万事件项目，含持续50ms增量合并、编辑/滚动/resize，原始输入与关键事件有唯一序号",
    "steps": [
      "test_068_02：读取本候选同次integration的CR-028 §5.1唯一重测样本，独立断言与写本TEST结果，不另开一轮1000次采样；测试只消费M7-T05已冻结的阶段预算，超出即失败（r2）",
      "按固定种子产生三类输入和有序关键事件",
      "测量产品完整路径并独立记录每组输入、commit和屏幕序号",
      "对每个尺寸/负载分别统计，核对全部序号及峰值",
      "r2：诱饵行、漏键、漏事件与少一组四种负例都使该TEST失败；同一逻辑页在两个规模下记录VM步数与全表扫描步数"
    ],
    "pass_criteria": [
      "每个尺寸/子场景单独达到输入100ms及事件500ms的p95门槛，无丢键/重复提交/关键事件丢失；冷启动及慢样本保留且不与其他尺寸/负载混池；活动 host/TUI 各≤256MiB，结束回idle总和≤150MiB；r2：两种尺寸各含编辑、滚动、resize三个子场景，每组输入与事件各≥1000个样本；键、事件与屏幕效果在采集前写定并从正确的行读取，诱饵行、漏键、漏事件、混入其他组的慢样本或没有观察到的峰值都使该组不满足；同一逻辑页在两个规模下的SQLite VM步数与全表扫描步数增长超出已审查界限即失败，返回行数相同不能抵消"
    ],
    "observables": [
      "各尺寸各负载结果",
      "输入/命令/事件序号对照",
      "固定回放序列与冷启动样本",
      "峰值与idle RSS",
      "r2：采集前写定的键、事件与目标行列表；两个规模的引擎步数与EXPLAIN计划"
    ]
  },
  {
    "id": "TEST-068-03",
    "requirement_id": "REQ-068",
    "acceptance_id": "AC-068-03",
    "check_id": "integration",
    "fixture": "同一性能驱动的隔离负例环境，分别缺SSD证据、破坏资源限制、竞争锁占用、引入未登记负载，以及有效环境下真实超时",
    "steps": [
      "test_068_03：在受控设施中逐项改变准入条件，保留正对照",
      "有效参考条件中触发超预算负例",
      "核对生产驱动的判定及清理，不篡改正式参考清单",
      "r2：外部时钟夹住真实超时；78、FAIL与NO_TESTS的3三种退出各有一例，互不代替"
    ],
    "pass_criteria": [
      "前四类未满足参考条件时逐项 SKIPPED、reason 明确、退出78且无正式性能 PASS；有效环境超阶段或超阈值保留 FAIL/非零，不被重复执行覆盖；无 DEGRADED；退出3仍仅表示既有 NO_TESTS；r2：真实超时由外部时钟夹住，显示的原因、阶段与用时等于注入的原因与外部读数；SSD证明缺失属于前四类，不写成PASS也不写成FAIL"
    ],
    "observables": [
      "准入输入/原因及退出码",
      "原始阶段时长和首失败",
      "锁、资源树和清理证明"
    ]
  },
  {
    "id": "TEST-068-04",
    "requirement_id": "REQ-068",
    "acceptance_id": "AC-068-04",
    "check_id": "integration",
    "fixture": "保留全部原始样本的测量报告，以及独立构造的1000样本统计边界数据",
    "steps": [
      "test_068_04：用独立期望值核对等于与超过阈值的统计边界",
      "对隔离报告副本施加五种损坏",
      "用同一结果校验路径拒绝负例，保留原始未修改数据",
      "r2：手工写出第950项与阈值两侧的期望，再解析真实报告；期望值不经过被测的统计代码"
    ],
    "pass_criteria": [
      "统计边界准确取第950项，恰等阈值通过、大于阈值失败；五种不完整/不一致输入均拒绝，统计负例不冒充产品性能；最终报告的每组值可由原始记录重算且无跨候选复用；r2：边界数据的期望值由手工给出，不由被测的统计代码得出；真实报告与手工输入并排解析，界面上显示的性能数字用同一比较"
    ],
    "observables": [
      "统计边界夹具及独立期望",
      "样本摘要/序号完整性",
      "损坏报告与拒绝理由"
    ]
  }
]
```

### REQ-069 · 交付真实性（5 条 AC）

<!-- fragment:requirement:REQ-069 -->

```json
{
  "id": "REQ-069",
  "category": "NFR",
  "priority": "P1",
  "milestone": "M7",
  "title": "交付真实性",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "明确哪些测试真实、模拟、跳过；未通过绝不称生产完成",
  "acceptance": [
    {
      "id": "AC-069-01",
      "given": "生产交付审计器、同候选真实执行记录和显式标注的隔离完整/不完整证据夹具",
      "when": "经traceability的test_069_01测试生成交付汇总，并逐项对照原始执行、逐TEST行、计划mode与未运行原因",
      "then": "所有REQ/AC/TEST/check及原始引用可追溯，product/live/mock与SKIPPED/NOT_RUN/BLOCKED含原因且不混淆；缺记录、模拟冒充live、退出0但缺断言、先FAIL后PASS等负例不满足；真实候选缺任一v1项时汇总明确未完成；r2：审计只读一个持久的(C,V)的发布成员，增量记录与其他V单列为历史；成员清单的次序、路径、记录id、摘要与scope随结论保存，traceability在其余required记录与两份独立报告入库之后最后运行，自己的封存由门禁核对；丢失的结果、未了结的收取、断开的账本与任何scope的完整性INVALID都使汇总为未完成并写明原因；started的十一例逐一核对：未启动、退出127、未超时、没有产物且记录时长与起止差都是5秒为FAIL，原因NOT_STARTED，没有结论，从不足以发布；记录1秒而起止差6秒、记录6秒而起止差1秒、缺started、started类型错误、未启动而退出码不是127、未启动而超时、未启动而带产物各为INVALID；已启动并退出127为普通FAIL，不标NOT_STARTED；同一检查先合法未启动后PASS的检查级结论可为PASS，先已启动127后PASS为FLAKY；检查块、diff与摘要按登记的身份核对；性能测量的四个二进制摘要（独立release构建、构建example之后、实际测量、同一候选build归档）由封存的记录重新核对，缺失或不等即未完成；报告中的每个值等于独立期望值或写明缺失原因",
      "test_id": "TEST-069-01"
    },
    {
      "id": "AC-069-02",
      "given": "本冻结候选真实build检查产出的release bundle与其构建工具输出、资源/Web/SBOM/notice清单，以及独立副本",
      "when": "核对归档和安装后的版本/摘要；在副本分别替换旧二进制、错资源、缺Web资产、缺SBOM/notice、使用另一执行重建包",
      "then": "正例的构建提交、tree、锁文件与真实工具输出可追溯，包内必需资产齐全且摘要/版本一致，release hash等于build声明产物；所有替换/缺失/来源不符均被拒，拒绝保留实际差异，不靠文件名或版本字符串单独判定；r2：归档取自同一scope中本候选build检查已封存的记录，该检查先于deployment运行，找不到记录即失败、不自行重建；归档在没有开发检出、没有固定home的全新来宾中按已安装的说明逐条执行，hoh/manifest.json、hoh/web/manifest.json、内嵌资源引用、声明与SBOM逐文件相符；出现开发机路径或只有开发者可见的链接即失败；--version与各界面显示的版本身份等于build清单",
      "test_id": "TEST-069-02"
    },
    {
      "id": "AC-069-03",
      "given": "当前候选C已有检查和报告，隔离仓库可生成源码/规格/环境/计划改变后的C2及合并后提交",
      "when": "分别把C的记录作为C2或合并提交的当前证据，再损坏一个ArtifactRef；最后查询历史记录",
      "then": "所有跨候选/规格/环境/计划/提交引用及摘要损坏都不能计当前验收，历史仍可查并标stale/invalid；新候选需要重新执行检查，汇总不能只按文件路径或最后PASS复用；r2：合并后的最终提交F冻结为新的C'并以新的V'重新执行全部required检查，tree与PR头相同也不沿用；预期与实际的父提交分别记录，父提交过期的CI被拒；核验checkout按CR-031 C26、C27登记、保留并按身份删除，删除后导出物与冻结输入仍可读；releases行、发布清单与run.result关联同一candidate_id；PR头的记录与它的V逐字节保留，重新打开时带历史标签，模型、占用、费用、活动与耗时仍取该身份当时的值",
      "test_id": "TEST-069-03"
    },
    {
      "id": "AC-069-04",
      "given": "生产发布导出器的v1完整夹具、仅三插件合规降级夹具、v0.1夹具及真实候选的未齐全汇总",
      "when": "分别缺soak/平台/独立QA或Review、使QA与开发共用原生会话、给required项降级、加入critical/high，再写入模型自称COMPLETED",
      "then": "只在完整v1证据且门禁通过时导出COMPLETED；三插件合规降级为COMPLETED_DEGRADED；v0.1保持INTERIM_RELEASED；各负例和实际未齐候选不完成，模型claim不改变状态；会话独立按CR-029原生身份核对；r2：最终完成（COMPLETED或合规的COMPLETED_DEGRADED）只由python3 tools/release_gate.py --manifest <path>对profile=v1的清单给出；v0.1正对照用自己的清单，通过时为INTERIM_RELEASED，不算最终完成；拒绝时门禁以非零退出，只在标准错误写出status与error，没有release_status，缺项与原因从该输出与原始证据读取；漏列丢失的build结果、缺disk_space或LOW_SPACE、缺必需单元格、账本head不延伸的清单各自被拒；started的十一例逐一核对：未启动、退出127、未超时、没有产物且记录时长与起止差都是5秒为FAIL，原因NOT_STARTED，没有结论，从不足以发布；记录1秒而起止差6秒、记录6秒而起止差1秒、缺started、started类型错误、未启动而退出码不是127、未启动而超时、未启动而带产物各为INVALID；已启动并退出127为普通FAIL，不标NOT_STARTED；同一检查先合法未启动后PASS的检查级结论可为PASS，先已启动127后PASS为FLAKY；前九例的记录列入清单时门禁逐一拒绝并给出各自的原因，FLAKY的检查不导出完成；导出报告中的状态、缺项原因、部分费用与模型归属等于手写期望，模型自称的完成不改变任何一项",
      "test_id": "TEST-069-04"
    },
    {
      "id": "AC-069-05",
      "given": "已安装的本候选 build（被测的 HoH）、真实 host 与受控的公开生产者输入；host 管理的是一个隔离的工程项目，该项目自己的候选、发布证据与发布判定都是明确标注的夹具，不是 HoH 本次 (C,V) 的记录。夹具是三个 Run 的发布历史：甲，同一候选的 V1 没有结论，新建的 V2 尚未齐全；乙，同一候选的 V1 有 FAIL 且登记的 Issue 没有解决，新建的 V2 各项检查都通过；丙，同样的失败已经返工为新提交与新候选，新候选的 V 尚未齐全。各 Run 都有增量记录，另有已被取代的 Attempt 的迟到事实、部分已知的费用与缺失的用量；启动前写定、带版本的手工期望表",
      "when": "分三个阶段读取，每个阶段固定自己的水位：H1 为初始状态；H2 在重启 host、重新连接并注入迟到的事实之后；H3 在甲的 V2 与丙的新候选各自补齐并经该项目的发布判定之后。每个阶段都从浏览器的 Quality、Timeline、History 与真实 PTY 的对应视图读出交付状态及其依据，并导出交付报告，三者取同一个水位",
      "then": "每个显示值、标签、范围与缺失原因逐格等于期望表，同一阶段内导出的报告与两端在该阶段的水位一致，期望值按阶段各自写定；V1 的失败与增量的通过只作为历史或其他范围显示，不成为 V2 的检查结论；甲：V2 未齐全时两端都显示未完成与全部缺项，补齐并经该项目的发布判定后才改为通过，V1 仍是历史；乙：V2 各项都通过，两端仍显示未完成与未解决的 Issue 及其来源 V1，换 V 不解除阻断；丙：新候选只凭自己的完整证据在补齐后通过，原候选的失败与判定作为历史保留，不改写；测试不读取也不等待 HoH 本次 (C,V) 的门禁结论；迟到的事实不改变当前的模型、占用、费用、活动与耗时；单位错误、显示在错误的行或职位、隐藏节点、前缀数字、过期的重复项、漏一格、host 与两端共用同一个错误值七种反例都使测试失败",
      "test_id": "TEST-069-05"
    }
  ],
  "behavior": [
    "交付汇总逐 REQ/AC/TEST/check 列出 candidate/spec/environment/test_plan/执行记录/原始工件及摘要，区分 product、live、mock/fault-injection 子场景和未运行原因；计划 mode 来自冻结计划，fixture不能改名为live，空证据/模型总结/进程退出0都不能代替验收。",
    "发布状态只由当前候选的 v1 全量门禁产生；70项需求、14项required checks、独立QA/Review、soak与原始产物齐全才可 COMPLETED；仅 CR-001 三插件的合规降级才可 COMPLETED_DEGRADED；v0.1 为 INTERIM_RELEASED，不算最终完成。 r2：本条的“发布状态”指最终完成的判定；v0.1的正对照由它自己的清单给出INTERIM_RELEASED，两者互不代替。",
    "build 交付归档的二进制由构建工具实际输出路径提供；记录构建输入提交/tree/锁文件/工具链与二进制/资源/Web资产/SBOM/notice的摘要，归档本身的release hash来自同候选build执行。不能猜 target 路径、从旧目录挑可执行文件或用另一次deployment重建包顶替本次build产物。",
    "交付文档的安装/配置/升级/回滚命令与实际执行记录对应；只宣称已验证平台。用户可由摘要清单核对下载/安装包、运行版本和内置资源。缺资产、版本不一致或引用断链明确不满足。",
    "源码/规格/环境/检查计划或合并后提交变化，旧证据只留历史、不计新候选通过；保留同候选首失败与 FLAKY，不能选最后一次 PASS 或手工改汇总。实际报告使用生产审计与导出路径；负例构造在独立副本，不能修改冻结待发布产物。",
    "r2：发布证据、账本与封存的次序按共同约定9–11消费M5-T02、M5-T07的实现；审计不另建索引或判定，遇到损坏的成员即拒绝，不过滤后继续。",
    "r2：交付状态在界面上的显示与导出的报告都由同一独立期望表核对；host、API与界面一致不作为正确的证据。Quality、Timeline与History页由M6交付，本需求只核对交付事实，不增加控件。"
  ],
  "failure_modes": [
    "mock冒充live、缺执行/原始记录、摘要不符、未知被写成0或PASS、失败历史被过滤：报告不满足且不能完成。",
    "旧二进制/错资源/Web缺失/SBOM或notice缺失/发布包不是本候选build输出：拒绝交付真实性结论。",
    "v0.1、独立报告交付完成、开发自测或bundle通过被写成v1完成：拒绝；非插件required项不能降级。",
    "r2：以PR头、旧V、增量记录或同名重建的归档顶替最终提交的证据，或在自己封存之前声称已核对自己的记录：拒绝。"
  ],
  "decisions": [
    "保持 CR-017/ADR-027 移交：TEST-069-01 在 tests/bundle 中以 test_069_01 命名，并由 traceability 自测发现；TEST-069-02经deployment验证真实归档/安装，TEST-069-03/04经integration验证Runtime的失效与发布导出；各自沿check实际测试target，不增加traceability的自测ID。",
    "traceability 与 independent-* 的 argv 在 M7-T02 仅将已有profile参数从v0.1换成v1，保留检查名、mode、超时和既有产物；这是已批准移交，驱动修改随实现，M7-T01仅细化规格。",
    "真实性测试可用显式标注的隔离证据夹具覆盖拒绝分支；正例核验本候选的真实build包和生产导出器。产品发布仍须最终真实全量证据，不把夹具门禁PASS当HoH发布。",
    "r2：TEST-069-05经web-e2e执行，同一测试在同一H读取真实PTY；web-e2e的归属仍为M6-T02，timeout与产物不变。TEST-069-01由traceability的Python自测核对交付报告（该检查另外只为TEST-032-01运行一步Rust产品导出）；界面断言复用web-e2e的真实浏览器设施，不在traceability中另建。",
    "r2：正式tui-pty的双平台驱动、交集与每平台证据由M7-T02交付，检查归属仍为M1-T08；D10的收取由M7-T04完成。"
  ],
  "doc_refs": [
    "docs/10-acceptance.md",
    "docs/21-spec-governance.md",
    "docs/adr/ADR-010.md",
    "docs/adr/ADR-027.md",
    "docs/adr/ADR-029.md"
  ]
}
```

对应场景（各场景唯一check_id见JSON）：

<!-- fragment:scenarios:REQ-069 -->

```json
[
  {
    "id": "TEST-069-01",
    "requirement_id": "REQ-069",
    "acceptance_id": "AC-069-01",
    "check_id": "traceability",
    "fixture": "生产交付审计器、同候选真实执行记录和显式标注的隔离完整/不完整证据夹具",
    "steps": [
      "tests/bundle中的test_069_01调用生产审计/导出路径而非复写规则",
      "正对照与缺记录/错mode/空断言/FLAKY变体逐项核对",
      "输出本候选实际汇总，与原始记录逐项相等核查",
      "r2：增加丢失结果、seal_deferred未了结、三种断链、另一V的PASS补缺，以及四个二进制摘要任一缺失或不等的负例",
      "r2：以独立期望表逐字段比较本测试导出的报告；traceability自己的封存与该(C,V)正式导出的字节不在本测试中断言，由M7-T04在封存之后用同一期望表比较",
      "r2：started的必需单元格共十一个：S1合法未启动（两项时长都是5秒）、S2记录1秒而起止差6秒、S3记录6秒而起止差1秒、S4缺started、S5 started类型错误、S6未启动而退出码错误、S7未启动而超时、S8未启动而带产物、S9已启动并退出127、S10先S1后PASS、S11先S9后PASS；逐个核对状态与原因（NOT_STARTED、INVALID、普通FAIL，检查级的PASS与FLAKY）；逐一删去一个单元格，每次都写出本TEST的FAIL覆盖行并以非零退出"
    ],
    "pass_criteria": [
      "所有REQ/AC/TEST/check及原始引用可追溯，product/live/mock与SKIPPED/NOT_RUN/BLOCKED含原因且不混淆；缺记录、模拟冒充live、退出0但缺断言、先FAIL后PASS等负例不满足；真实候选缺任一v1项时汇总明确未完成；r2：审计只读一个持久的(C,V)的发布成员，增量记录与其他V单列为历史；成员清单的次序、路径、记录id、摘要与scope随结论保存，traceability在其余required记录与两份独立报告入库之后最后运行，自己的封存由门禁核对；丢失的结果、未了结的收取、断开的账本与任何scope的完整性INVALID都使汇总为未完成并写明原因；started的十一例逐一核对：未启动、退出127、未超时、没有产物且记录时长与起止差都是5秒为FAIL，原因NOT_STARTED，没有结论，从不足以发布；记录1秒而起止差6秒、记录6秒而起止差1秒、缺started、started类型错误、未启动而退出码不是127、未启动而超时、未启动而带产物各为INVALID；已启动并退出127为普通FAIL，不标NOT_STARTED；同一检查先合法未启动后PASS的检查级结论可为PASS，先已启动127后PASS为FLAKY；检查块、diff与摘要按登记的身份核对；性能测量的四个二进制摘要（独立release构建、构建example之后、实际测量、同一候选build归档）由封存的记录重新核对，缺失或不等即未完成；报告中的每个值等于独立期望值或写明缺失原因"
    ],
    "observables": [
      "traceability-report.json与逐TEST结果",
      "生产交付报告及原始ArtifactRef",
      "显式fixture标记和变体拒绝原因",
      "r2：成员清单及其摘要、账本path与head、期望表与逐字段判定"
    ]
  },
  {
    "id": "TEST-069-02",
    "requirement_id": "REQ-069",
    "acceptance_id": "AC-069-02",
    "check_id": "deployment",
    "fixture": "本冻结候选真实build检查产出的release bundle与其构建工具输出、资源/Web/SBOM/notice清单，以及独立副本",
    "steps": [
      "deployment中的test_069_02读取本候选build执行声明的真实包和机器清单",
      "在隔离目录验证安装产物身份，再生成逐项损坏变体",
      "由生产交付审计逻辑核对原包与负例",
      "r2：从M5-T08的设施取全新来宾，移除开发检出与固定home后按已安装的文档逐条执行；植入工作站路径与只有开发者可见的链接作负例"
    ],
    "pass_criteria": [
      "正例的构建提交、tree、锁文件与真实工具输出可追溯，包内必需资产齐全且摘要/版本一致，release hash等于build声明产物；所有替换/缺失/来源不符均被拒，拒绝保留实际差异，不靠文件名或版本字符串单独判定；r2：归档取自同一scope中本候选build检查已封存的记录，该检查先于deployment运行，找不到记录即失败、不自行重建；归档在没有开发检出、没有固定home的全新来宾中按已安装的说明逐条执行，hoh/manifest.json、hoh/web/manifest.json、内嵌资源引用、声明与SBOM逐文件相符；出现开发机路径或只有开发者可见的链接即失败；--version与各界面显示的版本身份等于build清单"
    ],
    "observables": [
      "build执行记录、构建工具JSON路径",
      "二进制/资源/Web/SBOM/notice/归档摘要与安装版本",
      "损坏变体审计记录",
      "r2：build封存记录的id与摘要、来宾镜像身份、逐条命令与退出码、逐文件清单比较"
    ]
  },
  {
    "id": "TEST-069-03",
    "requirement_id": "REQ-069",
    "acceptance_id": "AC-069-03",
    "check_id": "integration",
    "fixture": "当前候选C已有检查和报告，隔离仓库可生成源码/规格/环境/计划改变后的C2及合并后提交",
    "steps": [
      "integration中的test_069_03生成身份不同但名称相同的隔离候选",
      "逐维复用旧证据并调用生产审计路径",
      "核对当前拒绝与历史保留，并确认首失败未删除",
      "r2：同tree与不同tree的F各一例，加上父提交过期的CI、复制或改名的旧记录、核验checkout在登记前后与删除前后的状态",
      "r2：F冻结后重新打开C与它的V，核对历史标签与当时的值"
    ],
    "pass_criteria": [
      "所有跨候选/规格/环境/计划/提交引用及摘要损坏都不能计当前验收，历史仍可查并标stale/invalid；新候选需要重新执行检查，汇总不能只按文件路径或最后PASS复用；r2：合并后的最终提交F冻结为新的C'并以新的V'重新执行全部required检查，tree与PR头相同也不沿用；预期与实际的父提交分别记录，父提交过期的CI被拒；核验checkout按CR-031 C26、C27登记、保留并按身份删除，删除后导出物与冻结输入仍可读；releases行、发布清单与run.result关联同一candidate_id；PR头的记录与它的V逐字节保留，重新打开时带历史标签，模型、占用、费用、活动与耗时仍取该身份当时的值"
    ],
    "observables": [
      "候选清单与各身份摘要",
      "生产审计拒绝理由",
      "历史/当前报告对照",
      "r2：预期与实际的父提交、C'与V'、核验checkout的登记与删除记录、releases与run.result的关联"
    ]
  },
  {
    "id": "TEST-069-04",
    "requirement_id": "REQ-069",
    "acceptance_id": "AC-069-04",
    "check_id": "integration",
    "fixture": "生产发布导出器的v1完整夹具、仅三插件合规降级夹具、v0.1夹具及真实候选的未齐全汇总",
    "steps": [
      "integration中的test_069_04分别执行完整/插件降级/v0.1正对照",
      "逐项缺失、身份冲突、required降级和issue负例",
      "核对真实候选的输出与release_gate一致，夹具结果单列",
      "r2：清单负例各一：漏列丢失的build、缺disk_space、LOW_SPACE、缺单元格、账本head不延伸；另有14项检查各缺一项与REQ-051、067–070各自被标降级的负例",
      "r2：真实候选与最终门禁输出的比较只在M7-T04完成，本测试不假设它已存在",
      "r2：started的必需单元格共十一个：S1合法未启动（两项时长都是5秒）、S2记录1秒而起止差6秒、S3记录6秒而起止差1秒、S4缺started、S5 started类型错误、S6未启动而退出码错误、S7未启动而超时、S8未启动而带产物、S9已启动并退出127、S10先S1后PASS、S11先S9后PASS；前九个逐一作为清单中的记录交给门禁并核对拒绝原因，S10、S11经Runtime的检查历史核对检查级结论；逐一删去一个单元格，每次都写出本TEST的FAIL覆盖行并以非零退出",
      "r2：v0.1正对照用profile=v0.1的清单，v1的两个正对照各用自己的清单；每个拒绝都核对退出码、标准错误中的error与原始证据，不读取不存在的release_status"
    ],
    "pass_criteria": [
      "只在完整v1证据且门禁通过时导出COMPLETED；三插件合规降级为COMPLETED_DEGRADED；v0.1保持INTERIM_RELEASED；各负例和实际未齐候选不完成，模型claim不改变状态；会话独立按CR-029原生身份核对；r2：最终完成（COMPLETED或合规的COMPLETED_DEGRADED）只由python3 tools/release_gate.py --manifest <path>对profile=v1的清单给出；v0.1正对照用自己的清单，通过时为INTERIM_RELEASED，不算最终完成；拒绝时门禁以非零退出，只在标准错误写出status与error，没有release_status，缺项与原因从该输出与原始证据读取；漏列丢失的build结果、缺disk_space或LOW_SPACE、缺必需单元格、账本head不延伸的清单各自被拒；started的十一例逐一核对：未启动、退出127、未超时、没有产物且记录时长与起止差都是5秒为FAIL，原因NOT_STARTED，没有结论，从不足以发布；记录1秒而起止差6秒、记录6秒而起止差1秒、缺started、started类型错误、未启动而退出码不是127、未启动而超时、未启动而带产物各为INVALID；已启动并退出127为普通FAIL，不标NOT_STARTED；同一检查先合法未启动后PASS的检查级结论可为PASS，先已启动127后PASS为FLAKY；前九例的记录列入清单时门禁逐一拒绝并给出各自的原因，FLAKY的检查不导出完成；导出报告中的状态、缺项原因、部分费用与模型归属等于手写期望，模型自称的完成不改变任何一项"
    ],
    "observables": [
      "门禁输入/输出、profile与release_status；拒绝时的退出码、标准错误与对应的原始证据（r2）",
      "独立会话身份及原始报告",
      "交付报告的mock/product/live分类"
    ]
  },
  {
    "id": "TEST-069-05",
    "requirement_id": "REQ-069",
    "acceptance_id": "AC-069-05",
    "check_id": "web-e2e",
    "fixture": "已安装的本候选 build（被测的 HoH）、真实 host 与受控的公开生产者输入；host 管理的是一个隔离的工程项目，该项目自己的候选、发布证据与发布判定都是明确标注的夹具，不是 HoH 本次 (C,V) 的记录。夹具是三个 Run 的发布历史：甲，同一候选的 V1 没有结论，新建的 V2 尚未齐全；乙，同一候选的 V1 有 FAIL 且登记的 Issue 没有解决，新建的 V2 各项检查都通过；丙，同样的失败已经返工为新提交与新候选，新候选的 V 尚未齐全。各 Run 都有增量记录，另有已被取代的 Attempt 的迟到事实、部分已知的费用与缺失的用量；启动前写定、带版本的手工期望表",
    "steps": [
      "test_069_05：写定期望表及其摘要，再启动host并经真实适配器的生产路径送入受控输入",
      "阶段一固定H1：读出浏览器排版后的可见文字与可访问名称，再读同一H1的PTY解码单元格，并导出交付报告；甲、乙、丙各一格",
      "阶段二：重启host并重新连接，注入迟到的事实，固定H2再读；阶段三：补齐甲的V2与丙的新候选并经该项目的发布判定，固定H3再读；乙在三个阶段都保持阻断",
      "逐一注入七种反例，核对每种都使测试失败；少一格写出FAIL覆盖行"
    ],
    "pass_criteria": [
      "每个显示值、标签、范围与缺失原因逐格等于期望表，同一阶段内导出的报告与两端在该阶段的水位一致，期望值按阶段各自写定；V1 的失败与增量的通过只作为历史或其他范围显示，不成为 V2 的检查结论；甲：V2 未齐全时两端都显示未完成与全部缺项，补齐并经该项目的发布判定后才改为通过，V1 仍是历史；乙：V2 各项都通过，两端仍显示未完成与未解决的 Issue 及其来源 V1，换 V 不解除阻断；丙：新候选只凭自己的完整证据在补齐后通过，原候选的失败与判定作为历史保留，不改写；测试不读取也不等待 HoH 本次 (C,V) 的门禁结论；迟到的事实不改变当前的模型、占用、费用、活动与耗时；单位错误、显示在错误的行或职位、隐藏节点、前缀数字、过期的重复项、漏一格、host 与两端共用同一个错误值七种反例都使测试失败"
    ],
    "observables": [
      "期望表与受控输入的摘要",
      "生产者记录，以及每个阶段的水位、HTTP与SSE响应、同一水位的PTY原始字节与可见DOM文字",
      "导出的交付报告与逐格判定",
      "七种反例的失败输出",
      "三个Run的候选、V、Issue与该项目发布判定的记录，及其夹具标记；被测HoH的安装摘要单独记录"
    ]
  }
]
```

### REQ-070 · 长期维护与升级（4 条 AC）

<!-- fragment:requirement:REQ-070 -->

```json
{
  "id": "REQ-070",
  "category": "NFR",
  "priority": "P1",
  "milestone": "M7",
  "title": "长期维护与升级",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "锁版本+固定回归任务；每次变更跑对照；不在活跃run自动升级",
  "acceptance": [
    {
      "id": "AC-070-01",
      "given": "支持平台上的旧/新版本安装包、版本锁与固定回归任务集，分别改变Adapter/Prompt/调度策略的三个受控版本对",
      "when": "对每个版本对分别运行相同回归任务并生成升级比较报告",
      "then": "每次变更都有旧新版本/锁/配置/任务集摘要和独立真实执行记录，覆盖集相等、差异逐项列出受影响AC、预期/实测值、原因与证据引用，任何缺项/回归/未知都不冒称通过；报告保留原始失败，测试模式清楚，旧PASS不满足新候选；r2：新旧两侧都与同一组独立审查过的期望值比较（已知的模型、用量与外部计时），旧版的输出不作为新版的期望；另有两个分支受同一条被撤回的依赖影响的例子：只登记一个共同阻断，由一次已授权的主线改动更新锁与兼容摘要，其他分支在此期间暂停改动该依赖；主线修复验证之后，各分支在写租约下把主线merge进来：新提交的第一父为原分支头，原有历史保留，没有rebase、改写历史或force push；随后各自重新冻结、完整重验并逐项比较新旧回归",
      "test_id": "TEST-070-01"
    },
    {
      "id": "AC-070-02",
      "given": "活跃Run定义为runs.state除CANCELLED、FAILED、COMPLETED以外的全部状态：CREATED/DISCOVERING/SPECIFYING/READY/RUNNING/VERIFYING/PAUSE_REQUESTED/PAUSED/WAITING_EXTERNAL/BLOCKED/CANCEL_REQUESTED/INCOMPLETE，逐态有版本快照的矩阵包含PAUSE_REQUESTED与CANCEL_REQUESTED，至少一例有在途Attempt或未决effect",
      "when": "检测到更新并触发自动更新路径/维护请求，再重启host并查询同一Run",
      "then": "上述全部非终态均满足：自动更新不替换活跃Run的binary/CLI/Prompt/Skill/插件/调度版本；维护请求因任一非终态Run被拒，拒绝消息列出全部阻塞Run的run_id/当前state及“完成或取消这些Run后重试”的处理方法；用户文档明确全部非终态（包括CREATED/READY/INCOMPLETE）均有意阻塞，并说明如何查到这些Run及经现有流程完成或取消；实际完成或取消全部阻塞Run后，仍须确认无在途Attempt/未决effect/写租约才可维护，不能只因收到取消请求就放行，重启后快照和原Attempt绑定保持；显式checkpoint换绑仍走原契约，不借维护改写快照；r2：拒绝在真实的维护入口读出，其中每个阻塞Run的run_id、state与处理方法等于手写清单，不多不少；当前与待生效的模型和资源版本在换绑、取消与重启前后等于期望表",
      "test_id": "TEST-070-02"
    },
    {
      "id": "AC-070-03",
      "given": "无活跃Run/Attempt/未决effect/写租约的隔离旧版本安装，包含DB/WAL/对象与可核验备份",
      "when": "在两种支持Ubuntu上进行正常升级，并在独立副本于迁移与切换边界失败/取消后恢复",
      "then": "正常升级保留权威事件/seq/引用对象、版本一致且健康检查与固定回归通过；核对已登记systemd用户单元的ExecStart解析到新版本二进制，通过该单元重启一次，MainPID对应的实际映像/版本/摘要等于新包且重启后仍健康；失败/取消不留下伪成功或半切换，旧版本或经校验备份可恢复，数据/hash/完整性前后核对；无自动删除失败记录或用户数据；r2：备份含固定的对象、待收取记录与执行账本，恢复不覆盖仍在的账本、不截短其字节；恢复后显示的活动、时间与用量等于升级前的期望历史，只增加新观察到的事实",
      "test_id": "TEST-070-03"
    },
    {
      "id": "AC-070-04",
      "given": "已升级的新schema数据、真实旧binary、有效与损坏两类备份，以及原生CLI/资源版本漂移夹具",
      "when": "尝试旧binary直接打开新数据，再按恢复文档使用有效/损坏备份；检测一次CLI/资源漂移",
      "then": "不兼容旧binary拒绝且不改新数据，损坏备份拒绝并保留现场；有效备份按既有恢复边界成功且数据/版本一致；漂移有实际版本与兼容诊断，不静默升级或宣称通过；所有操作只触及本次登记路径；r2：doctor与状态页显示的CLI版本与原生格式审查状态等于独立固定的兼容矩阵；未审查的格式在live运行之前被拒，格式变化意味着新的绑定与新的运行，soak中途不升级",
      "test_id": "TEST-070-04"
    }
  ],
  "behavior": [
    "Adapter/原生CLI/Prompt/Skill/调度策略、产品版本、锁文件与必要配置都有可复核的版本或摘要；Run使用冻结配置和资源版本，实际启动版本与兼容矩阵核对。升级候选的版本差异显式记录，不能把unknown补成当前最新。",
    "每次改变Adapter/Prompt/调度策略，使用同一组固定且有版本的回归任务在升级前后分别执行，保留版本、命令、结果/原始记录、AC覆盖、时延及未知用量；比较差异，不以两次都退出0作成功。两边源和证据独立绑定，旧成功不作为新候选通过。",
    "活跃Run定义为runs.state除CANCELLED、FAILED、COMPLETED以外的全部状态：CREATED/DISCOVERING/SPECIFYING/READY/RUNNING/VERIFYING/PAUSE_REQUESTED/PAUSED/WAITING_EXTERNAL/BLOCKED/CANCEL_REQUESTED/INCOMPLETE；矩阵逐态覆盖并至少明确观察PAUSE_REQUESTED与CANCEL_REQUESTED；不在其间自动替换二进制、底座CLI、Prompt/Skill、插件或调度快照。允许显式安全点的角色交接仍按REQ-019/047，不等于自动升级；不重写已持久Run快照或旧Attempt资源。 CTO于2026-11-22确认全部非终态均有意阻止维护，CREATED/READY/INCOMPLETE也不例外；维护拒绝必须列全run_id与当前state，用户文档（docs/11部署升级、docs/12用户指南）说明如何定位阻塞Run并通过现有流程完成或取消后重试。仅暂停、等待、客户端退出或Cancel被接受但仍处于CANCEL_REQUESTED都不解除阻塞；全部Run终结后仍须检查Attempt/effect/写租约条件。",
    "升级由用户或已授权维护动作在无活跃Run、无在途Attempt及未决effect/写租约的维护边界执行；先核对并备份，再迁移/健康检查，成功才切换。失败/取消保留旧可用版本与完整备份并记录下一步；若新schema不可被旧binary读取，拒绝直接降级，走经过验证的备份恢复，不能丢数据硬降schema。 正常升级后由祖先M2-T14提供的systemd用户单元重启，核对单元/ExecStart实际解析路径、MainPID运行映像与新包摘要及健康，不用手工启动替代单元证明。",
    "新旧版本对照与恢复覆盖官方支持的Ubuntu 24.04/26.04 x86_64；文档写实际执行命令与边界。暂时无法获取旧版本/认证或环境时标NOT_RUN/BLOCKED，不能用mock升级代替部署证据；只操作登记的测试安装和数据。",
    "与M6和REQ-069共享M7-T01应用时检查计划中的deployment.timeout_seconds；按共同约定8先测成本并冻结完整矩阵分段预算，任何变更只按CR-031 C12先实测再由CTO决定，M7不自行调整、不删AC。test_070_01..04纳入NO_TESTS必需集，任一缺实际通过记录不能退出0。",
    "OPEN - owner decision OQ-M7-3（r2）：REQ-047的AC-047-03要求在Run处于RUNNING时把已安装的v1升级到v2并重启用户单元；本需求的D9要求任一非终态Run都阻塞升级与维护。两项义务都保留。PROPOSED, pending owner（lead的建议，四点都未采纳）：(1)用户自己对一个发布包运行安装器并重启自己的用户单元，是AC-047-03的显式路径，运行中的host在重启前留在旧版本，已开始的职位在下一个checkpoint前仍用旧资源版本；(2)D9约束自动更新与经HoH维护入口发起的恢复、迁移、切换与回滚；(3)需要schema迁移的新版本不在(1)之内，迁移是D9的维护步骤，有任何非终态Run时新的host不迁移，并列出阻塞的Run与出路；(4)M5的在线一致性备份没有破坏性步骤，在Run期间仍允许，恢复、迁移、切换与回滚属D9。所有者决定之前不实现其中任何一种取舍。",
    "r2：两个平台的来宾、镜像、overlay与清理都用M5-T08的设施；升级对照的旧包是真实交付过的包，TEST-047-03的合成v2不作为旧产品。"
  ],
  "failure_modes": [
    "实际CLI/资源版本漂移、兼容性未知或锁文件缺失：明确诊断，按既有COMPAT_UNVERIFIED等规则阻塞，不能静默采用。",
    "回归任务缺失/旧新集合不等/已有失败被覆盖/活跃Run自动升级：不满足。",
    "迁移失败、中止、备份不完整、旧binary不兼容新schema：不宣称升级成功；保留恢复材料，不删除用户数据。",
    "r2：以旧版输出作新版的期望、把TEST-047-03的正向升级或D9的任一拒绝格删去、恢复时覆盖或截短账本：不满足。"
  ],
  "decisions": [
    "维护入口复用已有安装器/资源管理与维护流程，不增加hoh upgrade等Shell子命令；沿REQ-044/063的备份恢复能力，具体文件布局/操作出口须与M5/M6应用结果重核（D4）。",
    "不改变REQ-019的显式checkpoint换绑与REQ-047的资源升级选择；本需求禁止静默自动切换，保留已授权显式行为。",
    "r2：共同上游失效的单一owner调度归CR-031 r2的REQ-065；本需求只交付受控的锁与兼容摘要更新、各分支在写租约下merge主线修复（第一父为原分支头，不rebase、不改写历史、不force push，CR-031 r2的C8）、各自重新冻结与完整重验、新旧回归比较。外部有权者以rebase方式合并PR之后对最终提交的重新绑定属AC-069-03，不在此列。"
  ],
  "doc_refs": [
    "docs/14-resilience.md",
    "docs/15-prompts-skills-memory.md",
    "docs/10-acceptance.md",
    "docs/adr/ADR-009.md",
    "docs/adr/ADR-020.md",
    "docs/adr/ADR-030.md",
    "docs/11-deployment.md",
    "docs/adr/ADR-034.md"
  ]
}
```

对应场景（各场景唯一check_id见JSON）：

<!-- fragment:scenarios:REQ-070 -->

```json
[
  {
    "id": "TEST-070-01",
    "requirement_id": "REQ-070",
    "acceptance_id": "AC-070-01",
    "check_id": "deployment",
    "fixture": "支持平台上的旧/新版本安装包、版本锁与固定回归任务集，分别改变Adapter/Prompt/调度策略的三个受控版本对",
    "steps": [
      "test_070_01：在隔离安装根构建/安装可核验的旧新版本",
      "三个变更维度分别执行同一任务集并收取真实产品结果",
      "比较AC覆盖、输出、耗时及版本，保留未知用量和首失败",
      "r2：三个变更维度与两个平台逐格比较独立期望值；共同上游失效的例子核对只有一个阻断、一次主线改动、修复验证之前其他分支没有改动该依赖；两个分支各自的merge提交第一父等于原分支头、历史含原分支头、推送的argv不带force，并在新提交上重新冻结与完整重验"
    ],
    "pass_criteria": [
      "每次变更都有旧新版本/锁/配置/任务集摘要和独立真实执行记录，覆盖集相等、差异逐项列出受影响AC、预期/实测值、原因与证据引用，任何缺项/回归/未知都不冒称通过；报告保留原始失败，测试模式清楚，旧PASS不满足新候选；r2：新旧两侧都与同一组独立审查过的期望值比较（已知的模型、用量与外部计时），旧版的输出不作为新版的期望；另有两个分支受同一条被撤回的依赖影响的例子：只登记一个共同阻断，由一次已授权的主线改动更新锁与兼容摘要，其他分支在此期间暂停改动该依赖；主线修复验证之后，各分支在写租约下把主线merge进来：新提交的第一父为原分支头，原有历史保留，没有rebase、改写历史或force push；随后各自重新冻结、完整重验并逐项比较新旧回归"
    ],
    "observables": [
      "版本/锁文件/回归任务集摘要",
      "旧新独立执行记录及差异报告",
      "安装日志和平台证明",
      "r2：期望表、共同阻断的登记与解除、每个分支merge前后的HEAD与父提交、推送的argv、新旧候选与回归差异"
    ]
  },
  {
    "id": "TEST-070-02",
    "requirement_id": "REQ-070",
    "acceptance_id": "AC-070-02",
    "check_id": "deployment",
    "fixture": "活跃Run定义为runs.state除CANCELLED、FAILED、COMPLETED以外的全部状态：CREATED/DISCOVERING/SPECIFYING/READY/RUNNING/VERIFYING/PAUSE_REQUESTED/PAUSED/WAITING_EXTERNAL/BLOCKED/CANCEL_REQUESTED/INCOMPLETE，逐态有版本快照的矩阵包含PAUSE_REQUESTED与CANCEL_REQUESTED，至少一例有在途Attempt或未决effect",
    "steps": [
      "test_070_02：逐状态建立真实产品Run和快照",
      "模拟更新可用这一外部通知，实际维护路径逐态拒绝；加入多个阻塞Run的组合，核对消息列全run_id/state及完成或取消后的重试方法，并与用户文档对照",
      "重启并核对配置/资源摘要和Attempt身份",
      "经现有流程实际完成或取消阻塞Run后再检查维护前提；CANCEL_REQUESTED或仍有Attempt/未决effect/写租约时继续拒绝，全清后才允许维护",
      "r2（OPEN - owner decision OQ-M7-3）：拒绝矩阵覆盖12个非终态、未决effect、在途Attempt与写租约；TEST-047-03的正向升级在同一检查中照常运行并须通过；两条路径的分界按所有者的决定核对，决定之前不写断言"
    ],
    "pass_criteria": [
      "上述全部非终态均满足：自动更新不替换活跃Run的binary/CLI/Prompt/Skill/插件/调度版本；维护请求因任一非终态Run被拒，拒绝消息列出全部阻塞Run的run_id/当前state及“完成或取消这些Run后重试”的处理方法；用户文档明确全部非终态（包括CREATED/READY/INCOMPLETE）均有意阻塞，并说明如何查到这些Run及经现有流程完成或取消；实际完成或取消全部阻塞Run后，仍须确认无在途Attempt/未决effect/写租约才可维护，不能只因收到取消请求就放行，重启后快照和原Attempt绑定保持；显式checkpoint换绑仍走原契约，不借维护改写快照；r2：拒绝在真实的维护入口读出，其中每个阻塞Run的run_id、state与处理方法等于手写清单，不多不少；当前与待生效的模型和资源版本在换绑、取消与重启前后等于期望表"
    ],
    "observables": [
      "全部阻塞Run的run_id/state、Run/Attempt快照、维护拒绝消息及完成/取消后的重试结果；对应用户文档与实际操作记录",
      "更新前后binary/资源/配置摘要",
      "重启事件与显式换绑正对照"
    ]
  },
  {
    "id": "TEST-070-03",
    "requirement_id": "REQ-070",
    "acceptance_id": "AC-070-03",
    "check_id": "deployment",
    "fixture": "无活跃Run/Attempt/未决effect/写租约的隔离旧版本安装，包含DB/WAL/对象与可核验备份",
    "steps": [
      "test_070_03：通过产品备份接口形成一致性备份而非只复制DB主文件",
      "执行正常升级和独立失败/取消矩阵，读回schema/对象/版本",
      "按实际恢复手册回到可用状态并重跑固定回归",
      "r2：恢复前后比较账本与待收取记录的字节摘要；恢复后在界面读出活动、时间与用量，与升级前写定的期望历史比较"
    ],
    "pass_criteria": [
      "正常升级保留权威事件/seq/引用对象、版本一致且健康检查与固定回归通过；核对已登记systemd用户单元的ExecStart解析到新版本二进制，通过该单元重启一次，MainPID对应的实际映像/版本/摘要等于新包且重启后仍健康；失败/取消不留下伪成功或半切换，旧版本或经校验备份可恢复，数据/hash/完整性前后核对；无自动删除失败记录或用户数据；r2：备份含固定的对象、待收取记录与执行账本，恢复不覆盖仍在的账本、不截短其字节；恢复后显示的活动、时间与用量等于升级前的期望历史，只增加新观察到的事实"
    ],
    "observables": [
      "升级/取消/恢复原始命令与退出码",
      "DB integrity/foreign_key与对象摘要",
      "两平台结果和备份清单",
      "systemd用户单元身份/ExecStart、重启前后MainPID与映像摘要及健康记录",
      "r2：备份中的账本head与恢复后的账本head；来宾镜像与两个平台的清理证明"
    ]
  },
  {
    "id": "TEST-070-04",
    "requirement_id": "REQ-070",
    "acceptance_id": "AC-070-04",
    "check_id": "deployment",
    "fixture": "已升级的新schema数据、真实旧binary、有效与损坏两类备份，以及原生CLI/资源版本漂移夹具",
    "steps": [
      "test_070_04：保存新数据摘要，执行旧binary拒读并再次核对",
      "先验证损坏备份拒绝，再在另一隔离根恢复有效备份",
      "触发版本漂移并核对doctor/兼容记录与阻塞原因",
      "r2：未审查的原生格式在live之前被拒；doctor与状态页的“未验证”文字与独立矩阵比较"
    ],
    "pass_criteria": [
      "不兼容旧binary拒绝且不改新数据，损坏备份拒绝并保留现场；有效备份按既有恢复边界成功且数据/版本一致；漂移有实际版本与兼容诊断，不静默升级或宣称通过；所有操作只触及本次登记路径；r2：doctor与状态页显示的CLI版本与原生格式审查状态等于独立固定的兼容矩阵；未审查的格式在live运行之前被拒，格式变化意味着新的绑定与新的运行，soak中途不升级"
    ],
    "observables": [
      "拒读前后数据摘要",
      "备份校验/恢复/doctor日志",
      "实际CLI/资源版本和资源所有权清单"
    ]
  }
]
```

## 升级路径与维护边界（r2，CR032RF-006）

**两项义务都在，都不删。** (a) 正向升级：AC-047-03 的场景是 Run R 运行中把已安装的 v1 升级到 v2。(b) 拒绝矩阵：D9 与 AC-070-02 要求每个非终态 Run 都阻塞升级与维护。本节按裁定查找一条同时满足两者、且已经是既定交互的授权路径。

**main `8fff6bc71` 上的事实。**

| 问题 | 事实 | 位置 |
|---|---|---|
| 正向升级走哪个入口 | v2 的安装器在 R 为 RUNNING、T2 的 Attempt 在途时退出 0，旧 host 的 pid 与映像不变；随后 `systemctl --user restart` 该单元，新 host 运行 v2 | `crates/hoh-app/tests/resource_upgrade/mod.rs` 408–440 行；`scripts/product/deployment.sh` 2–15 行与末尾的强制匹配；ADR-034 的“更正（2026-11-24）” |
| 安装器是否知道 Run | 不知道：它按二进制摘要写新的版本目录、切换链接；注释写明运行中的 host 在重启之前继续使用旧版本目录 | `scripts/install.sh` 319–320 行；ADR-023 的决定与 902、945 行 |
| 文档怎样说 | docs/11 的升级一段要求先暂停派发并 drain 到安全点，没有提 Run 的状态；docs/12 写明运行中已开始的职位到 checkpoint 才更新资源 | `docs/11-deployment.md` 的“备份/升级/回滚”；`docs/12-user-guide.md` 98 行 |
| 维护入口是否存在 | main 上没有：commands 的种类中没有维护或升级，ADR-023 把升级与回滚流程留给 M7。M5-T05 交付后会有“TUI 设置→维护”与 `POST /v1/commands` 的备份、恢复动作，活动状态下拒绝破坏性替换；它们不升级已安装的二进制 | `contracts/sql/001_initial.sql` 的 commands.kind；ADR-023 954 行；CR-030 r2 的 AC-063-04 与 REQ-063 的决定 |
| host 启动是否迁移数据库 | 是：schema 前进时在启动中执行，较新的库被旧二进制拒绝 | `crates/hoh-core/src/persistence/mod.rs` 的 `migrate` 与 `user_version` |
| D9 的原文 | “every non-terminal Run blocks upgrade/maintenance on purpose”，没有区分由谁发起、经哪个入口 | CTO 决定记录的 CR32D-55 一条 |

**结论。** 支持两条路径并存的最强依据是 REQ-070 的第二条决定：不改变 REQ-047 的资源升级选择，保留已授权的显式行为。但今天的“升级”就是安装器加重启单元这两条命令，AC-047-03 与正常的产品升级（AC-070-03）用的是同一入口，没有另一个会检查 Run 的升级入口；M5-T05 的维护入口会检查活动状态，但只管备份与恢复。要让两者并存，必须在二者中选一：把 D9 收窄为“自动更新与维护入口”，或给安装器增加拒绝与新的交互。两者都超出已有的决定，所以本 CR 不选择：

> **OPEN - owner decision OQ-M7-3。** 两项义务照原文保留。M7-T06 在决定之前不实现分界，其余内容可以先做。
>
> **PROPOSED, pending owner。** 以下四点是 lead 的建议：(1)、(2) 由作者按刷新第 4 节 S09 与既有决定整理，lead 已确认；(3)、(4) 由 lead 补充（2026-12-17）。四点都没有被采纳，等所有者答复。
>
> (1) 用户自己对一个发布包运行安装器并重启自己的用户单元，是 AC-047-03 的显式路径：运行中的 host 在重启前留在旧版本，已开始的职位在下一个 checkpoint 前仍用旧资源版本，之后用新版本。
>
> (2) 自动更新与经 HoH 维护入口发起的恢复、迁移、切换与回滚，对 12 个非终态、未决 effect、在途 Attempt 与写租约一律拒绝，列出全部阻塞的 Run 与出路。用户文档分别写明两条路径。
>
> (3) 需要 schema 迁移的新版本不在路径 (1) 之内。迁移本身是 D9 的维护步骤：只要还有任何非终态 Run，新的 host 就不迁移，并列出阻塞的 Run 与出路（完成或取消）。
>
> (4) M5 的在线一致性备份没有破坏性步骤，在 Run 期间仍然允许；恢复、迁移、切换与回滚属于 D9。

所有者要决定的是：D9 是否也约束用户自己运行的安装；若不约束，带 schema 迁移的新版本是否照 (3) 处理，在线备份是否照 (4) 与破坏性维护分开。(3) 与今天的行为不同：main 上的 host 在启动时就迁移，没有检查 Run 的状态；(4) 与 CR-030 r2 一致：AC-063-01 在活跃写入中备份，AC-063-04 在活动状态下拒绝的是破坏性替换。给安装器加覆盖选项、增加新的确认步骤或收窄 D9，都只能来自这个决定。

无论决定如何，以下不变：单二进制的 TEST-047-03 与真实升级的 TEST-047-03 同时保留（ADR-034）；AC-057-05 用到的 Run 在进入完整维护之前先到可证明的终态，且没有在途工作；全部 deployment 场景共用共同约定 8 的一个预算。

## M7 任务拆分与逐 AC 能力闭包

顺序是 T01 → {T05、T06} → T02 → T03 → T04；花括号仅表示依赖无先后，不授权两个写者并行。M7-T04在数组及拓扑顺序中最后，仍覆盖v1全部70项；新增实现任务插在它之前。

| 任务 | kind | 需求/AC数 | depends_on | check owner |
|---|---|---|---|---|
| M7-T01 | spec | 4项/不拥有AC | M6-T04 | 无 |
| M7-T05 | implement | REQ-068 / 4 | M7-T01 | 不重复认领integration |
| M7-T06 | implement | REQ-070 / 4 | M7-T01 | 不重复认领deployment |
| M7-T02 | implement | REQ-069 / 5 | M7-T05、M7-T06 | 不重复认领traceability/independent-* |
| M7-T03 | implement | REQ-067 / 4 | M7-T01、M7-T02、M7-T05、M7-T06 | soak（原归属保留） |
| M7-T04 | verify | v1全部70项/不拥有AC | 上述四个实现任务、M0-T05 | 无 |

r2：任务与依赖不变；M7-T02 增加 AC-069-05，各 done_when 追加 r2 的义务，M7-T04 并入 main 上的 D10 条款原文并改正门禁的调用写法。下面的数组仍整体替换应用时 main 上的 M7 任务；替换之前先与当时的对象逐字比较，main 上后来增加的条款并入，不能丢掉。

用以下数组完整替换当前全部M7任务，其他里程碑条目保持；后续前序CR拆分必须保持其verify收全所有owner。

<!-- fragment:tasks:M7 -->

```json
[
  {
    "id": "M7-T01",
    "milestone": "M7",
    "kind": "spec",
    "owner_role": "cto",
    "writer": true,
    "title": "细化M7需求为detailed：每项2–5条可判定AC与场景，写CR并relock基线",
    "depends_on": [
      "M6-T04"
    ],
    "requirements": [
      "REQ-067",
      "REQ-068",
      "REQ-069",
      "REQ-070"
    ],
    "done_when": "本里程碑全部需求spec_maturity=detailed；validate_bundle通过；CR已APPROVED并relock；按每个实现任务≤2项需求、≤8条AC拆分本里程碑实现任务（更新 development-tasks.json 的 requirements/acceptance/checks/depends_on，validate_bundle 的归属规则通过）；每条 AC 只分给依赖闭包已提供其所需能力（host、API、CLI 最终结果、QA/Review 循环、systemd、doctor、TUI 等）的任务（CR3R-02）。 CR-032获独立设计审查与CTO批准后按最终M4/M5/M6逐项重核假设并应用；生成视图、relock与bundle通过；文档草案提交本身不算此任务完成。 r2：在已应用CR-030 r2与CR-031 r2的main上，按本CR“正式应用清单”的r2步骤执行；所有者对OQ-M7-3的决定写入之前，不把含OPEN标记的对象写进受锁契约。"
  },
  {
    "id": "M7-T05",
    "milestone": "M7",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Performance budgets and reference-environment measurements",
    "depends_on": [
      "M7-T01"
    ],
    "requirements": [
      "REQ-068"
    ],
    "acceptance": [
      "AC-068-01",
      "AC-068-02",
      "AC-068-03",
      "AC-068-04"
    ],
    "checks": [],
    "done_when": "所列AC的实现与检查驱动完成，冻结候选上逐TEST原始记录齐全并经独立QA/Review；required项不能DEGRADED，自测不作验收。沿CR-028 integration唯一串行release入口交付TEST-068-01..04，证明SSD后端，加入M7负载后重测完整五阶段且总超时/余量不放宽；缺环境为BLOCKED；不抢占既有integration check owner。 TEST-068-01/02与M4 TEST-015-05/064-02复用本候选同次§5.1唯一重测样本，各自独立判定；先测成本再冻结五阶段预算，装不下交CTO重规划，不降低任何阈值或AC。 r2：开工前核对上游的五项发布义务（TEST-012-01、015-03、015-05、064-01、064-02）已在derive.REQUIRED登记样本并经M4-T04验收，否则BLOCKED。先在真实规模上量五个阶段，测量结果与阶段预算一起审，再写进冻结的environment；加入M7负载后重量一次。正式运行只经m4measure exclusive。新增的每条读取列出身份键、索引与上界，带EXPLAIN与两个规模的引擎步数。任何正式测量之前先交付经审查的构建输入统一（commit身份、cargo参数、环境、工具链与路径，含ADR-042的修订），使共同约定4的身份链A=B=M=P成立；独立的release构建、example的特性隔离、全部摘要与同一轮五阶段保留。只有整条链成立才可直接测量归档内的二进制，被测对象改变后先前的backfill与样本作废。链不能成立为BLOCKED并交CTO，放宽任何身份约束由所有者决定，没有默认的回退。每次加入重测试前记录CI步骤与整项检查的增量与所属层级。SSD证明（OQ-M7-1）未取得时正式性能为BLOCKED。"
  },
  {
    "id": "M7-T06",
    "milestone": "M7",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Version locking, comparative regressions and maintenance upgrades",
    "depends_on": [
      "M7-T01"
    ],
    "requirements": [
      "REQ-070"
    ],
    "acceptance": [
      "AC-070-01",
      "AC-070-02",
      "AC-070-03",
      "AC-070-04"
    ],
    "checks": [],
    "done_when": "所列AC的实现与检查驱动完成，冻结候选上逐TEST原始记录齐全并经独立QA/Review；required项不能DEGRADED，自测不作验收。交付两平台升级/失败/取消/恢复与三个变更维度的固定回归；复用M5备份/M6安装能力，不增加Shell命令；测试安装与资源归属可核验。 按共同约定8先测M6全新VM与既有TEST-005-06和本任务完整矩阵的合并成本，deployment总时限采用M7-T01应用时计划值；任何变更只按CR-031 C12先实测再由CTO决定，M7不自行调整、不删AC。向deployment既有NO_TESTS必需集追加test_070_01、test_070_02、test_070_03、test_070_04；任一没有实际通过记录时以3/NO_TESTS退出，原失败保留；T02后续追加069-02不能覆盖此集合。两请求态的活跃Run与升级后用户单元重启的证据必含。 全部非终态Run有意阻止维护；拒绝消息与用户文档列出阻塞Run及完成或取消后重试的方法，TEST-070-02含多Run、请求未终结仍拒绝、全清后放行对照。 r2：来宾、镜像与清理用M5-T08的设施；deployment的合并成本按共同约定8的全部场景实测，工作≤3000秒、收尾600秒，超出按CR-031 C31交CTO重规划；NO_TESTS的必需集保留test_005_06、resource_upgrade::test_047_03与M5、M6的全部场景。交付共同上游失效的受控锁与兼容摘要更新（各分支按CR-031 r2的C8在写租约下merge主线修复，不rebase、不force push，再各自重新冻结与完整重验），及live之前的原生格式核对。升级路径与维护边界为OPEN - owner decision OQ-M7-3：TEST-047-03的正向升级与D9的拒绝矩阵都保留；所有者决定之前不实现分界，先做其余内容。M7的low清理在最终冻结之前完成。"
  },
  {
    "id": "M7-T02",
    "milestone": "M7",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Delivery evidence audit and v1 verification profile",
    "depends_on": [
      "M7-T05",
      "M7-T06"
    ],
    "requirements": [
      "REQ-069"
    ],
    "acceptance": [
      "AC-069-01",
      "AC-069-02",
      "AC-069-03",
      "AC-069-04",
      "AC-069-05"
    ],
    "checks": [],
    "done_when": "所列AC的实现与检查驱动完成，冻结候选上逐TEST原始记录齐全并经独立QA/Review；required项不能DEGRADED，自测不作验收。承接CR-017/ADR-027：traceability及independent-*的argv切换v1，保留mode/超时/产物；test_069_01写在tests/bundle供traceability自测发现；test_069_02由deployment、test_069_03/04由integration的真实target执行。M6真实build包及交付导出路径可审计；全v1 traceability在soak之前预期未满足，测试级诊断PASS不冒充AC验收；最终本候选全量收取由M7-T04负责，见D7。 按共同约定8实测加入test_069_02后的完整deployment成本（含M6与T06），总时限采用M7-T01应用时计划值；任何变更只按CR-031 C12先实测再由CTO决定，M7不自行调整、不删AC；向既有NO_TESTS必需集追加test_069_02并保留test_005_06、M6全部TEST与test_070_01..04，任一缺实际通过记录时以3/NO_TESTS退出，不能只按旧test_005_06通过判成功。 r2：argv只改三个profile参数；审计按共同约定9–11读取一个(C,V)、核对账本并最后运行，不另写账本或门禁。交付正式tui-pty的双平台驱动：environment预列Ubuntu 24.04与26.04，分发同一commit/tree/spec/test-plan并在前后核摘要，渲染器嵌入两平台全部表并恒用完整交集，逐平台声明并收取证据；24.04的manifest由真实测量产生；检查归属仍为M1-T08。该驱动与声明在M7-T04的最终冻结之前完成，长分支在切片边界跑两个平台。TEST-069-05经web-e2e执行，不改其归属与timeout。069-02在没有开发检出与固定home的来宾中核对build归档。记录审计与界面测试加入后的CI与检查耗时。"
  },
  {
    "id": "M7-T03",
    "milestone": "M7",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Bounded 72-hour soak and real engineering iterations",
    "depends_on": [
      "M7-T01",
      "M7-T02",
      "M7-T05",
      "M7-T06"
    ],
    "requirements": [
      "REQ-067"
    ],
    "acceptance": [
      "AC-067-01",
      "AC-067-02",
      "AC-067-03",
      "AC-067-04"
    ],
    "checks": [
      "soak"
    ],
    "done_when": "所列AC的实现与检查驱动完成，冻结候选上逐TEST原始记录齐全并经独立QA/Review；required项不能DEGRADED，自测不作验收。保留soak唯一check owner；交付有截止时间的真实host驱动、逐事件harness_candidate_id、心跳、原生轮次链及故障矩阵，满足ADR-027原则一规则18。用正式候选经冻结计划实跑72h/20轮；任何源码/规格/环境/计划改变新候选重跑。驱动成熟后最后固定候选由M7-T04重新收全量证据，旧候选的soak不可借用。 D1每个连续24h区间的真实轮次分布、D2的kill到reconcile/host-ready各≤30s与外层观察≤120s均需独立断言；D5只在soak中观察并核对M5-T03交付的三底座原生Attempt过滤分类；共用映射仍由M5-T03独占，缺覆盖按A3先补前序CR并阻塞相关M7验证。 r2：本任务的正式运行占一个受保护的窗口（OQ-M7-2），证据只供本任务；驱动在检查内断言原始观察，封存后的重算按共同约定11。soak加入tools/preflight.py的快照范围，核对plugin-live由M5-T03加入的范围；原生身份按ADR-045与CR-061绑定。轮次只由持久的accepted join导出。断网子场景预先登记、外层≤120秒。启动后丢失结果的soak阻断该候选，经证实的中断也从零重跑。"
  },
  {
    "id": "M7-T04",
    "milestone": "M7",
    "kind": "verify",
    "owner_role": "qa",
    "writer": false,
    "title": "全量真实验收：全部检查、独立QA/Review、v1清单的release_gate",
    "depends_on": [
      "M7-T02",
      "M7-T03",
      "M7-T05",
      "M7-T06",
      "M0-T05"
    ],
    "requirements": [
      "REQ-001",
      "REQ-002",
      "REQ-003",
      "REQ-004",
      "REQ-005",
      "REQ-006",
      "REQ-007",
      "REQ-008",
      "REQ-009",
      "REQ-010",
      "REQ-011",
      "REQ-012",
      "REQ-013",
      "REQ-014",
      "REQ-015",
      "REQ-016",
      "REQ-017",
      "REQ-018",
      "REQ-019",
      "REQ-020",
      "REQ-021",
      "REQ-022",
      "REQ-023",
      "REQ-024",
      "REQ-025",
      "REQ-026",
      "REQ-027",
      "REQ-028",
      "REQ-029",
      "REQ-030",
      "REQ-031",
      "REQ-032",
      "REQ-033",
      "REQ-034",
      "REQ-035",
      "REQ-036",
      "REQ-037",
      "REQ-038",
      "REQ-039",
      "REQ-040",
      "REQ-041",
      "REQ-042",
      "REQ-043",
      "REQ-044",
      "REQ-045",
      "REQ-046",
      "REQ-047",
      "REQ-048",
      "REQ-049",
      "REQ-050",
      "REQ-051",
      "REQ-052",
      "REQ-053",
      "REQ-054",
      "REQ-055",
      "REQ-056",
      "REQ-057",
      "REQ-058",
      "REQ-059",
      "REQ-060",
      "REQ-061",
      "REQ-062",
      "REQ-063",
      "REQ-064",
      "REQ-065",
      "REQ-066",
      "REQ-067",
      "REQ-068",
      "REQ-069",
      "REQ-070"
    ],
    "profile": "v1",
    "done_when": "同一最终冻结候选上全70项需求与v1全部14检查满足；独立QA与Review原生会话相互独立且不同于开发者；无未解决critical/high，medium/low按既有规则留痕。M4承接：一次最终tui-pty收Ubuntu24.04/26.04两平台完整矩阵与宽度交集原始证据，缺一不通过；M6安装文档/部署两平台实际验证。REQ-068正式integration只在已批准参考profile，含SSD核验，不借24.04普通cargo结果代替。全部证据及72h/20个live轮次均绑定本最终候选；traceability与independent-*实际argv为v1。python3 tools/release_gate.py --manifest <path>（清单内profile=v1）PASS且release_status为COMPLETED或合规COMPLETED_DEGRADED才完成，否则INCOMPLETE/BLOCKED；verify不改源、不拥有acceptance/checks。 （CR-028 D10）最终候选的一次正式 tui-pty 检查收齐 Ubuntu 26.04/24.04 两平台各四路径；冻结 environment 预列两平台，分发同 commit/tree/spec/test-plan 并在前后核摘要；渲染器嵌入两平台全部表且两平台恒用完整交集。逐平台收取原始 PTY、会话内 stty、模式配对、光标、退出码与 manifest；逐项核对 AC-015-01 的 UI 字形/中文正文原样，缺任一路径或版本不符即非零，两平台子例全 PASS 才形成总 PASS。独立 QA/Reviewer 核对身份与来源，不拼接旧候选或另次检查，不改变 check/AC 归属。 r2：最终提交F冻结为新的C并以新的V重新执行全部14项检查，含完整的soak；M7-T03、期中或较早里程碑的运行都不给资格。同一C上收取全部拆分行：057-01..05、056-01..06、029-01..04、CR-031 r2的M6-T04的29行（与前面重叠056-06、057-05）与本CR的17行，去重共59条AC，不按行过滤；M5-T04的两项NOT_RUN只作历史。build最先、traceability最后；核对分两个阶段：QA与Reviewer的独立会话在交报告之前，按“独立期望值与显示断言”核对adapter-live、soak、tui-pty、web-e2e、deployment与integration的原始事实、独立期望表与完整的断言清单（含第二阶段要用的导出断言）；该V的正式traceability封存之后，由本任务以同一期望表比较这个(C,V)真实导出的字节、封存记录与门禁输出。如另做独立的封存后核对，按共同约定9单独记录，不改已封存的报告，不补缺项。两个平台重新核对从未安装过的B与A→B→A。清单带账本的path与head；任一缺项、丢失的结果、未了结的收取或全局INVALID都使结论为INCOMPLETE/BLOCKED。正式运行占第二个受保护的窗口（OQ-M7-2）。"
  }
]
```

能力前提表（用于下方逐条核对；“本任务”表示该owner必须自己交付，不能向后依赖）。r2：K1–K6 与闭包表按应用 CR-030 r2、CR-031 r2 之后的任务图重写，提供者都写具体的任务 ID，由机械检查逐个核对存在与可达（r1 的表见 `4f5a7c56`）：

| 能力 | 已有提供者与M7依赖路径 | 未应用前提 |
|---|---|---|
| K1 基础检查 | build、static、unit、integration=M0-T03；adapter-live=M1-T03；tui-pty=M1-T08；recovery=M2-T05；deployment=M2-T14；independent-qa、independent-review、traceability=M2-T10；plugin-live=M5-T03；web-e2e=M6-T02；soak=M7-T03 | 以应用时的 `tasks[].checks` 为准，不按标题猜 |
| K2 host/恢复/效果/预算 | M2-T01、T02、T05、T06、T07、T19，候选与汇合 M2-T10、T16、T18，CLI/TUI 结果 M2-T13；规格与资源 M3-T02、T03，Plan/Build M3-T04；都在 main 上，经 M2-T11→V01-T02→M3-T05→M4-T04→M5-T04→M6-T04→M7-T01 可达 | 已交付的实现仍须在最终候选上重跑 |
| K3 测量/界面/公开事件 | M4-T09、T03、T02、T05、T06、T07、T08、T10、T11、T12→M4-T04 | A1、A2：五项发布测量义务尚未交付；P1、P2 尚未合并 |
| K4 发布/回归/恢复/插件 | M5-T02（封存、账本、审查系列）、M5-T03（过滤分类、plugin-live）、M5-T05（备份与维护）、M5-T06（恢复与承接）、M5-T07（scope 与两道门禁）、M5-T08（全新 VM）、M5-T09、T10（插件）、M5-T11（029-04）→M5-T04 | A3、A4：CR-030 r2 已批准、未应用 |
| K5 Web/交付/两平台 | M6-T02（外壳、Quality、057-05）、M6-T07（编辑）、M6-T05（重连与多客户端）、M6-T08（无障碍）、M6-T06（Git 与 056-06）、M6-T03（安装、文档与两平台）→M6-T04 | A5：CR-031 r2 已批准、未应用；OQ-M6-1 待所有者。共用的 deployment 预算见共同约定 8 |
| K6 M7自身 | 性能 M7-T05；维护 M7-T06；真实性、profile 切换与双平台终端驱动 M7-T02；soak 驱动 M7-T03 | 本稿的 17 条 AC，不由前序代签 |

| AC | 唯一实现owner / check | 所需能力及提供方（均为自身或依赖闭包） |
|---|---|---|
| AC-067-01 | M7-T03 / soak | 本任务：观察者、时钟、分布与驱动；host与恢复 M2-T05、M2-T06；活动与时间的显示 M4-T06、M6-T02；封存 M5-T02；下游重算 M7-T02 |
| AC-067-02 | M7-T03 / soak | 本任务：轮次导出与负例；候选、汇合与独立会话 M2-T10、M2-T16、M2-T18；归属与公开流 M4-T09；三种原生Agent M1-T03、M1-T04、M1-T05、M4-T11；审查系列 M5-T02；证据链 M7-T02 |
| AC-067-03 | M7-T03 / soak | 本任务：故障登记与注入；reconcile M2-T05；重试与额度 M2-T19；重连 M4-T03、M6-T05；恢复承接 M5-T06；过滤分类 M5-T03 |
| AC-067-04 | M7-T03 / soak | 本任务：观察缺口与窗口审计；取消 M2-T06；账本与对账 M5-T02；跨候选拒绝 M7-T02 |
| AC-068-01 | M7-T05 / integration | 本任务：SSD核验、完整分组与独立重算；integration M0-T03；五阶段测量 M4-T03、M4-T10；TUI M4-T02；交付形式的构建 M2-T14 |
| AC-068-02 | M7-T05 / integration | 本任务：尺寸×负载分组与引擎步数；编辑与输入 M4-T07；公开流合并 M4-T09、M4-T03；百万事件 M4-T10 |
| AC-068-03 | M7-T05 / integration | 本任务：新增负例与全阶段复测；锁、资源树与准入 M4-T03；测量 M4-T10 |
| AC-068-04 | M7-T05 / integration | 本任务：手工期望与完整性校验；样本与候选绑定 M4-T10、M2-T10 |
| AC-069-01 | M7-T02 / traceability | 本任务：审计与profile切换；traceability M2-T10；封存与账本 M5-T02；scope与门禁 M5-T07；测量的二进制 M7-T05 |
| AC-069-02 | M7-T02 / deployment | 本任务：归档与来宾核对；deployment M2-T14；VM设施 M5-T08；安装、manifest与文档 M6-T03；Web资产 M6-T02；版本链 M7-T06 |
| AC-069-03 | M7-T02 / integration | 本任务：跨身份拒绝与历史；冻结 M2-T10；规格失效 M3-T02；合并与核验checkout M6-T06；scope M5-T07 |
| AC-069-04 | M7-T02 / integration | 本任务：清单正负例；独立会话 M2-T18；插件降级 M5-T03；门禁与导出 M5-T07；账本 M5-T02 |
| AC-069-05 | M7-T02 / web-e2e | 本任务：期望表与两端比较；web-e2e与Quality页 M6-T02；重连 M6-T05；TUI时间线与状态行 M4-T06；发布范围 M5-T07 |
| AC-070-01 | M7-T06 / deployment | 本任务：三维对照与共同上游更新；资源版本 M3-T03；兼容闸门 M2-T15；回归 M5-T02；分支与依赖调度 M6-T06；VM设施 M5-T08 |
| AC-070-02 | M7-T06 / deployment | 本任务：维护边界、阻塞清单与文档；Run状态与取消 M2-T02、M2-T06；checkpoint换绑 M2-T17；资源锁定 M3-T03；维护动作 M5-T05 |
| AC-070-03 | M7-T06 / deployment | 本任务：升级与取消矩阵；用户单元 M2-T14；备份、恢复与账本 M5-T05、M5-T02；安装 M6-T03；VM设施 M5-T08 |
| AC-070-04 | M7-T06 / deployment | 本任务：漂移与损坏负例；doctor M1-T07、兼容 M2-T15；拒读与备份校验 M5-T05；回滚文档 M6-T03 |

机械闭包只证明图上的存在与可达，不证明前序生产实现。r2：M4 已应用，M5/M6 的任务对象取自已批准的 CR-030 r2 与 CR-031 r2；对K3/K4/K5的语义闭包依上述假设；正式M7-T01必须按最终任务图再审每行能力，缺一则不能派发。产品AC完整接受不由任务板done推导，D7明确最终证据的收口。

## 独立期望值与显示断言（r2，CR032RF-009）

先例是 DC-CTXUSE 第 2、3 部分、IAUD 独立审计与 CR-031 r2 第 9 节。host、API 与界面一致时三者可能同样错误，所以每一层先与独立的期望值比较。页面与数值的完整期望表在 CR-031 r2 第 9 节；这里只写 M7 的报告、审计与最终收取要增加的内容。

**共同规则。** 启动 HoH 之前写定带版本的期望表，来源是已知的输入、明确的夹具结果、独立审查过的原生格式与外部时钟。行键为项目、Run、规格、候选、V（适用时）、任务、轮次、职位、epoch、Attempt、原生身份、状态转移与 H；单位、已知/部分/未知与原因各占一列。判定方不复用产品的解析、派生值、键的选择、阶段函数或格式化函数；从数据库经 API 复制来的时间戳、测试缓冲区、截图与隐藏元素都不算独立期望。逐层比较生产者证据、host 已提交的事实、API 与事件、导出的字节、PTY 解码后的目标单元格与排版后可见的 DOM 文字和可访问名称；两端都显示的事实在同一 H 比较。反例至少有：单位错误、职位错误、过期的重复项、前缀数字、隐藏的匹配、host 与客户端共用同一个错误值。product 用例用受控输入驱动真实的生产路径，live 断言另须有当次的原生观察；原始流留在证据边界内，界面只显示允许的公开投影。正式 traceability 导出的字节在它封存之后才存在，由 M7-T04 在共同约定 9 的第二阶段比较；独立会话在第一阶段核对的是原始事实、期望表与断言清单。

**六类事实。**

1. 上下文占用。受审查的 Codex 向量：占用 39,714、上限 258,400，为 floor 15%；累计输入 397,490 作分子得到的 153% 即失败，截到 100% 也失败。main `8fff6bc71` 的 `public_stream.rs` 与 `activity_view.rs` 仍以累计输入计算占用，修复在 P1 分支上，没有合并。Claude 的输入 100 加缓存写入 200 加缓存读取 700 为 1,000。没有可用上限（含 Pi）时百分比为未知。
2. 消耗的 token。占用、会话累计与 Attempt 的消耗分开。同一会话、次序与刻度可比的 1,000 到 1,400 为该 Attempt 消耗 400；重叠、身份不符、刻度改变、改写与缺失为未知。测得的 0 只有一种，即 ADR-037“咨询用量”的 `refused_unused`，条件须全部成立：Claude 的进程；全部结果都是已分类的供应商拒绝，每个结果各有在上一个结果之后出现的拒绝证据；没有任何用量；续用时实际运行的会话就是所要续用的会话，且 Claude 版本可以识别、不低于 2.1.277；全部前任与自己严格有序、互不重叠，没有其他进行中的 Attempt，原生 id 与时刻齐全。反例各为未知，不是 0：有过用量之后才被拒、版本不能核实、身份不符、样本或时刻缺失。远程压缩自身的调用不在线程累计值内，`codex exec` 也不打印压缩痕迹：产品不能识别它，只写明按累计值计可能少算的统计边界，不把“发生过远程压缩”当作可以判定的条件。
3. 费用。一个绑定已知 1.25 USD、另一个缺价格时，显示已知部分、金额与缺少者的职位和原因；都未知则为未知。不从订阅推算，不写假的 0，不把部分小计当合计。
4. 模型。请求 X、原生证据解析为 Y 时，Y 只属于该 Attempt；待生效的 Z 分开显示；交接被拒仍为 Y，checkpoint 成功只改变后继者；没有解析结果即未知。
5. 活动与历史。同一绑定先后有 A1、A2，另一 epoch 有 A3；注入 A1 迟到的用量、费用、完成、分析与终态，历史里读得到，A2、A3 不变，重连、重启与回放后也一样；含一个在 256 条以上其他事件之后仍没有自己事件的最新 Attempt。未聚焦的职位与诱饵行都核对。
6. 时间。以外部读数夹住 Run 的创建 [a,b] 与观察 [c,d]，耗时落在 [c−b, d−a]，按显示精度比较，含等待批准与暂停。恢复用单独的单调时钟，soak 的墙钟取封存的执行记录。Git 分支按应答时独立读出的值核对，它不绑定 H。

**逐 AC 的落点。**

| AC | 显示或报告的事实 | 独立期望值 | 真实显示 |
|---|---|---|---|
| 067-01 | 进度、最近活动、耗时、轮次总数与分布 | 外部观察者的时钟与被接受的来源 | 该 Run 的 PTY 与浏览器，以及 soak 报告 |
| 067-02 | 逐 Attempt 的占用、消耗、费用、模型、活动与原因 | 夹具的已知结果与独立解析的原生记录 | 同上，逐 Agent 与工程场景 |
| 067-03 | 等待原因、下次可派发时刻、重连后的状态 | 注入的时间表与外部恢复时钟 | 状态行与浏览器，重启前后 |
| 067-04 | 中止时刻、部分时长、未完成的原因 | 外部记录的中止时刻与最后观察 | soak 报告与状态行 |
| 068-01、-02 | 单位、分组、样本数、时延与 RSS | 采集前写定的键、事件与目标行；外部时钟 | 真实 PTY |
| 068-03、-04 | 准入原因、阶段与用时；统计边界 | 注入的原因；手工给出的第 950 项 | 检查的诊断输出；报告旁的手工输入 |
| 069-01 | 交付报告的状态、模式、用量与原因 | 手工期望表 | 界面由 069-05 承担；该 V 正式导出的字节由 M7-T04 在封存之后比较 |
| 069-02 | 包与版本身份 | build 清单 | `hoh --version`、doctor 与 Web 资产 |
| 069-03 | 历史身份当时的值与标签 | 合并前记下的值 | 由 069-05 与 CR-031 r2 的 History 页承担 |
| 069-04、-05 | 最终状态、缺项、归属与范围 | 手写的 profile 结果与缺项清单 | Quality、Timeline、History 与 PTY |
| 070-01、-04 | 新旧差异、兼容与漂移诊断 | 独立固定的矩阵与已知用量 | 导出的差异报告；doctor 与状态页 |
| 070-02 | 阻塞的 Run、状态与出路；当前与待生效的版本 | 手写清单 | 真实的维护入口 |
| 070-03 | 恢复后的活动、时间与用量 | 升级前记下的期望历史 | 恢复后的界面 |

**以 M4、M6 的验收为准。** M7 领取时按届时已验收的产出重核输入与字段；有差异时先解决差异再冻结测试，不以改期望值的办法让各层一致。

## 遗留清单与独立审计的回归清单（r2，应改 3）

状态于 2026-12-17T07:29Z 重读，取自 main `196e88d26` 的提交（比 r2 的输入基线 `8fff6bc71` 只多 PR #294 的测试改动与审查记录，受锁文件没有变化）、主会话的跟踪记录与 `.hoh-dev/m4-low-backlog-lead.md`。处置一栏依次说明发现、复现、修复、合并与验收：“合并”指已在 main 上，“验收”指在正式候选上通过所属检查，没有一项因为合并就算验收。提交一栏写主题；已在 main 上的另写哈希，只在分支上的不写哈希，因为 rebase 合并会改写它。正式候选一栏在 M7-T04 冻结最终候选之前都是“未绑定”。M7-T01 领取时按届时状态更新；更新状态不能代替这里写明的任务与断言。

| 项 | 处置 | 提交 | 正式候选 | M7 的任务、检查与断言 |
|---|---|---|---|---|
| IAUD-001 上下文占用取累计值（REQ-014） | 已发现、已复现、已在分支修复且审查通过；未合并、未验收 | 分支 `task/M4-ctxuse`：`M4: context usage: context_used per producer, the projection reads only it (T11S2D5-R-105) (REQ-014)`；记录 `M4: context usage review record: the verification round passed, its mediums fixed by fix 5c and lead-checked (REQ-014)` | 未绑定 | M7-T03（soak）：占用与被取代的 Attempt；M7-T04 复收。合并之后另取新的 live 证据 |
| IAUD-002 分析未随新 Attempt 重置；CR-064、CR-066 | 已发现、已复现、已在分支修复；未合并（排在 IAUD-001 之后）、未验收 | 分支 `task/M4-ctxhist`：`M4-ctxhist: CR-064: migration 7 attempt_bindings (REQ-014)`、`M4-ctxhist: CR-066: attempt_bindings triggers re-admit and follow task inserts (REQ-014)` | 未绑定 | M7-T03（soak）：STARTING、RUNNING 两个边界；M7-T06（deployment）：迁移 007 的升级 |
| IAUD-003、006–010、012 | 已发现；复现与修复待 IORACLE 第 2 部分；未合并、未验收 | 尚无提交 | 未绑定 | M7-T03、M7-T04：未聚焦的活动、最近活动、耗时、分支、阶段，各有外部期望与诱饵 |
| IAUD-004、011 | 已发现、已复现、已修复、已合并；未验收 | `ee7c1b3bc` `M4: ioracle-a: the block and Timeline facts a user reads have hand-derived oracles in the drawn buffer and on a real host's terminal (IAUD-004, IAUD-011) (REQ-011, REQ-012)` | 未绑定 | M7-T02（web-e2e）、M7-T04：折叠行的手工计数、空集与缺口 |
| IAUD-005（IORA-A-001、CR-065）摘要截断 | 已发现、已复现、已修复、已合并；未验收 | `626cc3c79` `M4: ioracle-a: a cut public summary ends with a mark (CR-065; IAUD-005) (REQ-013)` | 未绑定 | M7-T02（web-e2e）、M7-T04：512 与 128 字节的边界标记，完整公开文字仍可取得 |
| IORA-A-002 读取进度 | 已发现、已复现、已修复、已合并；未验收 | `39f0797d4` `M4: ioracle-a: a body read's progress is drawn when a page arrives (IORA-A-002) (REQ-012)` | 未绑定 | M7-T02（web-e2e）、M7-T04：600,000 字节正文在第一页到达之后进度大于 0 |
| IORA-A-004 恰 4 MiB 正文显示的等待原因 | 已发现；原因仍未证实；未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T02（web-e2e）、M7-T04：在受控的缓存余量与读取槽位下，恰 4 MiB 的正文显示的等待原因等于当时真正的原因；查明之前不写成已知缺陷或已修复 |
| IAUD-013、014 | 已发现；仅为信息，没有修复义务 | 不适用 | 未绑定 | 保留上游的独立对照，裁定没有新的阻断断言 |
| TOKACCT 逐 Attempt 的消耗口径 | 已发现、已复现、已修复、已合并（PR #290）；未验收 | `b4e8bab8e` `M4: TOKACCT fix3: one comparable scale per baseline, a rewrite seen per notification, the whole predecessor order, per-result rejection and identity before the zero (DC-TOKACCT Amendment 3 T18-T22) (REQ-042)`；记录 `841d1cdb2` `M4: TOKACCT review record (REQ-042)` | 未绑定 | M7-T03（soak）：消耗与占用、费用分开；测得的 0 只按完整的 `refused_unused` 条件 |
| 用量与原生格式的已知界限（TOKACCT-L1 至 L5、BNTK-R-400、BNTK-R-401、PROTO-CLAUDE-APIERR） | 已发现；L5（medium）按 AC 延期，其余为 low 延期；未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T02、M7-T03：能识别的写未知与原因，不反推用量或费用；`codex exec` 看不见的远程压缩只写可能少算的统计边界；M7-T06（070-04）在版本变化时重核原生格式 |
| S2D1-R-603 按原始字节核对 argv 与环境 | 已发现、已复现、已修复、已合并；未验收 | `3cb01aae5` `M4: low22: raw-byte proof/environ/real_uid and RB1/RB4/RB8 coverage (S2D1-R-600, 601, 603, 604) (REQ-014)` | 未绑定 | M7-T03（soak）：在真实运行上复核实际的 argv 与 PATH |
| S2D3-RCA-003 取消时轮次未闭合（medium） | 已发现（来自一次真实 live 运行的证据），尚无失败测试；按 AC 延期，未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T03（soak）：有未闭合轮次的 Run 被取消后，终态隐藏尾部的 `iteration_id` 只接受 CR-028 D3 的 null，其他差异照常失败；M7-T02 核对来源与缺失原因 |
| S2D3-RCA-004 取消时未取得原生身份 | 已发现（同一次 live 运行），尚无失败测试；low 延期，未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T03（soak）：因别的职位失败而取消时，没有落库的 native_session 记为 NOT_OBSERVED，不写成通过或身份为空；M7-T02 核对来源与缺失原因 |
| S2D3-RCA-005 兄弟职位的 raw_usage 边界 | 已发现（同一次 live 运行），尚无失败测试；low 延期，未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T03（soak）：兄弟职位采用 main 对受控取消回合的实现（`196e88d26` 的 `crates/hoh-app/tests/public_streams_live/driver.rs` 1340–1359 行与 `judge.rs` 603–674 行；ADR-045 第 204 行）；兄弟职位今天仍按整份日志判定（`driver.rs` 2332–2347 行）。边界是取消之前已提交的部分（`seq < cancel_seq`，`cancel_seq` 是该 Run 的 `run.cancel_requested` 的 seq）中最大的 `received_offset`；`offset` 严格小于边界的用量帧须在这些部分中有自己的对应部分，等于或大于边界的不要求，断言含恰好等于边界的一例。反方向的核对保留：每个已提交的活动或用量部分，不论在取消之前还是之后提交，都须在整份原始日志中有自己的帧，且数值一致。M7-T02 核对来源与缺失原因 |
| S2D3-RCA-006 实际移除的 PATH 项 | 已发现（同一次 live 运行）；low 延期，未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T03（soak）：证据的 `path_removed` 列全实际移除的项，含包装脚本移除的；M7-T02 核对来源与缺失原因 |
| PROMPT-DEVPATHS、VERIFY-SKILLS、S2D-RCA-007P | 已发现、已复现、已修复、已合并（PR #242）；未验收 | `8473cc3fd` `M4-T11: S2-e PROMPT-DEVPATHS: inline portable role and skill contracts (REQ-046/REQ-053)`、`a1e409284` `M4-T11: S2-e VERIFY-SKILLS: restore verification skill phases (REQ-046)`、`44365a838` `M4-T11: S2-e strip inherited HoH context at host and agent boundaries (REQ-014/REQ-053)` | 未绑定 | M7-T02（deployment，069-02）：在无关项目中核对已安装的引用；M7-T03（soak，067-03）：Skill 阶段与环境隔离；M7-T04 复收 |
| LIVE-PII-1 登录状态探测写出账户身份 | 已发现、已复现、已修复、已合并（PR #287）；未验收 | `04e3c37ac` `M4: LIVE-PII-1 fix1: the probe masks everything outside decoded values, unknown keys, digits and every @ run, and records UNKNOWN when a redaction fails (LIVEPII-R-100..R-106) (REQ-014)`；记录 `dcfe87835` `M4: LIVE-PII-1 review record (REQ-014)` | 未绑定 | M7-T03、M7-T04：证据不含账户身份 |
| FLAKE-62 合法的提前刷出（测试缺陷，与 CR-062 无关） | 已发现、已复现、已修复、已合并（PR #285）；未验收 | `7d0302a1e` `M4: FLAKE-62: both storage shapes pinned with a controllable clock, the host test checks each part against its published length (REQ-012)` | 未绑定 | M7-T04（integration）：存储形状与逐部分长度的证据只取自该检查的 `m4t05_s5b`（`crates/hoh-app/tests/m4t05_s5b.rs` 499、667–672、868、904–933 行，由 `scripts/product/cargo-tests.sh` 第 15、71 行运行）；两种存储形状都是合法结果，各部分与自己公布的长度比较，不固定只接受一种。M7-T04（tui-pty）另列：只收界面上的观察，它运行 `tui_pty` 与 `tui_matrix`（`scripts/product/tui-pty.sh` 第 23、31 行），不作存储形状或长度的证据 |
| FLAKE-69 host 停止后 TUI 找不到它（产品缺陷，REQ-005） | 已发现、已复现、已修复、已合并（PR #291）；未验收 | `312174225` `M4: FLAKE-69 fix3: an end reason is said inside an outage, and the outage flag is cleared only by a usable 200 (FL69-R-300..R-303) (REQ-005)` | 未绑定 | M7-T03（soak）：用外部时钟独立计时就绪与重连 |
| FLAKE-79（重新定性：分支上的测试缺陷，不是负载抖动） | 已发现、已复现、已修复、已合并（PR #291）；未验收 | `511f95280` `M4: FLAKE-79: the request-counting proxy holds nothing, so test_012_02's client finds its host before the 10 s budget (REQ-005, REQ-012)` | 未绑定 | M7-T04（tui-pty）复收；保留重新定性的记录，不当作产品缺陷或负载抖动 |
| FL79-R-102 挂起的 host 约两倍等待后才报告 | 已发现，是未决的产品问题；未复现、未修复、未合并、未验收 | 尚无提交 | 未绑定 | M7-T03（soak）：host 挂起而不应答时，用外部时钟量从开始等待到报告的时长，与消息所写的 10 s 比较；结论先按 ADR-021 与 REQ-005 核对 |
| FLAKE-80（IORA-A-003）单次读屏早于重绘；同类 FLAKE-78、82、83 | 已发现；归抖动修复包 B，按代码推断由包 A 的栅栏排空覆盖；包 B 的自测已用四项各自的配方复现并证明（在包 A 合并之前的 `8fff6bc71` 上失败、在包 A 上通过），正在第 1 轮独立审查中；包 A 已合并（PR #294），但它的提交没有认领本项；本项未验收 | 包 A：`de3db438f` `M4: flakefix-a: drain the fence, allow one legal end gap, start the holder first, handshake environ, settle by prefix (FLAKE-70, FLAKE-72, FLAKE-73, FLAKE-74, FLAKE-75, FLAKE-76, FLAKE-77) (REQ-016, REQ-012, REQ-027, REQ-005, REQ-011)`；包 B 对本项的证明尚无提交 | 未绑定 | M7-T04（tui-pty）：重绘的回归，每次按键之后以有界的等待读屏，并保留首次失败 |
| FLAKE-81、84 驱动或守护进程退出而证据已删 | 已发现；触发原因仍未证实，未复现、未修复；包 B 已在分支上实现失败时的诊断（退出码与有界的文件末尾写进失败信息），正在第 1 轮独立审查中；未合并、未验收 | 分支 `task/M4-flakefix-b`：`M4: flakefix-b red: a late retry without an answer outlives the 10 s window and loses DB_FULL, the hold guard misses a worker inside the product's bound and keeps the hold, failures say nothing of their own files, X is taken as alive (FLAKE-71a, FLAKE-71b, FLAKE-81, FLAKE-84, FLA-R-104) (REQ-010, REQ-064)`（失败测试）、`M4: flakefix-b: the hold guard waits for the product's own bound and always lets the worker go, the failures say their files' ends, X is ended (FLAKE-71a, FLAKE-81, FLAKE-84, FLA-R-104) (REQ-010, REQ-064)`（诊断） | 未绑定 | M7-T05（integration）：失败时须留下驱动日志与退出原因；另一次运行成功不抹掉失败 |
| S4B2S1-OUT-01 终端表的再生成测试 | 已发现、已复现；未修复、未合并 | 尚无提交 | 未绑定 | M7-T02 写双平台驱动之前由原 owner 收口，并接入自动检查 |
| COMMON-TERMGROUP（`tools/common.py` 受锁） | 已发现；待确认；未修复、未合并 | 尚无提交 | 未绑定 | M4 的 QA 前 low 与抖动修复包：先写失败测试确认，再按它自己另行批准的 CR 修复，把 DC-FLAKE68 的 S1（次序按其 Amendment 1）用于 `terminate_group`：组长进程未回收时排空进程组，然后回收它，并证明 `killpg(pgid, 0)` 返回 ESRCH。M7-T04：在最终冻结之前核对本项已在最终候选上收口，即修复已合并，且它的失败测试在该候选上运行的 kit 自测中通过；届时仍未收口即记 BLOCKED，交 CTO。本 CR 不授权修改这个受锁文件 |
| M4-OPENAPI-SPECS、CR062-OBS-1 | 已发现、已复现；由 M6-T02 实现，未合并、未验收 | 尚无提交 | 未绑定 | M7-T02（web-e2e）、M7-T04：Specs 与 Quality 背后的证据 |
| S2E-MANIFEST-REL、S2E-MANIFEST-DOC、CR062-OBS-2（kit 的清单漂移） | 已发现、已复现；由 kit 任务处理 | 尚无提交 | 未绑定 | 与产品的 manifest 分开；M7-T02 只核对产品归档，kit 的核对另列 |
| CI-SPLIT、FLAKE-41 CI 的分工与时限 | 已发现、已修复、已合并；不是产品验收项 | `5f321ccef` `M4: CI-SPLIT skip MIR codegen in ui_glyph_inventory and split product CI across parallel jobs (REQ-062)`、`f54fbc29d` `M4: FLAKE-41 the bundle CI job's hang guard is 30 minutes, bounded to 30..45 by the workflow contract (REQ-062)` | 未绑定 | M7-T05、M7-T02：加入重测试时分别记录各 CI 任务的耗时；M7-T06 把 TEST-029-03 计入 deployment 的预算 |
| CR032-OBS-01 读到尚空的 pid 文件 | 已发现、已复现、已修复、已合并；kit 的测试，不作产品验收 | `fa56c1822` `M4: FLAKE-27 the stubborn grandchild's pid file appears whole or not at all (bootstrap kit test)` | 未绑定 | 应用时的常规检查核对 |
| FLAKE-58 work_scope 记录的竞争（与上一项不同） | 已发现、已复现、已修复、已合并；未验收 | `b1a831174` `M4: low23: wait for the work_scope record, the caller's clock and one proc read (FLAKE-34, FLAKE-57, FLAKE-58) (REQ-064)` | 未绑定 | M7-T04 在正式候选上复收 |

**main 上其他 CR 对 M7 的约束（CR-033 至 CR-065）。** CR-031 r2 的同名表对 M7 同样成立；下表只列 M7 另外直接消费的条目。050 与 055 没有对应文件，不引用；CR-064、CR-066 只在分支上。其余照旧适用，不放宽、不新增例外。

| CR | M7 的消费 |
|---|---|
| CR-036 | 067-03、069-03：源暂不可读是可重试的 503，与规格不符分开，没有产生效果 |
| CR-038、039 | 069-01、-04 各自核对共同约定 14 的十一个 started 用例；067-04 记录被继承忽略的 SIGINT 的实际处置 |
| CR-042 | M7-T05 使用绑定来源的预制 002 夹具，五阶段与各自的上限不变 |
| CR-044、046 | 068-02、-04 与 069-03 用 generation 与 H 绑定的有界读取；重建中的 200 显示“重建中”，不显示为 0 或没有历史 |
| CR-047 | 语句观察只在 debug 构建中；发布测量用交付形式的二进制 |
| CR-048 | D10 的期望字素由已提交的两平台表决定；末列例外须有布局守卫与每条路径的光标证明；界面字形与中文正文的断言不受它影响 |
| CR-049 | 067-02、070-04：实际传输的公开流与核心兼容分开核对，未映射的明示 |
| CR-052 | M7-T06 测迁移 006 之后的升级；最新的 Attempt 不从事件窗口推断 |
| CR-053 | 改动所列的受信读取文件时用两名互补的审查者，编号段不相交 |
| CR-054 | 067-02、069-01：被扣留的最终回答与未知阶段不算公开证据 |
| CR-057、058、059 | 必需的测试不得被编译条件排除；嵌套输出里的通过不能盖住失败的外层命令 |
| CR-060、063 | 检查块只来自登记的检查执行，diff 取冻结时的累计补丁；只有登记为文本的对象才读正文 |
| CR-061 | M7-T03、M7-T04 按 ADR-045 绑定实际的实现、扩展根与采样 |
| CR-062 | 067-03、070-01：有界附着、已提交的分页与单独的 SSE 游标 |
| CR-065 | 069-05 与 M7-T04 核对截断标记与完整公开文字 |

## CTO 问题与已采纳决定（2026-11-22）

来源：CTO决策文件 `/home/ai/dev/hoh/.hoh-dev/evidence/spec-drafts-cto-decisions.md`，明确“CR-032 (M7) D1-D7: recommended defaults adopted”；原文快照保存在 `/home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d2/cto-decisions-2026-11-22.md`（sha256=`fb16875dd4198c86153f2b8172982a61bfbe877f32b939458204fba1a7400a2c`）。下表保留问题与推荐默认的来由，状态全部为**已采纳**，不是等待再次回答。决定采纳不等于本CR已通过独立设计审查或正式应用。

| ID / 状态 | 原问题与采纳的推荐默认 | 理由、落点与执行前提 |
|---|---|---|
| D1 已采纳 | 每60s持久心跳、正常间隔≤120s；execution.json起止窗口内每个完整连续24h区间≥1个计入≥20总数的唯一可追溯有效live轮次；超24h额度等待导致分布失败时重跑完整窗口，不延长/暂停 | 排除开头跑完后空转；AC-067-01/02与分布负例，区间判据见共同约定2 |
| D2 已采纳 | 受控故障外层观察≤120s、观察者不中断；kill→reconcile完成/host-ready各≤30s | 保留CR-028更严恢复界限；AC-067-03/04，完成事件/新host_epoch身份与健康响应及同钟UTC对齐见“恢复观察与时钟对齐”。观察者失效或候选漂移重开完整窗口，保留失败、不拼接、不暂停原deadline/预算；实测不符交CTO重规划，不放宽时限 |
| D3 已采纳 | 复用M4唯一reference/runner与同次重测样本；宿主后端配置+设备映射证明SSD；先测全五阶段成本再冻结预算 | AC-068-01..04；integration仍3600s（工作≤3000s、清理300s、调度300s），缺SSD证明BLOCKED，成本装不下交CTO重规划，不能改阈值/timeout或删场景 |
| D4 已采纳 | 固定版本化回归集覆盖三类变更，复用M5备份与M6安装/资源升级；旧版本取真实交付包，不兼容schema只从有效备份恢复 | AC-070-01..04；无新Shell子命令。共享deployment先测成本，时限按应用时计划值，任何变更仅按CR-031 C12由CTO在实测后决定（共同约定8），接口按A3/A5最终应用结果复核，缺能力补前序 |
| D5 已采纳 | 有原生证据才记诊断failure_class=provider_content_filter，复用M5 AC-051-04；不是能力不足/成功、不加HCP枚举，过滤不自动耗尽重试，交既有决策路径；额度仍等待不fallback | AC-067-03，M7-T03只在soak中观察并核对M5-T03交付的三底座原生Attempt分类；最终缺覆盖按A3先补前序CR；若需要改变FailureClass/协议语义，先提出前序补充CR，不借本稿授权 |
| D6 已采纳 | 复用M6最终manifest，以构建工具真实路径、提交/输入/产物hash逐文件核验；缺字段随负责驱动交付并锁定契约 | AC-069-02，M7-T02；格式按A5重核，不另建第二清单、不用版本字符串替代，受锁字段改变另有具体CR |
| D7 已采纳、问题关闭 | 沿自举路线先实现与逐TEST诊断，AC保持未验收；只有M7-T04收取同一最终候选全量证据；不伪造PASS、不改Runtime门禁 | T02/T03顺序实现不以前序全v1 traceability PASS解锁；最终产品AC与发布只由T04完整证据判定。未来迁入Runtime另核合法机制，不改变现eligible规则；当前实施路线不再标为应用前阻塞 |

第3稿新增决定沿同一CTO来源 `/home/ai/dev/hoh/.hoh-dev/evidence/spec-drafts-cto-decisions.md` 的“CR-032 r2 CR32D-55 / CR32D-51”条目（2026-11-22）；本次快照为 `m7-spec-d3/cto-decisions-2026-11-22.md`，sha256=`9d34f0ca2e47d05fca38a47d2031ef9ead97230f4cd0bc23482c7a962c7cc140`。D1–D7原采纳记录仍保留，上表D4与下面D8/D9是该决定的落实。

| ID / 状态 | 问题与采纳默认 | 落点 |
|---|---|---|
| D8 已采纳（CR32D-51） | M7采用M7-T01应用时检查计划的deployment timeout；任何变更只通过CR-031 C12的先实测、再由CTO决定规则，M7不自行调整 | A5、共同约定8、REQ-070行为、T02/T06 done_when、D4 |
| D9 已采纳（CR32D-55） | 每个非终态Run都出于安全目的阻塞升级/维护；用户文档与拒绝消息必须点名阻塞Runs及出路（完成或取消） | AC/TEST-070-02、多Run与全清对照、REQ-070行为、T06文档义务；既有Attempt/effect/租约条件保留 |

r2 的所有者决定行（2026-12-17）。D1–D9 不变。下面四行不在 CTO 的批准之内，也不由本 CR 选择；没有决定之前，相应的正式工作为 BLOCKED，其余可以继续。

| ID / 状态 | 问题 | 现有事实与建议 | 影响与时机 |
|---|---|---|---|
| OQ-M7-1 · OPEN，等待所有者 | 能否由所有者或宿主管理员提供本 VM 项目卷的存储后端配置与到物理 SSD 的映射？或指定另一台参考机（须另行审查与重新绑定） | 来宾内只见 ext4 在 `/dev/sda2`、KVM、`QEMU HARDDISK`、ROTA=1，既不能证明也不能否定宿主介质；来宾有 8 个 vCPU 与约 63 GiB 内存，参考的 4 vCPU/8 GiB 由测量的 slice 限定，不是本机规格的证明。建议：提供带日期的后端配置与映射 | 阻塞正式的 M7-T05 与 M7-T04 的 REQ-068；不影响实现、功能测试与演练 |
| OQ-M7-2 · OPEN，等待所有者 | 哪两个连续 96 h 的时段可以免于维护与重启（来宾、宿主、存储与外部观察者）？ | M7-T03 与 M7-T04 各须一次成功的完整运行：两次合计至少 144 h 观察、至少 40 个被接受的轮次，每次各≥259200 s 与≥20 轮。两次不合并，不拼接；96 h 是检查的上限，不改变 72 h 的要求。历史的开机时长不证明将来的连续性 | 临近 M7-T03 与 M7-T04 时各确认一次；只影响排期 |
| OQ-M6-1 · 仅在仍未决定时继承 | CR-031 r2 的 OQ-M6-1：经转发的浏览器与检查自己拉起的浏览器都不是 user 来源，三条 AC 的批准子句怎样证明 | 沿用 CR-031 r2 的 PROPOSED 写法与现状（拒绝转发的批准）；本 CR 不重述选项。一经决定即删去本行的 OPEN | M7-T04 收取 AC-060-03、AC-061-01、AC-061-03 |
| OQ-M7-3 · 有条件，已触发，等待所有者 | 正向升级（AC-047-03）与全部非终态的拒绝（D9）怎样并存？ | 没有找到已经是既定交互的单一授权路径（第 1 轮审查同样没有找到）；事实、依据与 PROPOSED, pending owner 的四点（显式安装、维护入口的拒绝、schema 迁移、在线备份）见“升级路径与维护边界” | 阻塞 M7-T06 的分界实现与含 OPEN 标记的对象写入契约；两项测试义务都保留 |

CR-031 C1由**所有者于2026-11-22批准**，来源同上及本次委派：静态Web外壳无需token，Host/Origin校验保留，每个`/v1`请求token-gated；docs/03的措辞为“每个API请求”，token不进入服务日志或Referer。A5及M7对Web/交付的假设按此执行，不重新请求批准。

当前没有未回答的CTO选项（r2：所有者的四行见上）。前序能力、SSD证明与合并检查成本是实施时的实测条件，不是已采纳决定的pending标签；若不能在现有CONTRACT架构、范围与门禁内满足，则记录实测证据、保留未验收状态并提交阻塞CTO问题，不自行降低要求。CR-031 C12不被本稿撤销或自行执行：任何deployment timeout变更均先实测、交CTO决定。

## 审查记录

### r2 的审查

**第 1 轮：FAIL（2026-12-17）。** 新的 Codex 会话审查 `9d3975a5..39bdf5f3` 的差异，受审文件 sha256 为 `e5676881d81d141345a5ab7f5180b311897965f904c1d64502c55d54ff04ec54`。1 条 critical（R-100）、4 条 high（R-101..R-104）、4 条 medium（R-105..R-108）、2 条 low（R-109、R-110），编号前缀都是 CR032R2。机械检查通过；OQ-M7-3 保持 OPEN 被确认为正确；AC-069-05 的拆分、断网子场景的 120 s 上限、能力前提表与闭包表的就地改写被接受。报告在主仓库 `.hoh-dev/m7-planning/cr032r2-review-codex-final.txt`，证据在同目录的 `cr032r2-review-codex-evidence/`。

**修正 1。** lead 于 2026-12-17T05:12:54Z 裁定十一条全部修正，并确认与补充 OQ-M7-3 的 PROPOSED 文字（裁定文件的 “Review round 1” 一节）。修正由新的 Claude 会话写成，逐条落点见“r2 修订”表中标有“修正 1”的行。没有改变 AC、场景与任务的数量。

**第 2 轮：FAIL（2026-12-17）。** 新的 Codex 会话审查修正 1 的差异（`39bdf5f3..6036b7be`）、它的引用链与回归：R-100..R-103、R-105..R-110 已修正，R-104 未完全修正；1 条 high（R-200，COMMON-TERMGROUP 一行没有承接任务）、2 条 medium（R-201 FLAKE-81/84 的状态落后、R-202 取消边界不明）、1 条 low（R-203 FLAKE-62 的证据归属）；修正 1 的四处不确定都被接受；机械检查通过。报告 `.hoh-dev/m7-planning/cr032r2-review2-codex-final.txt`。

**修正 2。** lead 裁定四条全部修正（裁定文件的 “Review round 2” 一节），由新的 Claude 会话写成（`5340db47`，+10/−6 行），逐条落点见“r2 修订”表中标有“修正 2”的行；FLAKE-80 的状态字样随之更新。计数不变。

**第 3 轮：PASS（2026-12-17）。** 新的 Codex 会话审查修正 2 的差异（`6036b7be..5340db47`）：R-200..R-203 均已修正，没有新的 critical、high、medium 或 low，也没有范围外 backlog；顺序应用、relock（revision 47）、validate、闭包（17 行、78 处引用、0 处不符，三个反例被拒）与 kit 自测（2267 项 OK）均通过。报告 `.hoh-dev/m7-planning/cr032r2-review3-codex-final.txt`。随后由 CTO 依 CR-003 D1 批准 r2，OQ-M7-1、OQ-M7-2、OQ-M7-3 不在批准之内。r1 第 2 轮留下的两项范围外 backlog 已由 r2 收口（应改 1）。

“r1 的记录”一节的两轮是历史，不能作为 r2 的审查依据。

### r1 的记录（历史）

第1轮独立设计审查：reviewer **Grok / grok-4.7**，原生session **01a1ff66-9c22-76d0-8222-4ffc486e14b6**；attempt **f7f36acb-96af-4f94-a5f2-98f4fd3ca87a**，2026-11-21 18:37:55–18:56:29 UTC。入口记录 `/home/ai/dev/hoh/.hoh-dev/evidence/m7spec-review-grok-r1.out` 指向原生attempt的`stdout.jsonl`；以其最终`hoh-report`为准，结论 **FAIL**，1 high、6 medium、3 low。受审提交为第1稿`535b4469`，CR字节sha256=`a19f912a6d116d69352a041172a701569b3dedbcef737439c4c2b11c567bf626`。原生attempt路径为 `/home/ai/dev/hoh/.hoh-dev/attempts/f7f36acb-96af-4f94-a5f2-98f4fd3ca87a/attempt.json`；本轮提取报告与attempt副本在主仓库`m7-spec-d2/`证据目录的`review-r1-report.json`、`review-r1-attempt.json`。没有把进程退出0当成审查PASS。

| finding | 原等级 | 第2稿处置 |
|---|---|---|
| CR32D-01 | high | 已修文本：067-01 then/场景pass_criteria强制每个连续24h区间≥1真实轮次，补集中完成后空转负例，D1记已采纳 |
| CR32D-02 | medium | 已修文本：D1–D7写明2026-11-22采纳及来源，移除D7待回答/应用阻塞，保持实现先行、AC未验收、T04同候选全量收证 |
| CR32D-03 | medium | 已修文本：067-03 then/场景同时要求kill→reconcile与host-ready各≤30s；≤120s为包含证明的外层观察窗口 |
| CR32D-04 | medium | 已修文本：A5绑定CR-031快照并点名T05/T06/T03与verify闭包；共同约定8及T02/T06 done_when先测合并deployment成本、保留3600s，新增测试纳入NO_TESTS必需集 |
| CR32D-05 | medium | 已修文本：067-02 then/场景写明CLI新建、Web增量、跨模块Bug及功能正确性/回归捕获/错误验收/总资源/人工干预五项记录 |
| CR32D-06 | medium | 已修文本：070-02给出除CANCELLED/FAILED/COMPLETED外全部runs.state，逐态矩阵含PAUSE_REQUESTED、CANCEL_REQUESTED |
| CR32D-07 | medium | 已修文本：068-01/02与M4对应TEST使用本候选同次§5.1唯一重测样本，独立断言不重复采样，先测成本、不足交CTO |
| CR32D-08 | low | 同段已修：原summary由全部AC共同覆盖，新增逐条承接表，不把AC-01等同整项验收 |
| CR32D-09 | low | 同批场景已修：067/068/070各场景明确test_NNN_MM，069保留；16条均核对 |
| CR32D-10 | low | 同段已修：070-03 then/场景要求用户单元ExecStart解析到新binary、经单元重启、MainPID映像与健康证明，闭包点名M2-T14 |

第2稿处理了本轮10项，无延期low；不改写首轮FAIL。随后独立第2轮已核对这些修复，结果如下。

第2轮独立设计审查：reviewer **Claude / claude-opus-5-5**，原生session **77090e39-c166-4bef-bfdc-c4c276727b9b**，attempt **9954fcd3-a56b-498f-b1e6-09482ae3fa54**，2026-11-21 20:04:33–20:09:52 UTC。审查范围为`535b4469..303a81a0`修复diff、相关调用链与回归；入口 `/home/ai/dev/hoh/.hoh-dev/evidence/m7spec-review-claude-r2.out`，以其指向原生stdout.jsonl的最终`hoh-report`为准：**PASS，无critical/high，2 medium、4 low**。首轮10项已由该轮确认修复。报告/最终正文/attempt已固定在 `m7-spec-d3/review-r2-report.json`、`review-r2-final.md`、`review-r2-attempt.json`；进程退出0不代替报告结论。

| finding | 原等级 | 第3稿处置与核对依据 |
|---|---|---|
| CR32D-50 | medium | A3/承接表、067行为/AC/场景、T03 done_when与D5统一为只观察/核对M5-T03分类；读取CR-030第2稿REQ-051 behavior后确认映射唯一写者，缺前序能力先补前序CR |
| CR32D-51 | medium | A5、共同约定8、070行为、T02/T06 done_when、K5与D4/D8均采用应用时计划值；读取deployment.sh/检查计划和CR-031 C12，按CTO决定保留先测后决规则 |
| CR32D-52 | low | 067-01及场景、共同约定2/D1点名execution.json起止；区间轮次与≥20采用同一有效集合；超24h额度等待造成分布失败须完整重跑，不延长/暂停；核对execution schema/run_check/release_gate的窗口与计数路径 |
| CR32D-53 | low | 读取host启动/reconcile、持久事件生产、client就绪与health路径及ADR-023决定6；新增“恢复观察与时钟对齐”，067-03及场景绑定新epoch事件/身份/真实200和外部同钟UTC样本 |
| CR32D-54 | low | CR-031输入纠正为39386bf0，按字节摘要核对；ce5260a9及已采纳C25/C26列入A5应用重核并保存快照，保留其第3轮设计审查条件 |
| CR32D-55 | low | 读取runs.state与取消收口路径；D9记录CTO有意阻塞全部非终态的裁决，070-02 then/场景与T06要求完整阻塞Run清单和完成/取消指引，含多Run与取消尚未终结不放行 |

本轮六项均修入文本，无延期CR32D-50..55。以上处置和机械检查是**自测，非验收**；第2轮PASS针对第2稿，不能替代主会话对第3稿修复diff的核对。按本次委派轮次上限，主会话核对本次diff后收口，**不再发起新的审查轮次**，本次未运行审查Agent。

第2轮正文还给出两项**修复范围外backlog**（未编号、未定级；不替审查者补造等级）：AC-067-03断网恢复未给外层窗口上限；TEST-068-01/02把“先测五阶段成本”的任务义务放进测试步骤。保留到M7后续low清理/实施前核对，本次不扩大修复diff，不默认为已解决；来源`review-r2-final.md`的“修复范围外，记入backlog”。

## 影响、不变内容与正式应用清单

拟应用文件：`contracts/requirements.json`、`contracts/acceptance-scenarios.json`、`contracts/development-tasks.json`，生成的`docs/02-functional-spec.md`/`docs/18-traceability.md`，以及依法relock的`contracts/baseline-lock.json`。`docs/24-dev-lessons-to-product.md`只在正式应用时标注吸收。四个旧AC/TEST ID、70需求全集、现有check ID/owner与release_class/targets完整保留。 r2：另在应用时同步 docs/08、goal.md、docs/23 与 README.md 中门禁命令的写法（两种旧字符串见应用步骤第 3 步）。

本CR不更改CONTRACT、release-policy、协议/候选/执行/soak-event schema、既有检查argv或生产代码。上文驱动、profile迁移、manifest补齐、安装/用户文档等义务由各实现任务在真实交付时更改；需受锁契约增字段时先具象化补充CR，不用本草案空白授权未来任意schema变更。既有14个检查、required gate与soak最低时长/轮次不变，任何额外声明工件只增加不删除。因规格和测试数改变，旧候选全部重新冻结/验证；本文无复用历史PASS的例外。

### 应用时的步骤（r2，M7-T01 领取时，M6-T04 之后）

应用的对象是已经应用 CR-030 r2 与 CR-031 r2 的 main，不是 r1 写作时的基线。步骤以这里为准；下面 r1 的一段保留为历史，它的应用脚本不能直接使用。

0. **先收口所有者的决定。** OQ-M7-3 决定之后，把带 OPEN 标记的文字收成一种：REQ-070 的 r2 behavior、TEST-070-02 的 r2 步骤、M7-T06 的 done_when，以及“升级路径与维护边界”一节；经差异审查后再应用。未决定时不得把含 OPEN 标记的对象写进受锁契约，也不得自行取 PROPOSED 的写法。OQ-M6-1 在 CR-031 r2 应用之前已经收口，届时删去继承行。OQ-M7-1、OQ-M7-2 不阻塞应用，只阻塞正式的性能与 soak 运行。
1. **重核。** 确认 M6-T04 已完成；按当时的 main 核对 A1–A7、移交表、闭包表（连同反例）与回归清单的状态；CR-030 r2、CR-031 r2 在批准之后有改动的，重查引用它们的各项。有变化的先写进本 CR 的更正并经审查。
2. **次序。** 三份 CR 各自应用、各自重锁：先 CR-030 r2，再 CR-031 r2，最后本 CR。本 CR 的片段是完整对象：四个需求对象、17 个场景、六个 M7 任务，按 id 整体替换；替换 M7 任务之前与 main 上的对象逐字比较，D10 与后来增加的条款并入。其他需求、场景、任务、检查计划、release-policy 与协议都不动。
3. **同一提交中的文档。** 把 docs/08 的 M7 行、goal.md 的 M7 行与 docs/23 第 7 行中的 `release_gate --profile v1`，以及 README.md 第 16 行的 `release_gate.py --profile v1`（含 `.py`），改为 `python3 tools/release_gate.py --manifest <path>`（清单内 profile=v1）；改完用 `profile v1` 检索一次，确认这些文档中没有遗漏；docs/24 的九条与原有六条标注“CR-032”及承接任务。docs/11、docs/12 的升级说明随 M7-T06 交付。
4. **机械步骤。** 把状态写为 APPROVED 并记批准人；`python3 tools/gen_spec_views.py`；`python3 tools/baseline.py relock --cr docs/cr/CR-032-m7-detailed-spec.md`；`python3 tools/validate_bundle.py`（预期 70 项需求、70 项 detailed、314 条 AC、86 个任务，另有 CR 改变计数的以当时为准）；`bash scripts/check.sh --bundle`；`cargo test --workspace --locked`；提交。重锁之后本文件不再改动，审查记录写在 `reports/reviews/`。
5. **实现任务自己的改动。** 三个检查的 argv、tui-pty 与其他检查的产物声明由 M7-T02、M7-T03、M7-T05 随各自的驱动提交；需要改受锁契约或门禁工具的，各以一份新的、已批准的 CR 重锁。

r1 的应用说明（历史）：正式应用依次：确认M6-T04与所有能力假设、执行已采纳D1–D9及C1；独立规格审查按docs/19收敛并由CTO按docs/21批准；领取M7-T01后核对当前main/锁/任务状态与用户改动；按片段合并并再核逐AC闭包；生成视图、relock、bundle；按docs/24规格影响闭包经验，在真实应用时运行完整`cargo test --workspace --locked`及受影响静态检查，核对契约与Rust实现。本文机械演练没有改Rust/schema，不声称已运行这项未来完整Rust回归。应用中任何修正先写CR，不能为了绿灯删AC或降基线。实现改命令时文档只写实际执行过的命令。

## 验证方式

### r2 的自检

以下是规格片段的机械自检，**不是验收**（第 1–3 项在修正 1 之后重新运行，结果相同，输出在该目录的 `fix1/`）：17 条 AC 都没有实现，全部场景为 NOT_RUN。脚本与输出在本工作树被 git 忽略的 `.hoh-dev/self-tests/m7t01/cr032r2/`（脚本在 `edit/`），副本目录由 `mktemp -d -p /home/ai/dev cr032r2-XXXXXX` 建立，用完按确切路径删除。

1. 副本取 `9d3975a5`（main `8fff6bc71` 加 r1 原文），放入 CR-030 r2、CR-031 r2 与本稿，按这个次序各应用一次、各重锁一次。每次重锁之前的 `validate_bundle.py` 都是 FAIL，只有“受锁的 acceptance-scenarios.json 已变”一项预期错误；在副本中把该 CR 的状态改为 APPROVED 后 `baseline.py relock` 退出 0，再次 `validate_bundle.py` 为 PASS。三次之后为 revision 47、31 个受锁文件、70 项需求全部 detailed、314 条 AC 与 314 个场景、86 个任务。含 OPEN 标记的文字只为核对结构而写入副本，不表示可以应用（应用步骤第 0 步）。
2. 应用脚本另外断言：九个片段齐全；四个需求的固定字段、原有的 -01 编号与它们的检查不变；新编号没有被使用；main 上 M7-T04 的 D10 条款逐字保留在新对象中。
3. `closure32.py`：17 行，78 处任务引用，0 处不符；每条 AC 恰有一个 implement owner，检查的交付者是 owner 或其祖先；AC 的 given、then 与场景的 fixture、pass_criteria 逐字相同；每个场景的步骤含自己的 test_NNN_MM；每项 2–5 条 AC，每任务至多 2 项需求、8 条 AC；M7-T04 在数组最后，祖先含全部 implement 任务。三个反例都使它以 1 退出，原因各如所设：在 AC-068-01 的提供者中加入非祖先 M7-T03；从图中删去 M7-T01 对 M6-T04 的依赖；改动 TEST-069-05 的一个字。
4. 工作树上的 `bash scripts/check.sh --bundle` 在每次提交之前各运行一次，退出码与日志路径写在交付报告中，不写进本文。

没有运行：副本上的完整 bundle、`cargo test`（本次只改文档）、`release_gate.py`、任何产品、性能、浏览器、VM、live 或 soak 检查。来宾的只读观察（2026-12-17T02:07Z：`/dev/sda2` ext4，KVM，`QEMU HARDDISK`，ROTA=1，可用 187,099,443,200 字节，开机 1,646,220 s）只说明写作时的状态，不构成 SSD 证明，也不计入任何 soak 时间。

### r1 的记录（历史）

本节以下是 r1 在 2026-11-22 的输入（`303a81a0`，revision 22）上的结果。其中的 47 项 detailed、226 条 AC、67 个任务、revision 23 与两次 bundle 只属于那次演练，不适用于今天的 main，也不是 r2 的证据。

本次为 **BUNDLE_ONLY，自测，非验收**，没有运行live Agent或产品验收。证据保存在主仓库 `/home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d3/`，以下文件名均相对该目录；`product_accepted=false`。第2稿历史证据保留在 `m7-spec-d2/`，不覆盖、不借作第3稿PASS。

驱动 `python3 /home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d3/validate_draft3.py` 退出0：直接提取本CR的九个JSON块，在输入提交`303a81a03899f0baf1889f1ece3516f419148db8`的独立副本应用4个需求、16个场景及6个M7任务。固定字段、旧AC/TEST ID、非M7条目、Given/When/Then、fixture/pass_criteria一致性、测试命名、每实现任务≤2REQ/≤8AC与唯一归属均核对。原片段和受测CR为 `fragments.json`、`tested-cr.md`，副本应用文件保存在 `scratch-applied-artifacts/`。

副本与测试TMPDIR均由 `mktemp -d /home/ai/dev/m7spec-XXXXXX` 创建，实际路径为`/home/ai/dev/m7spec-DqhPSD`与`/home/ai/dev/m7spec-5YUE6x`。目录归属、device/inode见 `resources.json`；只在副本把CR写为APPROVED、批准人写SCRATCH ONLY，以演练relock，真实状态仍为DRAFT。`git clone --shared --no-checkout`与`git checkout --detach`均退出0；完整argv、cwd、耗时、退出码及日志sha256见 `commands.json`。两套bundle串行运行，未改检查计划、门禁或测试。

| cwd | 实际命令 | 退出码 | 原始记录 |
|---|---|---|---|
| 真实工作树 | `python3 tools/validate_bundle.py` | 0 | `real-baseline-validate.log`；1.068s |
| 真实工作树 | `python3 tools/baseline.py verify` | 0 | `real-baseline-verify.log`；0.642s |
| 副本 | `python3 tools/gen_spec_views.py` | 0 | `generate.log`；0.088s |
| 副本 | `python3 tools/baseline.py relock --cr docs/cr/CR-032-m7-detailed-spec.md` | 0 | `relock.log`；0.669s |
| 副本 | `python3 tools/validate_bundle.py` | 0 | `validate-applied.log`；0.834s |
| 副本 | `bash scripts/check.sh --bundle` | 0 | `scratch-bundle.log`；1702.513s |
| 真实工作树 | `bash scripts/check.sh --bundle` | 0 | `real-bundle.log`；1428.8s |

副本bundle：**570 tests / 1700.683s / OK (skipped=2)**；真实工作树bundle：**570 tests / 1426.685s / OK (skipped=2)**。副本validate_bundle：PASS、errors=0，70项需求、47项detailed、226条AC、67个任务；仅表示输入基线+CR-032，不代表前序M4/M5/M6实现。副本relock为revision23、27个受锁文件；真实树仍revision22。两套日志的既有skip如下，原文保留，不计产品PASS：

- scratch-bundle：`test_ledger_outline_requirements_not_ready (test_bundle.SetupAndLedger.test_ledger_outline_requirements_not_ready) ... skipped 'M3 already detailed'`
- scratch-bundle：`test_repository_packages_verified (test_tools.PiPackages.test_repository_packages_verified) ... skipped 'Pi packages not installed here'`
- real-bundle：`test_ledger_outline_requirements_not_ready (test_bundle.SetupAndLedger.test_ledger_outline_requirements_not_ready) ... skipped 'M3 already detailed'`
- real-bundle：`test_repository_packages_verified (test_tools.PiPackages.test_repository_packages_verified) ... skipped 'Pi packages not installed here'`

结构/依赖探针 `ownership-probe.json` 通过：16条AC唯一owner且check合法，verify最后、不拥有acceptance；调用真实 `validate_bundle.ownership_problems` 无错误。活跃矩阵按SQL的runs.state枚举核对，12个非终态齐全。`combined-graph-probe.json` 通过：固定CR-028/030及CR-031第2/3稿的组合图共82个任务，无缺依赖/环，所有M4/M5/M6能力提供者在M7祖先闭包。CR-031第2/3稿task ID和depends_on一致；此探针只合并任务图，不把未应用前序规格当生产能力。

`python3 /home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d3/probe_draft3.py` 退出0，`finding-disposition-probe.json`核对CR32D-50..55的落点、前序快照摘要、审查报告等级及AC/场景一致性；REQ-068/069的需求与场景片段逐对象不变。它是文本/结构探针，不是生产行为或独立审查。已读源码的哈希见 `inspected-code-sources.json`。

最终九个JSON块按文中顺序以两个LF连接的sha256：`a4e2db4b68efadc1931763a6292f16e7609b8a9aac9bec6c70bf62283ac9823f`。补写本节后再核对片段与 `tested-cr.md` 逐字相同，真实树受锁文件、任务表与检查计划对照 `source-integrity-before.json` 不变；提交前的validate_bundle、baseline verify、diff检查及内容核对记录为 `precommit-checks.json`、`final-content-probe.json`。两个临时根已按登记的精确路径/device/inode核对归属并清理，见 `cleanup.json`；测试证据不随副本删除。

历史范围外 `CR032-OBS-01`（medium，ProcessLifecycle读取已存在但内容尚空的pid文件）仍未在本任务修复；原traceback为 `m7-spec-d2/draft1-history/bound-m5/scratch-bundle.log`，后续bundle通过不证明竞态已消失。本次没有生产红绿循环，也未运行完整Rust产品回归、两平台部署/升级、live或72h soak；正式应用仍须按影响闭包运行完整Rust回归及计划检查。

## 交付边界与续作

纯文档草案按`resources/skills/tdd/SKILL.md`无需生产红绿循环；这里的机械检查是**自测，非验收**。17条AC（r2；r1 为16条）对应的产品测试、72h soak、三Agent live、两平台升级、最终v1 release_gate均NOT_RUN；第1轮独立设计审查为FAIL，第2轮对第2稿修复diff为PASS，第3稿由主会话核对修复diff，不再开审查轮次；不报告产品COMPLETED，也不把草案提交当M7-T01正式完成。 r2：上述审查轮次属于 r1；r2 的差异审查第 1、2 轮为 FAIL，第 3 轮 PASS，CTO 已于 2026-12-17 依 CR-003 D1 批准 r2（OQ-M7-1..3 除外）；应用在 M7-T01 领取时。

本次委派没有Runtime身份头/run_id/attempt_id/role_epoch、TaskResult输出文件与指定诊断目录，因此不编造TaskResult或candidate_id。唯一写权限来自本次输入；起始工作树干净。诊断保留在主仓库`/home/ai/dev/hoh/.hoh-dev/evidence/m7-spec-d3/`，只提交本CR，不推送、不relock真实树、不改全局PROGRESS/taskboard。下一步由主会话核对本次修复diff和机械验证，按轮次上限收口；M6-T04后按最终前序规格/主分支复核接口、任务闭包及deployment计划时限，再正式应用。

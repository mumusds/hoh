# CR-049 · 原生公开流按当前实现的兼容判定准入

ID：CR-049
状态：DRAFT
批准：待独立审查后由 CTO 依 CR-003 D1 批准
批准人：待独立审查后由 CTO 依 CR-003 D1 批准
日期：2026-12-01
基线：HOH-BASELINE-1.1 revision 36；本分支不 relock，批准后产生下一 revision。
绑定提交：`178efb35516071bd04f9a6e768889474fce416c8`（`main`）；分支 `task/CR-049-public-stream-admission`。
关联：M4-T11 S1、REQ-011 / AC-011-05、REQ-027 / AC-027-01..06；REQ-014 / AC-014-05 保持 S2 的独立 live 义务；[ADR-043](../adr/ADR-043.md)。

本 CR 与 ADR 是待审设计。主开发者未自签批准/验收；本次不实施产品代码、fixture、test plan 或安装快照。下文仓库行号指绑定提交，锁定编辑的完整前后文本见 §3。

## 1. 背景与依据

Lead 已采纳研究推荐 **B+：当前实现的、含公开流专项断言的 compat verdict 授予公开流支持**；**C'：检查专用完整安装快照** 留 M4-T11 S2，本 CR 只记录其责任边界。

研究文件 `/home/ai/dev/hoh/.hoh-dev/m4t11/s1-version-policy-analysis.md`（下称 R），SHA-256 `d87425682e4d002cc1d28dd48fbf7ecc4a7a3b77319ddb3ad8e19402408731a3`，§1–§9 是绑定输入。2026-12-01 lead 核对安装为 Claude 2.1.333、codex-cli 0.171.0、Pi 1.6.1；研究记录最近十天 Claude 四版落地（R:70、85–89）。这不是本任务重新探测的结果。

根因有两层：`Mode::supports` 只认旧精确补丁列表，新版产生 `unsupported_native_version`（`crates/hoh-agents/src/public_stream.rs:21–31,483–550`）；host 只用 mode/版本创建通道，未传当前 compat 证明（`crates/hoh-app/src/host/product.rs:1392–1426`）。同时现有 suite 只比回放终态/失败码/未知数，并未逐字段验证公开部分（`crates/hoh-agents/src/compat/suite.rs:237–293`）。仅去掉列表仍不足。

规格需细化的是 REQ-027 的逐版本 known-frames 目录规则与 ADR-030 的“升级在无写租约时自动跑离线套件、不强制每版人工录制”之间的关系（`contracts/requirements.json:1962,1967,2034–2035`；`docs/adr/ADR-030.md:237–257,565–569`）。Pi 已有同一登记表覆盖 1.5.0/1.6.0 的回归（`crates/hoh-agents/src/known.rs:177–206`）。CR-028 §2.2 要求的版本、fixture SHA-256、字段路径与来源仍全部保留（`docs/cr/CR-028-m4-detailed-spec.md:154–166`）。

## 2. 决定与范围

1. **按当前实现和 transport 准入。** 保留 `compat::verdict` 的身份、help/schema、版本原文、本构建 suite hash 核对，增加实际 transport 与必要公开流用例检查。Pending、Failed、Undecided、旧摘要、同版本异 hash、transport 不符均不授权，显示实际待验版本与原因。App Server 证明不能用于 exec；exec 要自己的请求/回放/公开用例证明。Pending 不 fallback，Failed/Undecided 按现有 staffing 处理；运行中替换只诊断、不杀旧 Attempt。详见 ADR-043 决定 1、5；依据 `compat.rs:367–435`、`docs/adr/ADR-030.md:234–268,293–300`。
2. **专项 suite 与摘要。** 四种 transport 各验证公共消息/可用增量、工具开始与结束、错误、提供的 usage/compaction/retry，把生产规范化出的 PublicPart 对独立参考预期逐字段核对，包含未知/缺失/取消/EOF/去敏负例。Codex 检查全部实际使用的通知及引用形状，Claude/Pi/exec 保留 help+参考 fixture 的离线限制。族表、字段映射、用例与预期进入 suite digest；`live=NOT_RUN` 仍单独记录。详见 ADR-043 决定 2；依据 `compat/suite.rs:1–8,237–324`、`compat.rs:22–71`、`compat/definition.rs:134–139`。
3. **协议族不等于版本范围。** ADR-043 决定 3 定义四族：Claude stream-json 参考 2.1.318（历史 2.1.317/318）；Codex App Server 与 exec 各自参考 0.166.0；Pi RPC 参考录制 1.6.0，登记源 1.5.0（历史 1.5.0/1.6.0）。2.1.333、0.171.0、1.6.1 分别是待核验成员；它们以及未来版本都必须以自身实现通过当前 suite 后才映射。新表记录参考版本、路径、hash、字段与映射修订，保留原件来源；不以 SemVer 继承 PASS，不把旧录制改标新版。依据 `known.rs:55–78,177–206`、`docs/m4-native-public-stream-sources.json:1050–1075`、R:36、190。
4. **未解释形状不完整。** Codex moderation/display 未明确时，不能把 text/delta 直接公开并称完整；无法在发布前判断展示资格就保持相关公开准入关闭。Claude keep_alive 不算有效进展/wait/完成，Pi fullOutputError 不算完整工具输出。保留受控 raw、诊断与 gap，待受审映射解释后才启用；不更改 Attempt 终态/超帧规则。详见 ADR-043 决定 4；依据 R:113、144–159、242，`public_stream.rs:743–755`，`docs/m4-native-public-streams.md:37–46,79–93,106`。
5. **S1/S2 与 quota。** S1-a 为本草稿；S1-b 保存四 transport 各一个只读随机文件工具成功回合及版本/hash/session/model/usage，S1-c 专项 suite，S1-d 授权，S1-e 严格形状，S1-f 真实 runner/Persistence，S1-g 升级/诊断。四回合不是四次模型请求，不承诺 tokens/美元；本步零模型回合，所有产品实施/实录 NOT_RUN。S2 承担 C'、正式 adapter-live 和独立取消回合，最小三家正常工具回合另加一次取消；S1 fixture 不替代 S2 当前候选 live。取消/快照/删除/进程生命周期/并发按 docs/19 双独立 review。完整切片、fixture 目录与 TEST 表见 ADR-043；依据 R:196–229、`contracts/requirements.json:758–760,955–958`、`docs/19-ai-development.md:40–42`。

使用 manifest 已有 boolean/null capability 和开放 case 名，模式/族/用例身份写在 case 与套件定义中；不加顶层 schema 字段。现有已批准 CR-028、ADR-030 不在此草稿上改写；本 CR 批准后对“按版本维护目录”的组织方式作上述细化，白名单、版本与来源证据义务继续有效。

## 3. 受锁文件：逐条前后对照

唯一受锁改动文件为 `contracts/requirements.json`，只有以下三个字符串。除明确替换/追加的文字外逐字保留；包括 REQ-027 行为 4 `COMPAT_UNVERIFIED`、全部失败模式、全部 AC 的 when/then、REQ-011/014、schema、release policy、gate 与 baseline-lock 都不改。

### 3.1 REQ-027 行为 3（原 :1961）

改前：

> 兼容套件 fixture 必须对每个 agent 覆盖成功、失败、取消、压缩、工具、未知字段6类，manifest 记录所用 fixture 集 hash（本构建的套件集摘要：覆盖嵌入 fixture、请求构建函数的实际输出与套件定义，ADR-030 决定 10）与结果。

改后（原句逐字保留，只追加公开流证明）：

> 兼容套件 fixture 必须对每个 agent 覆盖成功、失败、取消、压缩、工具、未知字段6类，manifest 记录所用 fixture 集 hash（本构建的套件集摘要：覆盖嵌入 fixture、请求构建函数的实际输出与套件定义，ADR-030 决定 10）与结果。（CR-049）原生公开流须按 transport 增加公共消息与增量、工具开始/结束、错误及该 transport 提供的用量/压缩/重试用例，逐项断言规范化公开部分与参考 fixture 一致；公开流映射、已知帧、用例及预期结果均进入本构建的套件集摘要。公开通道只由当前实现、当前套件摘要和实际 transport 的兼容判定 Verified 且必要公开流用例全 PASS 准入；Pending、Failed、Undecided、身份或摘要不符、以 App Server 判定代替 exec 判定时均为 unsupported，诊断须显示实际版本与待验/失败原因，不以裸版本字符串或补丁号白名单授权；未知或未解释形状不得公开为完整内容。

### 3.2 REQ-027 行为 9（原 :1967）

改前：

> 每个适配器按 CLI 版本维护已知帧登记表 tests/fixtures/protocol/<agent>/<version>/known-frames.json（由录制样例与官方文档汇总，含已知但忽略的辅助帧，如 Claude 的 rate_limit_event、system/task_*，Codex 的 remoteControl/status/changed、deprecationNotice）；只有不在登记表中的帧才产生 adapter.unknown_event（CR-003）。

改后（替换登记表的组织方式，保留辅助帧说明与 unknown_event 规则，追加逐实现映射条件）：

> 每个适配器按 transport 维护协议族已知帧登记表，协议族表记录参考 CLI 版本、tests/fixtures/protocol/<agent>/<reference-version>/known-frames.json 及录制/schema/字段映射的来源与 hash（由录制样例与官方文档汇总，含已知但忽略的辅助帧，如 Claude 的 rate_limit_event、system/task_*，Codex 的 remoteControl/status/changed、deprecationNotice）；只有不在登记表中的帧才产生 adapter.unknown_event（CR-003）。（CR-049）每个版本仅在其当前实现通过自身的兼容判定与该 transport 必要公开流用例后映射到协议族；可共享参考映射与 fixture，不继承另一实现的 PASS，不按 SemVer 范围放行未测试版本；参考录制保留原版本与来源，不改标为新版本。

### 3.3 AC-027-02 的 given（原 :1998）

改前：

> 三个适配器各1份 fixture：插入1条不在该版本已知帧登记表中的 method/type 帧，并在已知事件中加入未知字段 `x_future`；另备删除未知帧的对照 fixture

改后（只把“该版本已知帧登记表”具体化为经自身验证的族表）：

> 三个适配器各1份 fixture：插入1条不在该版本经自身实现验证所映射的协议族已知帧登记表中的 method/type 帧，并在已知事件中加入未知字段 `x_future`；另备删除未知帧的对照 fixture

`contracts/acceptance-scenarios.json:2572–2593` 的 TEST-027-02 没有重复逐版本路径措辞，判据“恰一条 unknown、保留原字节与 x_future、终态相同”继续成立，故不改。AC-011-05 的“版本绑定兼容 fixture”继续由实际版本→自身实现判定→族→参考 fixture/hash/字段路径完整关联，不需要改写；AC-014-05 逐字保留。

执行 `python3 tools/gen_spec_views.py` 生成 `docs/02-functional-spec.md` 与 `docs/18-traceability.md`；只有 docs/02 因这三处文字产生 diff，docs/18 的需求/AC/TEST/检查映射不变。ADR/CR 为新增锁外文档。本分支不更新 `contracts/baseline-lock.json`。

## 4. CR-003 D1 条件逐项核对

依据：`docs/cr/CR-003-unblock-autonomous-delivery.md:21`、`docs/21-spec-governance.md:15–24`。这是 D1 的“修正不一致、补齐缺失”，不是将已经 detailed 的需求重新宣称 outline。

| 条件 | 本 CR 如何满足 | 核对边界 |
|---|---|---|
| ① 仅细化 outline，或修正不一致/补齐缺项 | 修正逐版本物理目录与既有共享帧表、ADR-030 自动逐实现离线验证的关系；补齐 AC-011-05 公开流要求在 compat 准入中的证明。参考版本/原始来源和逐实现验证都保留 | §3 的两个 behavior 字符串和一个 given；没有重写整条需求或另建安装管理产品 |
| ② 不删需求/AC，不改 required 为 degradable，不缩 release_targets | REQ/AC/TEST id 集合、数量、release_class/targets 与 check 归属原样；AC-011-05/014-05、REQ-027 全部判据仍在 | 语义差异记录仅三条；当前公开流 unsupported 不是把 required AC 降为可接受的 DEGRADED |
| ③ 不放宽门禁、检查或证据规则 | 原六类 compat 全保留，追加 PublicPart/transport/digest 断言；禁止旧 hash/旧 suite/跨 transport 借 PASS。离线 probe+fixture 必需、live 独立不变；四份录制不冒充当前候选 live；72h/≥20 accepted 迭代、QA/Reviewer 独立与候选绑定不变 | `contracts/requirements.json:1961–1966,1998–2035`、`docs/10-acceptance.md:33–40`；没有修改 tests/check-plan.json、release-policy 或 gate。物理目录去重不删除来源/录制/hash/逐版本实现证明 |
| ④ 不改 CONTRACT 架构/交互 | Rust 原生优先、单写者/冻结候选、角色与 checkpoint、TUI/Web、五个 shell 入口、已接受后台任务与显式取消语义不变；无第四 Agent、外层循环或全局安装命令 | CONTRACT 文件字节保持；S2 只命名 C' 检查环境，生命周期改变另按既有双审规则验证 |

**批准前提仍是独立 Review PASS，再由 CTO 填真实会话引用并 APPROVED/relock。** 草稿自测和临时副本不满足这一前提，不在 reports/ 伪造审查记录。若独立审查证实族表方案删除了既有证据义务，必须修订本设计；不能直接沿用 D1。

以下不在 D1 预授权内，需项目所有者：允许未测版本因 SemVer/补丁号放行；删除 AC/缩三家或 TUI/Web 范围、改 required 为 degradable；用离线/fixture/录制取代正式 live、降低 72h/20 轮等门槛；改变 CONTRACT 架构、shell/角色/checkpoint/取消决定；新增付费 API 或其他外部费用。另按工作协议，改用户安装/认证、删除不可由 Git 恢复的用户数据、改写已发布历史或发布包不是本任务授权。单纯追加族映射与既有订阅内必要录制由 CTO/Commander 按证据安排，不再次询问已经决定的 B+。

## 5. 验证方式与本步证据

**自测，非验收。** 原始 stdout/stderr、退出码、输入摘要、锁定前后差异、临时副本精确路径及清理结果保存在本工作树 `.hoh-dev/self-tests/cr049/`。没有 Runtime 身份头或 TaskResult 输出路径，不虚构 run_id/attempt_id/role_epoch/candidate_id；本次按委派要求返回 scoped hoh-report。生产实现、TDD 红绿、四回合录制、adapter-live/soak、独立 QA/Review 均 NOT_RUN；本步是文档设计，未将 bundle 当产品验收。

采用 CR-041/CR-042 的 DRAFT 证明流程（`docs/cr/CR-041-codex-bounded-items.md:35–39`；`docs/cr/CR-042-m4-prebuilt-fixture.md:166–168`）：

1. 在分支运行改前 bundle 与生成视图，记录结果。
2. 仅在本任务以 `mktemp -d -p /home/ai/dev cr049-proof-XXXXXX` 创建并登记的 scratch 副本临时改为 APPROVED，运行 `python3 tools/baseline.py relock --cr docs/cr/CR-049-public-stream-admission.md` 和 `bash scripts/check.sh --bundle`。该批准文字只表示机械实验，不能作为审查/批准证据；不改变工作分支的锁。
3. 记录命令、退出码与源码输入摘要；核对自建目录的精确路径和归属后删除，收取本任务启动的全部进程。
4. 在 DRAFT 分支运行 `bash scripts/check.sh --bundle`；报告已改 requirements 而 rev36 锁未变导致的 baseline mismatch，不隐藏失败或把 scratch 的 PASS 说成分支 PASS。

本次执行结果由同目录 `validation-summary.json` 记录，提交前核对原始日志。正文不预报退出码；最终委派报告逐项列出实际结果。分支不 push、不建 PR、不改 taskboard；不运行 Agent CLI（包括 help/version）、模型回合、安装更新或服务操作。

## 6. 移交与开放问题

本草稿与 ADR-043、锁定文字及生成视图提交后停止，由 lead 安排独立设计审查与 D1 批准。批准后才在正式分支 relock、冻结实施候选并按检查计划验收；不得把本分支预期 baseline mismatch 当已通过基线。

默认方案已确定 B+，不再征询。剩余工程未知：Codex 展示元数据与 delta 的关系默认保持不完整/unsupported；当前版本是否共享四族由自身专项判定与四个录制决定；稀有 compact/wait 未观测则 unknown，不无限消耗 quota；S2 负责 C' 闭包和一次取消，按生命周期双审。均见 ADR-043“移交与待确认项”。这些工程调查归 CTO/Commander；只有改变 §4 所列所有者边界才升级所有者。

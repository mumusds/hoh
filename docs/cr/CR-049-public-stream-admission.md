# CR-049 · 原生公开流按当前实现的兼容判定准入

ID：CR-049
状态：APPROVED
批准：CTO 依 CR-003 D1 预授权，2026-12-02（独立设计审查两轮：round 1 agy 会话 820ee960-20a8-4296-a553-cb18f8c57ecd FAIL、Claude 会话 c1e39094-d933-4f62-ad18-238d41f2ee5f FAIL；round 2 agy 会话 29b32772-0176-4c24-8c8b-8215265839d6 PASS、Claude 会话 37dce28d-7c4e-4d8f-a943-dc5ab620f4b3 PASS；round 2 的 medium CR049-300/301 与全部 low 由 fix round 2 落实，lead 核对。两位 reviewer 均判定行为 9 的语义变化是修正不一致，不是放宽证据规则）
批准人：CTO 依 CR-003 D1 预授权（独立 Review 会话 29b32772-0176-4c24-8c8b-8215265839d6、37dce28d-7c4e-4d8f-a943-dc5ab620f4b3）
日期：2026-12-01（批准 2026-12-02）
基线：起草于 HOH-BASELINE-1.1 revision 36；批准时变基到 main（revision 37，CR-048），relock 为 revision 38。
绑定提交：`178efb35516071bd04f9a6e768889474fce416c8`（`main`）；分支 `task/CR-049-public-stream-admission`。
关联：M4-T11 S1、REQ-011 / AC-011-05、REQ-027 / AC-027-01..06；REQ-014 / AC-014-05 保持 S2 的独立 live 义务；[ADR-043](../adr/ADR-043.md)。

本 CR 与 ADR 是 round 2 独立设计审查 PASS 后、待 lead 核对 fix2 与 CTO 批准的 DRAFT。主开发者未自签批准/验收；本次不实施产品代码、fixture、test plan 或安装快照。下文仓库行号指绑定提交，锁定编辑的完整前后文本见 §3。

## 1. 背景与依据

Lead 已采纳研究推荐 **B+：当前实现的、含公开流专项断言的 compat verdict 授予公开流支持**；**C'：检查专用完整安装快照** 留 M4-T11 S2，本 CR 只记录其责任边界。

研究文件 `/home/ai/dev/hoh/.hoh-dev/m4t11/s1-version-policy-analysis.md`（下称 R），SHA-256 `d87425682e4d002cc1d28dd48fbf7ecc4a7a3b77319ddb3ad8e19402408731a3`，§1–§9 是绑定输入。2026-12-01 lead 核对安装为 Claude 2.1.333、codex-cli 0.171.0、Pi 1.6.1；研究记录最近十天 Claude 四版落地（R:70、85–89）。这不是本任务重新探测的结果。

根因有两层：`Mode::supports` 只认旧精确补丁列表，新版产生 `unsupported_native_version`（`crates/hoh-agents/src/public_stream.rs:21–31,483–550`）；host 只用 mode/版本创建通道，未传当前 compat 证明（`crates/hoh-app/src/host/product.rs:1392–1426`）。同时现有 suite 只比回放终态/失败码/未知数，并未逐字段验证公开部分（`crates/hoh-agents/src/compat/suite.rs:237–293`）。仅去掉列表仍不足。

规格需细化的是 REQ-027 的逐版本 known-frames 目录规则与 ADR-030 的“升级在无写租约时自动跑离线套件、不强制每版人工录制”之间的关系（`contracts/requirements.json:1962,1967,2034–2035`；`docs/adr/ADR-030.md:237–257,565–569`）。Pi 已有同一登记表覆盖 1.5.0/1.6.0 的回归（`crates/hoh-agents/src/known.rs:177–206`）。CR-028 §2.2 要求的版本、fixture SHA-256、字段路径与来源仍全部保留（`docs/cr/CR-028-m4-detailed-spec.md:154–166`）。

## 2. 决定与范围

1. **按当前实现和 transport 准入（CR049-101、203、207）。** 保留 `compat::verdict` 的身份、help/schema、版本原文、本构建 suite hash 核对，以 Attempt 启动时 prepare/闸门的同一事实检查实际 transport 与必要公开流用例。Pending、Failed、Undecided、旧摘要、同版本异 hash、transport 不符均不授权，显示实际待验版本与原因。App Server 证明不能用于 exec；exec 主分支与 App Server 条目下的 exec 补充分支均要自己的公开组，后者另要 `supplemental/exec/request_conformance` 及六类 `supplemental/exec/replay/<class>` 全 PASS。产品 runner 启动前选择真实 transport，初始化失败不在同一 Attempt 另起 exec；后续降级仍核对 exec 自身证明，`for_mode` 不继承授权。Pending 不 fallback，Failed/Undecided 按现有 staffing 处理；运行中替换只诊断、不杀旧 Attempt。详见 ADR-043 决定 1、5；依据 `compat.rs:367–435`、`docs/adr/ADR-030.md:234–268,293–300`。
2. **专项组与摘要（CR049-100/102、200/201/205/208）。** **各 transport 的公开组单独汇总，不计入 suite.status，不使 Agent Failed/Undecided**；核心 Verified 时公开组 FAIL/NOT_RUN 只令通道 unsupported、诊断实际版本/transport/失败用例，Agent 照常运行。ADR-043 决定 2 逐 transport 列出公共消息/已映射增量、工具开始与结束、错误、已映射 usage/compaction/retry 的必要用例；未提供/未映射能力必须通过显式缺失且不伪造的断言，把生产规范化出的 PublicPart 对独立参考预期逐字段核对，包含未知/缺失/取消/EOF/去敏负例。Codex 对全部已映射通知/ThreadItem 及传递引用定义去描述后与受审 `{mapped, reviewed_ignored}` 快照封闭比较；任意成员增删改（含可选成员）使公开组不 PASS。Claude/Pi/exec 离线只证明 help 与本规范化器的参考回放，运行时公开对象键超出受审集合即不完整/诊断。族表、known-frames、快照、字段映射、用例与预期进入 suite digest，覆盖守卫扩到 tests/fixtures/protocol；`live=NOT_RUN` 仍单独记录。详见 ADR-043 决定 2；依据 `compat/suite.rs:1–8,237–324`、`compat.rs:22–71`、`compat/definition.rs:134–139`。
3. **协议族不等于版本范围（CR049-103、202/204/209）。** ADR-043 决定 3 定义四族：Claude stream-json 参考 2.1.318（历史 2.1.317/318）；Codex App Server 与 exec 各自参考 0.166.0；Pi RPC 参考录制 1.6.0，登记源 1.5.0（历史 1.5.0/1.6.0）。2.1.333、0.171.0、1.6.1 分别是待核验成员；unknown_event 分类在验证前后均使用 transport 协议族表；只有公开准入要求它们及未来版本以自身实现通过核心 suite 和实际 transport 公开组。schema 以互斥谓词选族，0/多匹配为公开组 NOT_RUN；无 schema 每构建单活跃族，授权带 family_id。新表记录一个或多个参考版本、路径、hash、字段与映射修订，保留原件来源；不以 SemVer 继承 PASS，不把旧录制改标新版。依据 `known.rs:55–78,177–206`、`docs/m4-native-public-stream-sources.json:1050–1075`、R:36、190。
4. **未解释形状不完整。** Codex moderation/display 未明确时，不能把 text/delta 直接公开并称完整；无法在发布前判断展示资格就保持相关公开准入关闭。Claude keep_alive 不算有效进展/wait/完成，Pi fullOutputError 不算完整工具输出。保留受控 raw、诊断与 gap，待受审映射解释后才启用；不更改 Attempt 终态/超帧规则。详见 ADR-043 决定 4；依据 R:113、144–159、242，`public_stream.rs:743–755`，`docs/m4-native-public-streams.md:37–46,79–93,106`。
5. **S1/S2 与 quota（CR049-104）。** S1-a 为本草稿；S1-b 保存四 transport 各一个只读随机文件工具成功回合及版本/hash/session/model/usage；Pi help/录制在最终入口移除 PI_MANAGED_INSTALL_ROOT、隔离 TMPDIR/agent-dir（不经会重新注入该变量的用户 launcher），实际参数记 provenance.json。S1-c 专项 suite，S1-d 授权，S1-e 严格形状，S1-f 真实 runner/Persistence，S1-g 升级/诊断。四回合不是四次模型请求，不承诺 tokens/美元；本步零模型回合，所有产品实施/实录 NOT_RUN。S2 承担 C'、正式 adapter-live 和独立取消回合，最小三家正常工具回合另加一次取消；S1 fixture 不替代 S2 当前候选 live。取消/快照/删除/进程生命周期/并发按 docs/19 双独立 review。完整切片、fixture 目录与 TEST 表见 ADR-043；依据 R:196–229、`contracts/requirements.json:758–760,955–958`、`docs/19-ai-development.md:40–42`。

使用 manifest 的开放 case 名，模式/族/用例身份写在 case 与套件定义中，不加顶层 schema 字段。public_stream 仅由 manifest/group 判定，**不写 sessions.capabilities_json，不因公开组变化换绑或增加 epoch**（CR049-206）；REQ-027 行为 2 不改。现有已批准 CR-028 与 ADR-030 的采纳记录、决定正文不改写；ADR-030 仅按 ADR-032 的注记先例追加明确标为 DRAFT 的待生效注记，记录新增的 public_stream/*、supplemental/exec/* 组不进 suite.status，须本 CR 批准/relock 后生效（CR049-305）。

**如实登记行为 9 的语义变化（CR049-202）：非参考版本不再要求本版本的录制、官方资料汇编或独立 known-frames 目录，可能在没有本版本录制的情况下获准输出 native 公开块。** 这不只是物理目录去重。保留的是每个实际实现自身的身份/help/schema/当前 suite 证明，以及可追溯的受审参考录制、版本、hash 与字段映射；不把参考录制说成当前版本的录制。依据是 REQ-027 决定 2/3 已采用“离线探测+fixture、无 schema 以 help 与 fixture 为准”，ADR-030 明确拒绝“按版本录制、缺失即 FAIL”，known.rs 原本就按 transport 用一张表而不按实际版本选，且 `claude/2.1.317` 没有自己的 known-frames.json。CR-028/AC-011-05 的来源链由实际版本/实现验证→族→参考版本/fixture/hash/字段路径闭合；AC-014-05 当前候选的三家真实 live 要求未动。D1 ③ 的判断基于这个一致性修正与新增断言，不能声称仍保留逐版录制义务。

## 3. 受锁文件：逐条前后对照

受锁文件仅 `contracts/requirements.json` 与 `contracts/acceptance-scenarios.json`，累计相对 rev36 基线恰为以下九个字符串。行为 3 的基线原句逐字保留；行为 9 保留括号中的来源/辅助帧说明与 unknown_event 原规则；AC-027-02 只替换登记表指代；AC-011-05 then 与 TEST-011-05 pass_criteria[0] 只在原文末尾追加同一组准入断言；本轮再在 given/fixture 与 when/steps[0] 末尾分别追加相同的状态矩阵与执行步骤，四处原文作为逐字前缀保留，属于加严（CR049-301）。所有原判据逐字保留。REQ-027 行为 4 `COMPAT_UNVERIFIED`、其余行为/失败模式/AC、REQ-014（含 AC-014-05）、所有其他场景、schema、release policy、gate 与 baseline-lock 不改。

以下“改前”均为绑定基线 `178efb35`；初稿 `cd6c8e81` 只改前三项，fix1 `72d4350e` 累计改前五项。本轮只改行为 9 的准入引用并新增 §3.6–3.9 四项加严；该四项的改前与 `72d4350e` 逐字相同。逐值差异及 fix2 相对 fix1 的完整 before/after 保存在 `.hoh-dev/self-tests/cr049/fix2-locked-changes.json`。

### 3.1 REQ-027 行为 3（`contracts/requirements.json`）

改前：

> 兼容套件 fixture 必须对每个 agent 覆盖成功、失败、取消、压缩、工具、未知字段6类，manifest 记录所用 fixture 集 hash（本构建的套件集摘要：覆盖嵌入 fixture、请求构建函数的实际输出与套件定义，ADR-030 决定 10）与结果。

改后：

> 兼容套件 fixture 必须对每个 agent 覆盖成功、失败、取消、压缩、工具、未知字段6类，manifest 记录所用 fixture 集 hash（本构建的套件集摘要：覆盖嵌入 fixture、请求构建函数的实际输出与套件定义，ADR-030 决定 10）与结果。（CR-049）原生公开流须按 transport 增加公共消息、该 transport 提供并已映射的增量、工具开始/结束、错误及该 transport 提供并已映射的用量/压缩/重试用例，逐项断言规范化公开部分与参考 fixture 的独立预期一致；未提供或尚未映射的能力须断言显式缺失且不伪造，不单独阻塞公开组。公开流映射、协议族表、已知帧、受审 schema/键集快照、用例及预期结果均进入本构建的套件集摘要。公开流用例按 transport 独立汇总，不计入 suite.status、不改变 Agent 的核心兼容判定；以 Attempt 启动时 prepare 与执行闸门核对的同一事实为准，公开通道只在当前实现的核心兼容判定 Verified、身份和当前套件摘要相符、实际 transport 自身必要公开流用例全 PASS 时准入；实际为 exec 而 manifest 选择 App Server 时另须同一实现的 exec 请求符合性和六类回放补充组全 PASS，不以 App Server 判定代替 exec 判定。Pending、Failed、Undecided、身份或摘要不符时按原规则拒绝新 Attempt；核心 Verified 而公开组 FAIL/NOT_RUN/缺项或无唯一协议族时 Agent 照常运行、仅公开通道 unsupported，诊断须显示实际版本、transport 与待验/失败用例或原因，不以裸版本字符串或补丁号白名单授权；运行中的 attempt 不因后续 Pending 撤销既有公开授权。schema 中已映射通知/对象及引用定义相对受审族快照的任何成员增删改均使公开组不 PASS；运行时已映射公开对象出现受审键集外的键，或未知/未解释形状，不得公开为完整内容。

### 3.2 REQ-027 行为 9（`contracts/requirements.json`）

改前：

> 每个适配器按 CLI 版本维护已知帧登记表 tests/fixtures/protocol/<agent>/<version>/known-frames.json（由录制样例与官方文档汇总，含已知但忽略的辅助帧，如 Claude 的 rate_limit_event、system/task_*，Codex 的 remoteControl/status/changed、deprecationNotice）；只有不在登记表中的帧才产生 adapter.unknown_event（CR-003）。

改后：

> 每个适配器按 transport 维护协议族已知帧登记表，协议族表记录一个或多个参考 CLI 版本及各自的 tests/fixtures/protocol/<agent>/<reference-version>/known-frames.json、录制/schema/字段映射来源与 hash（由录制样例与官方文档汇总，含已知但忽略的辅助帧，如 Claude 的 rate_limit_event、system/task_*，Codex 的 remoteControl/status/changed、deprecationNotice）；只有不在登记表中的帧才产生 adapter.unknown_event（CR-003）。（CR-049）unknown_event 分类始终使用该 transport 的协议族已知帧登记表，不以当前实现已验证或公开组 PASS 为前提。协议族按受审 schema 互斥谓词选择，无 schema 的 transport 每构建仅一个活跃族；0 或多个 schema 族命中时公开组 NOT_RUN。仅公开字段按本需求行为 3 的全部条件准入，授权携带 family_id；可共享参考映射与 fixture，不继承另一实现的 PASS，不按 SemVer 范围放行未测试版本；参考录制保留原版本与来源，不改标为新版本，非参考版本不要求另有本版本的录制或登记目录。

**本轮行为 9 的唯一替换（CR049-302）**：改前“仅公开字段准入要求当前实现通过自身核心兼容判定与实际 transport 必要公开流用例，授权携带 family_id”；改后“仅公开字段按本需求行为 3 的全部条件准入，授权携带 family_id”。其余文字逐字保留；这是去除不完整的重复定义，统一引用行为 3 的身份/摘要、实际 transport 及 exec 补充条件，不缩减任何准入义务。

### 3.3 AC-027-02 的 given（`contracts/requirements.json`）

改前：

> 三个适配器各1份 fixture：插入1条不在该版本已知帧登记表中的 method/type 帧，并在已知事件中加入未知字段 `x_future`；另备删除未知帧的对照 fixture

改后：

> 三个适配器各1份 fixture：插入1条不在该 transport 协议族已知帧登记表中的 method/type 帧，并在已知事件中加入未知字段 `x_future`；另备删除未知帧的对照 fixture

### 3.4 AC-011-05 的 then（`contracts/requirements.json`）

改前：

> 三家按§2.2白名单输出逐字段/顺序/身份相同；另经SendInput受理普通/大正文后从Persistence读用户块，正文/hash等于规范化原文（非文件引用提示），重放input_id与可关联的native回显不重复；DB_BUSY背压超过quiet不产生attempt.inactive，解除后真正静默到余下quiet才产生，取消仍可达；启动和结束工具均可查、未知能力显式null，secret/隐藏字段不入供API消费的公开读模型或公开对象；未结束Attempt即可读到已提交消息/活动；队列≤256/1MiB、段≤1MiB；重复无重块、旧epoch不更新当前活动；已提交块重启不丢，未提交尾段有缺口而非完整成功；fixture标product+synthetic/recorded来源，不称live；public_segments以(block_id,stream,first_offset)标识每次出现，artifact_id为可复用外键：不同消息相同正文各有独立块/段，同块不同offset的相同段均保留且可共享同artifact_id；重放原input_id、(attempt_id,native_stream,native_item_id,part)及段offset不新增块/段；001→002→003迁移后逐项核对外键、两类重复内容与重启重放幂等

改后：

> 三家按§2.2白名单输出逐字段/顺序/身份相同；另经SendInput受理普通/大正文后从Persistence读用户块，正文/hash等于规范化原文（非文件引用提示），重放input_id与可关联的native回显不重复；DB_BUSY背压超过quiet不产生attempt.inactive，解除后真正静默到余下quiet才产生，取消仍可达；启动和结束工具均可查、未知能力显式null，secret/隐藏字段不入供API消费的公开读模型或公开对象；未结束Attempt即可读到已提交消息/活动；队列≤256/1MiB、段≤1MiB；重复无重块、旧epoch不更新当前活动；已提交块重启不丢，未提交尾段有缺口而非完整成功；fixture标product+synthetic/recorded来源，不称live；public_segments以(block_id,stream,first_offset)标识每次出现，artifact_id为可复用外键：不同消息相同正文各有独立块/段，同块不同offset的相同段均保留且可共享同artifact_id；重放原input_id、(attempt_id,native_stream,native_item_id,part)及段offset不新增块/段；001→002→003迁移后逐项核对外键、两类重复内容与重启重放幂等；（CR-049）另断言公开流准入：以 Attempt 启动时 prepare 与执行闸门核对的同一事实为准，当前实现身份/help/schema/版本及当前套件摘要相符、核心兼容判定 Verified 且唯一协议族的实际 transport 自身必要公开用例全 PASS 才授权；实际 transport 等于 manifest 所选 transport 时使用其自身组，codex 实际 exec 而 manifest 选择 App Server 时还须同一实现的 exec 请求符合性与六类回放补充组全 PASS，两分支均不得借 App Server 公开 PASS 授权 exec；旧补丁列表外但自身验证通过的版本正常产出，裸版本字符串、同版本异 hash、旧套件摘要、跨 transport 证明均不能授权；核心 Pending/Failed/Undecided 按原规则拒绝新 Attempt，核心 Verified 而实际公开组 FAIL/NOT_RUN/缺项或族不唯一时 Agent 仍运行、仅公开通道 unsupported，诊断含实际版本、transport 与失败/NOT_RUN/缺失用例或待验原因；未提供或未映射的能力断言显式缺失且不伪造；已映射 schema 新增可选成员亦不能使公开组 PASS，运行时已映射公开对象出现受审键集外的键必须诊断并标不完整、不输出 complete；运行中变 Pending 保留既有授权与已提交块，仅公开组变化不写会话能力、不触发 Rebind/epoch 增长

### 3.5 TEST-011-05 的 pass_criteria[0]（`contracts/acceptance-scenarios.json`）

改前：

> 三家按§2.2白名单输出逐字段/顺序/身份相同；另经SendInput受理普通/大正文后从Persistence读用户块，正文/hash等于规范化原文（非文件引用提示），重放input_id与可关联的native回显不重复；DB_BUSY背压超过quiet不产生attempt.inactive，解除后真正静默到余下quiet才产生，取消仍可达；启动和结束工具均可查、未知能力显式null，secret/隐藏字段不入供API消费的公开读模型或公开对象；未结束Attempt即可读到已提交消息/活动；队列≤256/1MiB、段≤1MiB；重复无重块、旧epoch不更新当前活动；已提交块重启不丢，未提交尾段有缺口而非完整成功；fixture标product+synthetic/recorded来源，不称live；public_segments以(block_id,stream,first_offset)标识每次出现，artifact_id为可复用外键：不同消息相同正文各有独立块/段，同块不同offset的相同段均保留且可共享同artifact_id；重放原input_id、(attempt_id,native_stream,native_item_id,part)及段offset不新增块/段；001→002→003迁移后逐项核对外键、两类重复内容与重启重放幂等

改后：

> 三家按§2.2白名单输出逐字段/顺序/身份相同；另经SendInput受理普通/大正文后从Persistence读用户块，正文/hash等于规范化原文（非文件引用提示），重放input_id与可关联的native回显不重复；DB_BUSY背压超过quiet不产生attempt.inactive，解除后真正静默到余下quiet才产生，取消仍可达；启动和结束工具均可查、未知能力显式null，secret/隐藏字段不入供API消费的公开读模型或公开对象；未结束Attempt即可读到已提交消息/活动；队列≤256/1MiB、段≤1MiB；重复无重块、旧epoch不更新当前活动；已提交块重启不丢，未提交尾段有缺口而非完整成功；fixture标product+synthetic/recorded来源，不称live；public_segments以(block_id,stream,first_offset)标识每次出现，artifact_id为可复用外键：不同消息相同正文各有独立块/段，同块不同offset的相同段均保留且可共享同artifact_id；重放原input_id、(attempt_id,native_stream,native_item_id,part)及段offset不新增块/段；001→002→003迁移后逐项核对外键、两类重复内容与重启重放幂等；（CR-049）另断言公开流准入：以 Attempt 启动时 prepare 与执行闸门核对的同一事实为准，当前实现身份/help/schema/版本及当前套件摘要相符、核心兼容判定 Verified 且唯一协议族的实际 transport 自身必要公开用例全 PASS 才授权；实际 transport 等于 manifest 所选 transport 时使用其自身组，codex 实际 exec 而 manifest 选择 App Server 时还须同一实现的 exec 请求符合性与六类回放补充组全 PASS，两分支均不得借 App Server 公开 PASS 授权 exec；旧补丁列表外但自身验证通过的版本正常产出，裸版本字符串、同版本异 hash、旧套件摘要、跨 transport 证明均不能授权；核心 Pending/Failed/Undecided 按原规则拒绝新 Attempt，核心 Verified 而实际公开组 FAIL/NOT_RUN/缺项或族不唯一时 Agent 仍运行、仅公开通道 unsupported，诊断含实际版本、transport 与失败/NOT_RUN/缺失用例或待验原因；未提供或未映射的能力断言显式缺失且不伪造；已映射 schema 新增可选成员亦不能使公开组 PASS，运行时已映射公开对象出现受审键集外的键必须诊断并标不完整、不输出 complete；运行中变 Pending 保留既有授权与已提交块，仅公开组变化不写会话能力、不触发 Rebind/epoch 增长

### 3.6 AC-011-05 的 given（`contracts/requirements.json`；CR049-301，加严）

改前：

> 每个codex App Server/受支持exec、claude、pi模式的版本绑定兼容fixture；含public message/tool开始结束、compact/wait/usage有与无、secret标记、两role/epoch；真实runner与Persistence，非直接注入UI事件；两个不同input_id/block_id的相同正文，以及同block_id/stream两个不同first_offset的相同段

改后（仅末尾追加，原文逐字保留）：

> 每个codex App Server/受支持exec、claude、pi模式的版本绑定兼容fixture；含public message/tool开始结束、compact/wait/usage有与无、secret标记、两role/epoch；真实runner与Persistence，非直接注入UI事件；两个不同input_id/block_id的相同正文，以及同block_id/stream两个不同first_offset的相同段；（CR-049 加严）另备同一实现身份/help/schema/版本与当前套件摘要绑定的 compat 状态矩阵：核心 Verified/Pending/Failed/Undecided，实际 transport 公开组 PASS/FAIL/NOT_RUN/缺项，schema 族谓词 0/1/2 个命中；含无 manifest、仅探测、旧补丁列表外自身验证通过、裸版本字符串、同版本异 hash、旧套件摘要及跨 transport 证明的变体；codex 含 manifest 与实际 transport 同为 exec、同为 App Server、manifest 选择 App Server 而实际 exec 的组合，后者各备 exec 请求符合性和六类回放补充组全 PASS 与缺一个必要用例；另备已映射 schema 新增可选成员、运行时公开对象新增未审键、未提供或未映射能力的变体，以及运行中替换实现和核心事实不变仅公开组变化的情形

### 3.7 AC-011-05 的 when（`contracts/requirements.json`；CR049-301，加严）

改前：

> 经SendInput接受事务与native frame入口逐帧/重复/超大正文输入，队列背压；在提交前后kill/reopen、取消、EOF；从持久公开块读出；登记上述两类重复内容并在reopen后重放同input_id/native身份/offset

改后（仅末尾追加，原文逐字保留）：

> 经SendInput接受事务与native frame入口逐帧/重复/超大正文输入，队列背压；在提交前后kill/reopen、取消、EOF；从持久公开块读出；登记上述两类重复内容并在reopen后重放同input_id/native身份/offset；（CR-049 加严）逐项通过 prepare/执行闸门用同一事实尝试启动并按实际 transport 建公开通道、输入参考帧，比较核心判定/是否启动、公开块和版本/transport/失败或缺失用例诊断；对 0/1/2 族匹配、两个 exec 准入分支及缺项、schema/运行时键变体分别执行；在已授权 Attempt 运行中替换实现使 registry 变 Pending，读已提交块、继续原 Attempt 并请求新 Attempt；另在核心事实不变时仅改变公开组结果，核对 sessions.capabilities_json、绑定及 role_epoch

### 3.8 TEST-011-05 的 fixture（`contracts/acceptance-scenarios.json`；CR049-301，加严）

改前：

> 每个codex App Server/受支持exec、claude、pi模式的版本绑定兼容fixture；含public message/tool开始结束、compact/wait/usage有与无、secret标记、两role/epoch；真实runner与Persistence，非直接注入UI事件；两个不同input_id/block_id的相同正文，以及同block_id/stream两个不同first_offset的相同段

改后（仅末尾追加，原文逐字保留）：

> 每个codex App Server/受支持exec、claude、pi模式的版本绑定兼容fixture；含public message/tool开始结束、compact/wait/usage有与无、secret标记、两role/epoch；真实runner与Persistence，非直接注入UI事件；两个不同input_id/block_id的相同正文，以及同block_id/stream两个不同first_offset的相同段；（CR-049 加严）另备同一实现身份/help/schema/版本与当前套件摘要绑定的 compat 状态矩阵：核心 Verified/Pending/Failed/Undecided，实际 transport 公开组 PASS/FAIL/NOT_RUN/缺项，schema 族谓词 0/1/2 个命中；含无 manifest、仅探测、旧补丁列表外自身验证通过、裸版本字符串、同版本异 hash、旧套件摘要及跨 transport 证明的变体；codex 含 manifest 与实际 transport 同为 exec、同为 App Server、manifest 选择 App Server 而实际 exec 的组合，后者各备 exec 请求符合性和六类回放补充组全 PASS 与缺一个必要用例；另备已映射 schema 新增可选成员、运行时公开对象新增未审键、未提供或未映射能力的变体，以及运行中替换实现和核心事实不变仅公开组变化的情形

### 3.9 TEST-011-05 的 steps[0]（`contracts/acceptance-scenarios.json`；CR049-301，加严）

改前：

> 经SendInput接受事务与native frame入口逐帧/重复/超大正文输入，队列背压；在提交前后kill/reopen、取消、EOF；从持久公开块读出；登记上述两类重复内容并在reopen后重放同input_id/native身份/offset

改后（仅末尾追加，原文逐字保留）：

> 经SendInput接受事务与native frame入口逐帧/重复/超大正文输入，队列背压；在提交前后kill/reopen、取消、EOF；从持久公开块读出；登记上述两类重复内容并在reopen后重放同input_id/native身份/offset；（CR-049 加严）逐项通过 prepare/执行闸门用同一事实尝试启动并按实际 transport 建公开通道、输入参考帧，比较核心判定/是否启动、公开块和版本/transport/失败或缺失用例诊断；对 0/1/2 族匹配、两个 exec 准入分支及缺项、schema/运行时键变体分别执行；在已授权 Attempt 运行中替换实现使 registry 变 Pending，读已提交块、继续原 Attempt 并请求新 Attempt；另在核心事实不变时仅改变公开组结果，核对 sessions.capabilities_json、绑定及 role_epoch

**TEST-027-02 无需文字变更。** 它的 fixture/steps/pass_criteria 没有“该版本”或“经自身实现验证”的前提，纯回放、恰一条 unknown、保留原字节/x_future、终态相同的全部文字仍成立；修正后的 AC-027-02 given 与之相符。unknown 分类在验证前即可使用 transport 族表，不能等公开授权后才运行这个测试。AC-011-05 的“版本绑定兼容 fixture”仍由实际版本→自身实现判定→实际 transport/族→参考 fixture/hash/字段路径关联；新增 then 与 TEST 的判据把准入的正反例显式加严，given/when 与 fixture/steps 提供全部配套刺激；新增部分由 M4-T11 S1 实施并完整重跑 TEST-011-05，M4-T09 旧证据的处理与台账说明见 §5（CR049-306）。AC-014-05 及 TEST-014-05 逐字保留。

执行 `python3 tools/gen_spec_views.py` 更新生成视图；`docs/02-functional-spec.md` 含六个需求字符串的变化，`docs/18-traceability.md` 的 REQ/AC/TEST/检查映射不变。ADR/CR 为锁外文档。本分支不更新 `contracts/baseline-lock.json`。

## 4. CR-003 D1 条件逐项核对

依据：`docs/cr/CR-003-unblock-autonomous-delivery.md:21`、`docs/21-spec-governance.md:15–24`。这是 D1 的“修正不一致、补齐缺失”，不是将已经 detailed 的需求重新宣称 outline。

| 条件 | 本 CR 如何满足 | 核对边界 |
|---|---|---|
| ① 仅细化 outline，或修正不一致/补齐缺项 | 修正逐版登记/录制措辞与既有共享帧表、ADR-030 自动逐实现离线验证的冲突；补齐 AC-011-05 公开流要求在 compat 准入中的证明。参考版本/原始来源和逐实现验证都保留 | §3 的两个 behavior、两个 given、一个 when、一个 then、一个 fixture、一个 steps[0] 和一个 pass_criteria[0] 字符串；没有重写整条需求或另建安装管理产品 |
| ② 不删需求/AC，不改 required 为 degradable，不缩 release_targets | REQ/AC/TEST id 集合、数量、release_class/targets 与 check 归属原样；AC-011-05/014-05、REQ-027 全部判据仍在 | 语义差异记录为 §3 九条，原 AC/TEST-011-05 判据全部保留并加严；当前公开流 unsupported 不是把 required AC 降为可接受的 DEGRADED |
| ③ 不放宽门禁、检查或证据规则 | 原六类 compat 全保留，追加 PublicPart/transport/digest 断言；禁止旧 hash/旧 suite/跨 transport 借 PASS。离线 probe+fixture 必需、live 独立不变；四份录制不冒充当前候选 live；72h/≥20 accepted 迭代、QA/Reviewer 独立与候选绑定不变 | `contracts/requirements.json:1961–1966,1998–2035`、`docs/10-acceptance.md:33–40`；没有修改 tests/check-plan.json、release-policy 或 gate。非参考版本不再强制逐版录制，如 §2 明示；依据 REQ-027 决定 2/3、ADR-030 拒绝缺录制即 FAIL、known.rs 单表及 Claude 2.1.317 缺表的既有事实修正冲突，不豁免逐实现验证或正式 live。公开组与核心状态解耦保留 ADR-030 的原可用性语义 |
| ④ 不改 CONTRACT 架构/交互 | Rust 原生优先、单写者/冻结候选、角色与 checkpoint、TUI/Web、五个 shell 入口、已接受后台任务与显式取消语义不变；无第四 Agent、外层循环或全局安装命令 | CONTRACT 文件字节保持；S2 只命名 C' 检查环境，生命周期改变另按既有双审规则验证 |

**批准前提仍是独立 Review PASS，再由 CTO 填真实会话引用并 APPROVED/relock。** 草稿自测和临时副本不满足这一前提，不在 reports/ 伪造审查记录。若独立审查认定行为 9 的语义变化属于放宽证据规则，而非修正不一致，则须项目所有者批准，不能直接沿用 D1（CR049-300）。

以下不在 D1 预授权内，需项目所有者：允许未测版本因 SemVer/补丁号放行；删除 AC/缩三家或 TUI/Web 范围、改 required 为 degradable；用离线/fixture/录制取代正式 live、降低 72h/20 轮等门槛；改变 CONTRACT 架构、shell/角色/checkpoint/取消决定；新增付费 API 或其他外部费用。另按工作协议，改用户安装/认证、删除不可由 Git 恢复的用户数据、改写已发布历史或发布包不是本任务授权。单纯追加族映射与既有订阅内必要录制由 CTO/Commander 按证据安排，不再次询问已经决定的 B+。

## 5. 验证方式与本步证据

**自测，非验收。** 原始 stdout/stderr、退出码、输入摘要、锁定前后差异、临时副本精确路径及清理结果保存在本工作树 `.hoh-dev/self-tests/cr049/`，本轮使用 `fix2-` 前缀。没有 Runtime 身份头或 TaskResult 输出路径，不虚构 run_id/attempt_id/role_epoch/candidate_id；本次按委派要求返回 scoped hoh-report。生产实现、TDD 红绿、四回合录制、adapter-live/soak、独立 QA/Review 均 NOT_RUN；本步是文档设计，未将 bundle 当产品验收。

采用 CR-041/CR-042 的 DRAFT 证明流程（`docs/cr/CR-041-codex-bounded-items.md:35–39`；`docs/cr/CR-042-m4-prebuilt-fixture.md:166–168`）：

1. 在分支运行改前 bundle 与生成视图，记录结果。
2. 仅在本任务以 `mktemp -d -p /home/ai/dev cr049-fix2-proof-XXXXXX` 创建并登记的 scratch 副本临时改为 APPROVED，运行 `python3 tools/baseline.py relock --cr docs/cr/CR-049-public-stream-admission.md` 和 `bash scripts/check.sh --bundle`。该批准文字只表示机械实验，不能作为审查/批准证据；不改变工作分支的锁。
3. 记录命令、退出码与源码输入摘要；核对自建目录的精确路径和归属后删除，收取本任务启动的全部进程。
4. 在 DRAFT 分支运行 `bash scripts/check.sh --bundle`；报告已改 requirements 而 rev36 锁未变导致的 baseline mismatch，不隐藏失败或把 scratch 的 PASS 说成分支 PASS。

本次执行结果由同目录 `fix2-validation-summary.json` 记录，提交前核对原始日志。正文不预报退出码；最终委派报告逐项列出实际结果。分支不 push、不建 PR、不改 taskboard；不运行 Agent CLI（包括 help/version）、模型回合、安装更新或服务操作。

**新规格的实施与证据责任（CR049-306）**：AC-011-05 的任务/检查归属继续为 M4-T09 / integration；M4-T11 S1 承担新增 then 与对应 given/when、fixture/steps 的实施，并在含 CR-049 的新规格和冻结候选上完整重跑 TEST-011-05（原有判据和新增准入判据全部覆盖），另按既有计划取得独立 QA/Review。M4-T09 的完成记录保留为历史，旧 TEST-011-05 证据在新 spec 下不再是 current，不能据其签收新增义务。正式批准/relock 后由 lead 在 M4-T09 历史记录及 M4-T11 S1 的台账 note 交叉引用：“M4-T09 的 TEST-011-05 证据早于含 CR-049 的 revision；M4-T11 S1 负责新判据并完整重跑，以新 spec/candidate 的证据替代 current 引用，旧记录保留。”届时填入实际 revision/spec/candidate/check 记录路径，不预造结果；本轮不改 taskboard，也不改变 AC/check owner。

## 6. 移交与开放问题

round 1 两位 Reviewer 的 CR049-100..105、200..209 已在 fix1 修复；round 2 两位 Reviewer 均 PASS。依 lead 的 fix round 2 裁定，本轮处理 mediums CR049-300/301、lows CR049-302..306/400..402，无延期（位置映射见本次委派报告及 `fix2-findings-map.json`）。本草稿与 ADR-043、ADR-030 待生效注记、锁定文字及生成视图提交后停止，由 lead 核对本轮修复并办理 D1 批准，不再开设计复审轮。批准后才在正式分支 relock、冻结实施候选并按检查计划验收；不得把本分支预期 baseline mismatch 当已通过基线。

默认方案已确定 B+，不再征询。剩余工程未知：Codex 展示元数据与 delta 的关系默认保持不完整/unsupported；当前版本是否共享四族由自身专项判定与四个录制决定；稀有 compact/wait 未观测则 unknown，不无限消耗 quota；S2 负责 C' 闭包和一次取消，按生命周期双审。均见 ADR-043“移交与待确认项”。这些工程调查归 CTO/Commander；只有改变 §4 所列所有者边界才升级所有者。

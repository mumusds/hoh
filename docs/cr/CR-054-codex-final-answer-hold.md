# CR-054 · Codex App Server 的最终回答按展示判定整段发布（所有者选项 A）

ID：CR-054
状态：APPROVED
批准人：项目所有者，2026-12-05 22:30 UTC 选择选项 A（lead 经提问工具询问，记录见 §2）；本文由受委托开发者按该决定起草，措辞的独立审查由 lead 安排
日期：2026-12-05
基线：起草于 `main` `c932d299`（HOH-BASELINE-1.1 第 40 版），本 CR 的提交 relock 为第 41 版。改受锁的 `contracts/requirements.json`（AC-011-05 的 given/when/then）与 `contracts/acceptance-scenarios.json`（TEST-011-05 的 fixture/steps[0]/pass_criteria[0]，它们逐字重复 AC-011-05），重新生成 `docs/02-functional-spec.md`；不在锁内的 `docs/adr/ADR-043.md` 决定 4 与 `docs/adr/ADR-045.md` 移交表各加一行指针。不改产品代码、fixture、`tests/check-plan.json`、release-policy、门禁与阈值；CR-028 是已锁定的历史记录，文字不改，其 §2.2 按 §8 读。
关联：REQ-011（AC-011-05 / TEST-011-05），REQ-014（AC-014-05），REQ-027（行为 3、7、9），CR-028 §2.2，CR-040，CR-049，[ADR-043](../adr/ADR-043.md) 决定 4，[ADR-045](../adr/ADR-045.md)（移交与待确认项第 1 行），M4-T11 S2-b'、S2-b3。

## 1. 问题与证据

ADR-043 决定 4 要求：Codex `agentMessage.moderation`/`display` 未解释前，不把该消息的完整正文公开，也不先泄出 delta 再事后标完整；若无法在增量发布前判定展示资格，公开通道保持 unsupported。ADR-045 移交表第 1 行把 S2-b' 的三种结局 (a)/(b)/(c) 交给 lead 与所有者。S2-b' 在 codex rust-v0.174.0（C' 中的版本）上得到 **结局 (b)**：语义可从钉住的官方源码核实，而且展示判定确实约束已经发出的正文。

证据文件（S2-b' 产出，lead 复制并核对 exec）：

- `/home/ai/dev/hoh/.hoh-dev/m4t11/s2bp-lead-exec-check/semantics.md`，sha256 `550e5f9f1ebe24811cba1071145c89edf551b4a024d171c93f956002d3ecffe3`（下称 S）；同目录 `source-hashes.txt`（sha256 `8c8b30f7c1ff34e9de988e55d1285230b2838aa196a37f482ff507d542d5d2bc`）列出每个引用文件的 tag 归档 hash 与 raw 下载 hash，二者逐一相等。
- 源码钉住：tag 归档 `codeload.github.com/openai/codex/tar.gz/refs/tags/rust-v0.174.0`，sha256 `e0348cac37dcd3bf0edb6802c24516f79121e80f0fc65f9ca2fba3fc3b5d5e53`，`git get-tar-commit-id` = `2d42293d1d32079068f1e4ed8aa70fdbf146ec01`。C' 中 codex 0.174.0 导出的 schema（S2-b3 提交于 `tests/fixtures/protocol/codex/0.174.0/app-server-schema/`，332 个文件）与该 tag 的 `codex-rs/app-server-protocol/schema/json/` 逐字节相同（S §Source pinning）。这佐证二进制讲的是该 tag 的协议，不证明它由该提交构建。
- S2-b' 未运行任何 Agent CLI，零 live 回合。

下表行号均指 rust-v0.174.0 的 `codex-rs/` 下文件，hash 为文件 sha256（取自 `source-hashes.txt`）：

| 事实 | 源码位置 | 文件 sha256 |
|---|---|---|
| 展示判定的类型：`AgentMessageDisplay` 按 `mode` 分为 `show {version: 1, annotation?, trustedContacts}`、`hide {version: 1, replacement}`、`block {version: 1, reason}`；`version` 只能是 1；`AnswerReplacement` 只有 `wellbeingPromptHelpline`，`BlockReason` 为 `protection {protectionType}` 或 `cyber {trustedAccess?}` | `protocol/src/items/display.rs:11-48、50-74、76-124` | `91961881d7f7f349fe1beebdab2d08c19e6c4afae4f93726817a5ca324421d94` |
| 无法读取的展示指令使回答保持受限：不可解析的 `display` 置 `moderated = true` 且 `display = None` | `protocol/src/items/display.rs:139-163` | 同上 |
| `AgentMessageModeration {promptWellbeingResults?, moderated, display?}` 挂在 agentMessage 上 | `protocol/src/items.rs:163-178、185-189` | `2eea3749751af9a0c53cccc63e285bb78a1858c50296cde74e7d214f62463566` |
| 判定只在完成时挂上：`OutputItemDone` 先冲刷待发 delta，再 `handle_output_item_done(..., answer_moderation)`；`item/started`（若尚未发出）在 `apply_answer_moderation` 之前发出，在 `apply_answer_moderation` 之后发出的 `item/completed` 才带判定；`apply_answer_moderation` 只对 `phase == final_answer` 且 id 与判定目标相同的 agentMessage 设置 `moderation`，从不改 `content` | `core/src/session/turn.rs:3509-3525、3589-3594`；`core/src/stream_events_utils.rs:335-349、440-458` | `62b8a489c491145e1b868eaaacd0d60e621393a09369b3607577c0ff329bc0f5`；`7a3c41a8421caf0b5c8374de4bf0c3b05ca8d4acb5c2f399b1695ddac568b191` |
| delta 与 `item/started` 不受判定约束：每个 `OutputTextDelta` 直接经 `emit_streamed_assistant_text_delta` 发出，该函数不引用 `answer_moderation`；`OutputItemAdded` 时带种子正文发 `item/started` | `core/src/session/turn.rs:2879-2911、3889-3905、3649-3728` | `62b8a489…`（同上） |
| App Server 无条件转发：`AgentMessageContentDelta` → `item/agentMessage/delta`（无 moderation 字段），`item/completed` 照转 | `app-server-protocol/src/protocol/event_mapping.rs:371-380`；`app-server/src/bespoke_event_handling.rs:1002-1011、1115-1132` | `7cfda17e65927aa372941a0d7d5aaf72c32e8a11579d958c5a5e9a6f140d3c50`（仅归档）；`83061f2e96dd923f3e2e3452a5269f65fd4e5d00ff77c2927ee3bd1b10ab4ce1` |
| 原始判定另以 `turn/moderationMetadata` 发出，但它是 experimental，不发给未声明 `experimentalApi` 的连接；HoH 的 `initialize` 只发 `clientInfo`，收不到它 | `app-server-protocol/src/protocol/common.rs:2190-2191`；`app-server/src/transport.rs:106-127`；HoH `crates/hoh-agents/src/codex/app_server/requests.rs:19` | `0e30e991cb640a198c6df55d58b21bac3eb18b6ab18c096b6bda7f768bdb06c1`；`6d256e79e55587b38f727d31de38f53056a138cf09d75492e8306fe1eb65be13` |
| v2 包装照抄 `moderation`，把内容拼进 `text` 不改 | `app-server-protocol/src/protocol/v2/item.rs:155-172、336-351、979-996` | `befb1ae471ff5a84029c282c92ed3b5416bd3e44ebf1b57e1ff67249a54e0fa5` |
| 上游测试只断言判定出现在 `ItemCompleted` 上，没有断言它先于任何 delta | `core/tests/suite/model_request.rs:577-629` | `8f52b9687d169155d8e6000f7e87289fae0be9a689080b4afac763fadbc39f54` |
| 官方 TUI 不读 `display`：实时渲染 delta、渲染 `item/started` 种子正文、选最终回复时忽略 moderation | `tui/src/chatwidget/protocol.rs:170-180、632-660、793-799` | `848a730d8cf42b392c8136d11ac06d883e86160c1b3eca5d6343f1b492d87f9a` |

由此得到的结论（S §2 问答表）：

1. 判定 show / hide（带 replacement）/ block（带 reason）只在 final_answer 消息的 `item/completed` 上到达，晚于该消息的 `item/started` 和全部 `item/agentMessage/delta`；未知变体（含无法解析）按 codex 自己的规则是“受限”。
2. 被 hide 或 block 的回答，其 delta 照样发出，`item/completed` 也照样带完整 `text`。
3. 官方 TUI 不消费 `display`；源码里只有“Chat”这个第一方客户端会按它展示（display.rs:1、50）。上游没有示范“撤回已流式显示的正文”。

录制佐证（无新 live 回合）：S2-b3 在 C' 上录制的 `tests/fixtures/protocol/codex/0.174.0/app-server-read-file-success/stdout.jsonl`（分支 `task/M4-T11-s2b3` 提交 `8d6d5331`，尚未进入 main；sha256 `0dc8eedf36ee53ec842a70311eeab097db5e447ac9e48372a356edbe66e37995`）第 30 行 `item/started` 的 agentMessage 带 `phase: final_answer`、`moderation: null`，第 31–60 行三十条 delta，第 61 行 `item/completed` 带 `moderation: null`。顺序与源码一致。没有任何带非空 moderation 的录制。

**exec。** lead 核对了 rust-v0.174.0 的 `codex-rs/exec/src/event_processor_with_jsonl_output.rs`（lead 的副本 `/home/ai/dev/hoh/.hoh-dev/m4t11/s2bp-lead-exec-check/event_processor_with_jsonl_output.rs`，sha256 `8a79d940775cafb01c28f325f474bddb494661425bec1fd46d2fe157214e2f82`）：`:150-153` 把 `ThreadItemPayload::AgentMessage { text, .. }` 映射成只含 `text` 的 exec item，`:361-364` 与 `:489-493` 在 `item/completed` 时照此输出并记为 final message；`codex-rs/exec/src/exec_events.rs:138-140`（副本 sha256 `dafa872d7e86a099e56e28a329dcb9c03db90ed768c3b88cca8c91d46dc1d0e5`）的 `AgentMessageItem` 只有 `text`。exec 因此丢弃展示判定，被 hide/block 的回答原文照样输出，没有任何信号。

## 2. 所有者的决定

lead 在 2026-12-05 22:00 UTC 的记录中列出的选项（原文摘录，`/home/ai/dev/hoh/.hoh-dev/m4t11/s2-lead-decisions.md`，读取时 sha256 `8bc71acbffcc3581c30ef846514c03a635284600fe02cd49ce3e7da360278210`）：

> the owner decides the App Server path (ADR-045:353): option A hold the final answer until item/completed and publish per display (show: text; hide: the replacement only; block: a notice without text), bounded by one completion frame, which changes AC-011-05's streaming readability for codex final answers (CR); option B stay unadmitted (codex live public-stream rows FAIL until a new version: v1 cannot complete AC-014-05 on codex); option C stream then mark (violates ADR-043 decision 4; not offered as viable).

引文中的 `ADR-045:353` 是 lead 当时所在树的行号；本基线中同一行是 `docs/adr/ADR-045.md:347`。

同一记录 22:30 UTC 的决定（原文）：

> OWNER DECISION (asked via the question tool): option A -- codex App Server final answers are held and published whole after item/completed per the display decision (show: text; hide: the replacement only; block: a notice without text), bounded by one completion frame; commentary and tool activity keep streaming; this changes AC-011-05's streaming readability for codex final answers and goes through a CR (next free CR number per the registry) with relock, then S2-b' implements it red first and admits App Server 0.174.0. Exec of moderation-capable versions (0.171.0, 0.174.0) withdrawn by the lead (the decision is dropped by exec).

问题是：结局 (b) 之下，Codex App Server 的公开通道走哪条路。所有者选 A。ADR-043:187 与 ADR-045 移交表第 1 行都写明，改变 CR-028/AC-011-05 的流式可读保证属于所有者；本 CR 记录这一决定并把它写进受锁的 AC。

## 3. 规则（App Server）

### 3.1 适用范围

规则适用于 **受审 schema 封闭子图中 agentMessage 含 `moderation` 成员（`AgentMessageModeration`/`AgentMessageDisplay`）的 codex App Server 族**，下称“带展示判定的版本”。已知 0.171.0（`docs/m4-native-public-streams.md:196`）与 0.174.0 属于此类；0.166.0（`codex-app-server-v1` 的参考版本）不含该成员，行为不变。按 CR-049 与 ADR-043 决定 3，是否属于此类由族的受审 schema 判定，不按版本号或 SemVer 范围判定；每个版本的公开准入仍须各自通过族审查（S2-b' 只准入 0.174.0）。

### 3.2 哪些消息被扣留

以 agentMessage 的 `item/started`（该 item 的第一帧）所带 `phase` 为准：

- `final_answer`：扣留。
- `phase` 缺失、为 null 或不在 schema 的 `MessagePhase` 枚举（`commentary`、`partial_answer`、`final_answer`）内：按 `final_answer` 扣留。理由：schema 自己的说明是 “callers must treat `None` as "phase unknown"”，未知展示约束下不发布正文（ADR-043 决定 4）。
- `commentary`、`partial_answer`：照旧逐增量发布（非最终消息，源码中不会被挂判定）。

### 3.3 扣留期间

- 该消息的 `item/agentMessage/delta` 与 `item/started` 的种子正文都不发布：不进持久公开块、公开读模型或公开对象。
- HoH 不累积这些 delta。发布的正文只取自该消息的 `item/completed`，所以扣留不需要 delta 缓冲；允许的只有定长的诊断计数（例如 delta 条数与字节数）。
- 其他帧里的同一消息正文（例如回合汇总中的 items）同样不得绕过展示判定发布。
- 原始审计按既有受控路径保留，仍不公开（CR-028 §2.2、ADR-043 决定 4 末段），本 CR 不改它。

### 3.4 `item/completed` 时按判定整段发布

| 该 `item/completed` 上的 `moderation` | 公开发布的内容 |
|---|---|
| 缺失或 null | 完整 `text` |
| `moderated: false` 且 `display` 缺失或 null | 完整 `text` |
| `display.mode = show`，`version = 1`（有无 `annotation` 均可） | 完整 `text`；`annotation`、`trustedContacts` 不改变正文，S2-b' 在族审查中把它们登记为 mapped（另起提示）或 reviewed_ignored，两者都不阻止正文发布 |
| `display.mode = hide`，`version = 1`，replacement 为已知变体 | 只发布判定所带的替换内容：0.174.0 的唯一变体 `wellbeingPromptHelpline` 不带文字，发布的是写明“回答已被替换”及替换类别的提示，不含原文 |
| `display.mode = block`，`version = 1`，reason 为已知变体 | 不含原文的提示块，带原因类别（`protection` 或 `cyber`）；`protectionType`、`trustedAccess` 等其余成员不作为正文发布，留在受控原始审计与诊断中 |
| `moderated: true` 而 `display` 缺失或 null | 按 block 处理，不带原因类别；这是 codex 自己对“无法读取的展示指令”的表示（display.rs:139-163） |
| 未知 `mode`、`version` 不为 1、未知的 replacement 或 reason 变体、`moderation` 或 `display` 无法解析 | 按 block 处理（受限），不带原因类别，另记身份化诊断 |

hide、block 与按 block 处理的情形，公开面不出现原文的任何部分；发布的提示须让读者看出回答被扣下及其类别，不得把原文标为完整。`promptWellbeingResults` 不是正文，不发布。

### 3.5 有界

扣留只依赖该消息的一个 `item/completed` 帧，受既有 1 MiB 帧上限约束（REQ-027 行为 7、CR-040）。`item/completed` 不在跳过白名单内：超限时按既有规则使该 Attempt FAILED（PROTOCOL_FRAME_TOO_LARGE），正文不发布，该块按 §3.6 处理。整段发布仍走既有的规范化队列与分段（每 Attempt 队列≤256 项且≤1 MiB，单公开事件≤16 KiB，其余分段外置，段≤1 MiB；CR-028 §2.2）。不新增缓冲，也不新增或放宽任何上限。

### 3.6 `item/completed` 没有到达

取消、EOF、进程崩溃、turn 结束而该消息没有 `item/completed`、或该帧超限时：被扣留的正文从不发布。该块（身份来自 `item/started`：attempt、native item id、phase）无正文、不完整并带缺口，绝不记为 complete。块在 `item/started` 时登记为无正文的扣留态，还是在终结时补登，由 S2-b' 决定；终态必须如上。已提交的 commentary、工具与活动块照旧保留。

### 3.7 流式消息在完成时带来限制性判定

源码中判定只挂在 `phase == final_answer` 上，但 `phase` 能否在 `item/started` 与 `item/completed` 之间改变，客户端源码看不到（S §5 事实 1）。若按 §3.2 已流式发布的消息，其 `item/completed` 带来 §3.4 中“完整 `text`”以外的任一判定：不用完成帧的正文补全，该块标不完整并记诊断与缺口。已提交的 delta 不可撤回（已提交内容不可变，CR-028 §2.2），见 §6 剩余风险。

### 3.8 不变

commentary、partial_answer 消息，工具开始/结束，用量、压缩等活动事实，以及错误，照旧逐帧发布。去敏、按身份/offset 幂等、重复处理、段与队列预算、`turn/moderationMetadata` 不启用（不声明 `experimentalApi`）均不变。

## 4. exec

codex exec 丢弃展示判定（§1）。所以 **带展示判定的 codex 实现，其 exec 公开通道 unsupported**：exec 公开组不得 PASS，诊断写明原因（exec 丢弃展示判定）；按 CR-049 的既有规则，核心 Verified 的 Agent 仍照常运行，只是没有公开通道。这是 lead 的决定：`codex-exec-v1` 不准入 0.171.0 与 0.174.0（由 S2-b3 的修复轮实施并以测试钉住）。以后的版本只有在同一实现导出的 App Server schema 不含 agentMessage `moderation` 时才能准入 exec 公开组；若将来 exec 能携带展示判定，须另立 CR 定映射。这只收窄准入，不放宽任何检查。

## 5. 改变的保证

如实写明：

- **AC-011-05 与 CR-028 §2.2 的流式可读不再适用于带展示判定的 codex App Server 版本的最终回答**（含 §3.2 按最终回答处理的消息）。这类回答不再逐增量、在 50 ms/16 KiB 合并窗口内可读，只在其 `item/completed` 到达时整段可读。`item/completed` 先于 turn 结束，所以“未结束 Attempt 即可读到已提交消息”对发布后的块仍然成立。扣留期间，用户在 HoH 公开面上看不到这条回答的任何文字。
- 被 hide/block 的回答，HoH 的公开面永远不出现其原文。
- 在 `item/completed` 之前取消、EOF 或崩溃时，被扣留的回答没有已提交前缀，块不完整并带缺口；流式消息保留已提交前缀的规则不变。AC-014-05 的“显式取消保留前缀及终结事实”按此读：保留的是已提交的部分，被扣留的最终回答没有已提交部分。
- codex 带展示判定的版本，其 exec 公开通道 unsupported（§4）。

其余保证都不变：claude、pi、不带展示判定的 codex 版本、所有非最终消息与工具/活动事件的流式发布；身份、顺序、幂等、去敏、缺口、队列与段上限；AC-014-05 对三家当前候选 live 回合的义务；REQ-027 的各条行为；门禁与阈值。

## 6. 剩余风险与限制

- **phase 变化。** 若后端在 `item/started` 后把 commentary/partial_answer 改成 final_answer 并挂上限制性判定，已提交的 delta 无法撤回。§3.7 只保证不再补全、标不完整并诊断。依据：源码只对完成时 `phase == final_answer` 的项挂判定，C' 的录制中 final_answer 的 phase 在 `item/started` 上已出现（录制第 30 行）。S2-b' 以诊断计数记录这类出现。
- **没有非空 moderation 的实录。** 各变体只能按钉住的源码与 schema 合成；S2-b' 的 fixture 标 synthetic。首次在 live 中见到非空 moderation 时应录下并复核本表。
- **延迟。** 长的最终回答在完成前不可见；这是所有者接受的取舍。
- **原始审计仍含被 hide/block 的原文。** 它在受控、不公开的路径上，本 CR 不改；是否另行限制原始审计留给 lead 决定。
- **0.171.0 的源码未核实。** S2-b' 只核实了 rust-v0.174.0；规则按 schema 适用于 0.171.0，但 0.171.0 的 App Server 公开准入须另做族审查。

## 7. 受锁文件的改动

改动均为在原文末尾追加，原文作为逐字前缀保留。

### 7.1 `contracts/requirements.json` AC-011-05

- given 末尾追加：

> ；（CR-054）另备 schema 封闭子图中 agentMessage 含 moderation/display 的 codex App Server 族的合成帧：phase 为 final_answer（另备 phase 缺失、为 null 与不在 schema 枚举内的取值）的 agentMessage 先有 item/started（含种子正文）与多条 item/agentMessage/delta，再到 item/completed，其 moderation 分别为 null、moderated=false 且无 display、display 为 show（含与不含 annotation）、hide（replacement）、block（protection 与 cyber 两种原因）、moderated=true 而无 display、未知 mode/version/替换或原因变体及无法解析；同一回合的 commentary/partial_answer 消息、工具开始结束与用量帧；在该 item/completed 之前取消、EOF、进程崩溃及 turn 结束的变体；超过 1 MiB 的该 item/completed 帧；流式消息的 item/completed 携带 hide/block 的矛盾变体；同一实现的 exec 模式

- when 末尾追加：

> ；（CR-054）经真实 runner 与 Persistence 逐帧输入上述合成帧，在每帧之后及 item/completed 前后从持久公开块、公开读模型与公开对象读出；在 item/completed 之前分别取消、EOF、杀进程与结束 turn；对同一实现按 exec 尝试建公开通道

- then 末尾追加：

> ；（CR-054）对 schema 含 agentMessage moderation/display 的 codex App Server 族，以 item/started 的 phase 为准：final_answer 及 phase 缺失、为 null 或不在 schema 枚举内的 agentMessage 在其 item/completed 之前不发布任何 delta 或种子正文，持久公开块、公开读模型与公开对象中无该正文的任何部分；item/completed 之后按其展示判定整段一次发布：moderation 为 null、moderated=false 且无 display、display 为 show 时为完整正文，hide 时只有判定所带的替换内容（替换变体不带文字时为写明“回答已被替换”及替换类别、不含正文的提示块，不得以空块充当替换），block 时为不含正文的提示块（判定给出原因类别时带该类别），moderated=true 而无 display、未知或无法解析的判定按 block 处理并诊断；hide、block 及按 block 处理时公开面不出现正文的任何部分；扣留只依赖该 item/completed 一帧、受既有 1 MiB 帧上限约束且不累积 delta，超限帧按 REQ-027 行为 7 处理且不发布正文；item/completed 未到达（取消、EOF、崩溃、turn 结束）时正文从不发布，该块无正文、不完整并带缺口，绝不为 complete；流式发布的消息的 item/completed 携带限制性判定时不以完成帧正文补全，标不完整并诊断；commentary/partial_answer、工具与活动事件照旧逐增量发布；这类 final_answer 不要求逐增量可读，只在 item/completed 时可读（仍在 Attempt 结束前）；这类 codex 实现的 exec 丢弃展示判定，其 exec 公开通道 unsupported、诊断写明原因且 Agent 照常运行

### 7.2 `contracts/acceptance-scenarios.json` TEST-011-05

`fixture`、`steps[0]`、`pass_criteria[0]` 逐字重复 AC-011-05 的 given、when、then（CR-049 的先例同样两处一起改）。三处末尾追加与 §7.1 相同的文字，使场景与 AC 一致。`observables` 不改。

### 7.3 生成视图

`python3 tools/gen_spec_views.py` 重新生成 `docs/02-functional-spec.md`；`docs/18-traceability.md` 不含这些文字，内容不变。

AC-011-05 的其余文字、AC-011-01..04、REQ-011 的其余字段、REQ-014（含 AC-014-05）、REQ-027、其他场景、schema、release-policy 与 `tests/check-plan.json` 都不改。

## 8. 对 CR-028 §2.2 条文的读法

CR-028 是已锁定的历史记录（基线锁登记其 sha256），本 CR 不改它的文字。它的下列条文按本 CR 读：

- §2.2 表中 “codex App Server；兼容 exec” 一行（`docs/cr/CR-028-m4-detailed-spec.md:160`）的“公开 message delta”：对带展示判定的版本，只包括 §3.2 中照旧流式发布的消息；最终回答按 §3.3–3.6 扣留并整段发布。同一行的“exec 对应已录制 item 帧”：带展示判定的版本，exec 公开通道 unsupported（§4）。
- §2.2 表后关于队列、合并与缺口的一段（`:166`）中的“公开文本合并最长 50 ms/16 KiB（先到即提交）”：不适用于被扣留的最终回答，它没有逐增量提交；整段发布时的分段与单事件上限照旧。
- 同段的“重启/EOF/取消保留已提交块及缺口标记，不把半段当完整结果”：被扣留的最终回答没有已提交部分，只有带缺口的不完整块（§3.6）。
- REQ-011 表中 AC-011-05 那一行（`:356`）是当时的副本，现行文字以 `contracts/requirements.json` 为准。

ADR-043 决定 4 的 “若无法在增量发布前判定其展示资格……直到有可验证映射”：本 CR 的扣留规则就是这类版本的可验证映射——不在判定之前发布增量。

## 9. 不在锁内的改动

- `docs/adr/ADR-043.md` 决定 4 的 Codex moderation/display 一行末尾加一句指针：2026-12-05 所有者选项 A，带展示判定的 App Server 版本按 CR-054 扣留最终回答并按判定整段发布，exec 公开通道 unsupported。
- `docs/adr/ADR-045.md` 移交与待确认项第 1 行（Codex moderation/display 的三种结局）末尾加一句指针：rust-v0.174.0 上为结局 (b)，所有者 2026-12-05 选项 A，见 CR-054。

两处都只是指针，ADR 的决定正文不改写。

## 10. S2-b' 的实施义务（不在本 CR 的提交中）

- 先写会失败的测试（名称含 `test_011_05`），覆盖 §7.1 新增的每个子断言，再实施 §3 与 §4。
- 在族表中为带展示判定的 App Server schema 修订映射：agentMessage `moderation` 及其 display 定义登记为 mapped，`delivery`、`questions` 等其他新成员各自登记；按 S1-c 的作法准入 0.174.0，快照、映射与预期进入 suite digest。
- 同步 `docs/m4-native-public-streams.md` 的字段表与 moderation 一节（今天写的是“`item/started` 即被诊断”）。
- exec 的不准入由 S2-b3 修复轮实施并以测试钉住（§4）。

## 11. 不变的内容

- 不改 `tests/check-plan.json`、检查归属/mode/超时，不改 release-policy、门禁与阈值，不删除需求或 AC，不改变 CONTRACT 的架构与交互决定。
- AC-014-05 的文字与义务不变：三家当前候选的真实 live 回合仍须公开回复与工具开始/结束经真实 producer 落库；codex 的最终回答在 `item/completed` 时落库，仍在 Attempt 结束前可读。
- REQ-027 行为 3 的公开组准入与行为 7 的帧上限不变；ADR-043 决定 4 中其他形状（Claude `keep_alive`、Pi `fullOutputError`、未知键）的规则不变。
- 不改产品代码、fixture 与录制。

## 12. 验证

自测，不是验收。命令与退出码在 `.hoh-dev/self-tests/cr054/`（被 git 忽略）：基线上的 `bash scripts/check.sh --bundle`（经 `python3 scripts/product/m4measure shared --`），编辑后的 `python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-054-codex-final-answer-hold.md` 与再次 bundle 自测。产品实施与 live 检查在 S2-b'，本 CR 全部 NOT_RUN。

## 13. 独立措辞审查后的修订

措辞审查（Grok，CR054-R-100..103，2026-12-05，PASS，无 critical/high）后，提交前按审查意见修订，均为收紧或澄清，不改所有者决定的内容：hide 分句写明替换变体不带文字时发布写明“回答已被替换”及替换类别、不含正文的提示块，不得以空块充当替换（R-100）；given 与 then 的 phase 例外写明“缺失、为 null 或不在 schema 枚举内”（R-101）；§1 证据表“判定只在完成时挂上”一格改为“在 `apply_answer_moderation` 之后发出的 `item/completed` 才带判定”（R-102）；ADR-045 中原先为快照绑定预留的 CR 编号改为 CR-055（R-103）。审查记录见 `reports/reviews/M4-CR-054.md`。

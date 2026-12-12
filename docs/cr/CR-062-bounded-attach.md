# CR-062 · TUI 附着的同水位历史窗口与事件分页

ID：CR-062
状态：APPROVED
批准人：lead（CTO）依 CR-003 D1 于 2026-12-12 在记录提交批准并重锁（基线第 42 版 → 第 43 版）。REQ-005 的新句是所有者 2026-12-12 的决定；只读 API 为附加细化。本 CR 经两段互补审查（agy 半 A 契约精确性 CR062-R-100..399，Pi 半 B 一致性 CR062-R-200..299）：第 1 轮半 A 有 2 个 high、1 个 medium、1 个 low，lead 按审查给出的措辞修复（修复 1），第 2 轮复审无发现；半 B 第 1 轮无发现。记录见 `reports/reviews/M4-T10-CR062.md`
日期：2026-12-12
类别：CR-003 D1 细化
基线：起草于 `task/M4-T10-cr062`，起点 `8068d20a8feab79f20343cf6df88748b57f98643`（基线第 42 版）；审查通过后分支 rebase 到 main `5d0e5f6dd`（range-diff 全为“=”，见审查记录），在记录提交重锁为第 43 版。
依据：所有者 2026-12-12 决定、DC-T10-TRANSCRIPT、[CR-028 §1、§2](CR-028-m4-detailed-spec.md)。

## 问题与范围

T10S2-A-01 发现，交互式 TUI 附着从 seq 0 回放，客户端保存的历史和输入事实随 Run 增长。ADR-041 决定 31 的首次订阅与决定 27 的输入存储偏离了 CR-028 §1 的启动顺序和缓存约束。所有者于 2026-12-12 决定通过 CR 改写 REQ-005 的附着行为，保持全部 AC 原文。本切片只改契约与文档，补齐 CR-028 §2 的公开读取接口。host 与客户端切片随后实施。

## 决定

### REQ-005 的 `behavior[2]`

> hoh attach <run_id> 必须连接现有host并订阅该Run，attach本身不得创建Run、Task、Attempt或dispatch。交互式TUI先读取同一水位H的Run快照与不超过H的有界最近已提交历史窗口，再按cursor从H之后接live；窗口外的已提交历史（含脱离或HUP期间提交的事件）及其公开正文全部保持可达、按需分页读取，客户端缓存淘汰不删除也不隐藏任何已提交事实。非交互的 --output stream-json 仍先按cursor完整回放该Run的已提交事件再接live；--output json 仍只返回该Run的当前快照并退出。

### E · 已提交事件页

沿用 `listTimeline` 与 `listProjectTimeline` 的作用域划分，两个操作名都用 `list` 表示有限页，显式区分 Run 和项目，避免与 `streamEvents` 混淆。

| GET 路径 | operationId | 可见事件 |
|---|---|---|
| `/v1/runs/{run_id}/events` | `listRunEvents` | 仅指定 Run 的已提交事件 |
| `/v1/project/events` | `listProjectEvents` | 仅当前 host 项目中 `run_id=null` 的公开事件。独立路径保留原 `GET /v1/events` 的 SSE 语义 |

两个操作都返回 200 JSON `EventPage {items: [Event], next_cursor, watermark, oversize?}`。每项直接引用 `./protocol.schema.json#/$defs/Event`，与 SSE 的公开 data 对象逐字段相同，沿用同一公开字段处理。末页 `next_cursor=null`，空历史也返回固定水位。

- `limit` 为 1–500，默认 100。`watermark` 是含端点的上界 H，首页省略时由 host 固定并返回当前已提交水位。续页沿用 H。`after_seq`、`before_seq` 均不含端点，`order=asc|desc` 按 seq 严格排序，默认 `asc`。可选 `kinds` 为非空的逗号分隔种类列表，空值或空项按非法查询拒绝；可选 `attempt_id` 指定 Attempt，只在 Run 路径上提供（无 Run 的事件不属于任何 Attempt）。各过滤条件取交集。
- `cursor` 绑定作用域、所有过滤条件、方向、limit、H 和索引 generation。每页条数不超过 limit（上限 500），序列化后的整页（含信封）不超过 256 KiB。单个 Event 使其序列化后的整页（含信封）超过 256 KiB 时，该 Event 独占一页并标 `oversize: true`，完整返回，禁止截断或丢弃；`oversize: true` 当且仅当出现这种页。客户端须接纳这一项并计入元数据预算。AC-064-02 负载中没有这样的事件，测量中任何超限页仍判 FAIL。
- 复用 Timeline 的错误体。403 沿用 Forbidden。Run 不存在返回 404 RUN_NOT_FOUND；Run 路径上参数或游标非法、未来水位、或 `attempt_id` 属于其他 Run 时返回 404 BAD_REQUEST（与 Run Timeline 相同，不以空页作答）。项目路径没有 Run 选择参数，也没有 `attempt_id`：参数或游标非法、未来水位返回 400 QUERY_INVALID 和参数详情，没有匹配事件时返回 200 空页，不定义 404。索引重建中（尚无就绪服务代）或 `indexed_through < H` 时返回 503 DB_BUSY、`details.reason=index_rebuilding`，不返回残页。generation 切换后旧游标返回 410 CURSOR_EXPIRED，`snapshot_watermark` 位于顶层，客户端重新取快照。单纯重启不换代。

### T · Timeline 方向和 I · 按 ID 读取输入状态

- `listTimeline`、`listProjectTimeline` 仅增加相同的 `order=asc|desc`（默认 `asc`），游标绑定方向。保留原过滤、页结构与错误。Focus 和 Timeline 可先读最新一页。
- `listInputStates` 增加可选的 `input_id` 过滤，游标的查询条件包含该 ID。查询非驻留输入时使用最新已应用 seq 作水位，绝不沿用附着时的 H0（TXR-R-108）。常规历史分页仍沿用 `InputStatePageRef` 的 H。Page、错误及 Run/query/H/generation 绑定不变。

### 客户端如何使用这些读取（DC-T10-TRANSCRIPT）

- R3、R4：首个稳定画面前只取一次 getRun，得到 H0。在 H0 上倒序读 E，填满视窗或达到驻留上界即停，并读同水位的输入首页，再订阅 SSE `after=H0`。窗口已装入且流的 `: upto` 已应用才算稳定，此前的 Run 事件只记待刷新，首次稳定后再统一刷新。续接游标从 H0 起，只随已应用事件前进。尚未应用增量就断线时仍从 H0 之后续接；已有增量时保留决定 31 的边界去重。重连追平在 `: upto` 前超出驻留上界时，放弃该流、标记 stale，重取快照与尾页，旧历史仍可分页读取。
- R7：序号为 s 的内联正文用 E 的 `after_seq=s-1` 和 `before_seq=s+1` 精确重取，分段正文用既有 Artifact Range。E、T、输入、详情和正文合计最多两页在途。
- R8、R15：锚点绑定作用域、块身份、正文版本与字素偏移。淘汰不改变锚点。403 后显式重连以新快照与尾页重建，按身份重取锚点块。淘汰拆分已载入区间，不连续处显示「未载入 n 条」。过滤造成的项目 seq 空隙本身不说明有事件未载入。
- [ADR-041](../adr/ADR-041.md) 决定 31、27 的原启动与无界输入存储约定由上述设计取代。决定 31 保留去重与命令回声处理，区分已载入数和已同步水位。决定 27 只为至多 1000 个驻留输入保存基态和增量，淘汰时一并释放，按 ID 取回，用完整事实日志作独立模型核对。决定 75 改为倒序首屏、按需续页，决定 1 明确分页与 SSE 共用 `fold`。

## 受锁文件与生成视图

受锁文件只改 `contracts/requirements.json` 的 REQ-005 `behavior[2]` 与 `contracts/openapi.json` 的 E、T、I。执行 `python3 tools/gen_spec_views.py`，更新 `docs/02-functional-spec.md`，`docs/18-traceability.md` 字节不变。未锁定的接口清单和历史测试说明同步见 `docs/05-data-api.md`、ADR-014、ADR-031。

本分支保持 DRAFT 与原锁。分支 bundle 应报基线摘要不符。临时副本中的 APPROVED、生成、重锁和 bundle 只验证可重锁性。独立审查通过后由 lead 在记录提交批准并重锁。

## 不放宽

- 完整保留需求范围、优先级、发布目标、release_class、失败模式、全部 AC 和 TEST 映射。不改 `tests/check-plan.json`、`contracts/release-policy.json`、门禁或任何阈值。本切片的自测不能替代产品验收。AC-064-01 的固定水位、索引计划、错误语义与 AC-064-02 的 1000 个描述、4 MiB 正文、两页在途、历史可达、锚点、内存及延迟要求全部保留。
- AC-005-01 / TEST-005-01 保留原 PTY 场景。客户端切片只调整传输观察，分别记录分页与 SSE 的 seq，核对该 Run 在 `(S0, watermark]` 内的每个事件在首屏或 PageUp 后可见，附着流无 seq ≤ H0，状态栏分列已载入与已同步。Attempt 数、FakeAgent start 次数与独立 Commander 触发用例保持不变。补 `t10tx_hup_history_is_visible_after_eviction` 核对窗口外标记。
- AC-005-02 / TEST-005-02 的三个非交互客户端仍用 `follow::Watch` 从 cursor 完整回放并比较 seq 序列。并发附着与 JSON 快照用例原样保留，补 `t10tx_cli_output_modes_do_not_use_tui_windows` 防止交互窗口影响非交互输出。
- AC-010-04 的一次重放、分批及快照加增量比较同一组 Event 的完整折叠，逐字段核对，缓存不充当完整日志。AC-015-05 的实时路径仍由原 SSE 直接交付公开增量，提交到可见之间没有额外取正文的往返。
- 不改 CONTRACT 架构。只读分页复用现有事件、索引和事务边界，`contracts/sql/` 不动。`contracts/protocol.schema.json` 已定义 Event，`contracts/candidate.schema.json` 的冻结身份与内容不受读取影响。适配器交付方式未变，`docs/13-adapters.md` 不动。CR-028 和其他已批准 CR 原文保留。

## 后续

1. host 切片实现 E、T、I。在 `query_sql` 登记语句，按 `TimelineRun` 做计划与 EXPLAIN 测试。Run 和 Attempt 读取用 `ui4_events_run_seq`、`ui4_events_attempt_seq`，按种类查询用 `events_run_kind` 逐种类限量读取，不在 seq 索引上事后筛种类。按输入 ID 读取用 `ui_events_input_kind_h`。用 `t10tx_run_events_page_contract`、`t10tx_timeline_desc_h13_union_is_exact` 覆盖超大单项与 H13 多分支倒序归并，核对 `projection.activity` 是否已有当前 Attempt。
2. host 与 T05 S5a 合入后，客户端切片实施 DC 的 R1–R15 和配套回归，T08 S3b 在该版本上变基。正式测量和独立验收留在原定阶段。

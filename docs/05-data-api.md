# 数据模型与接口契约

机器规范：`contracts/protocol.schema.json`、`contracts/openapi.json`、`contracts/sql/001_initial.sql`。首次实现可扩展字段，但删字段/改语义需schema版本与ADR。

## 身份与职责

Project为规范化repo路径和项目ID；SpecificationRevision为Git规格内容hash；Requirement是稳定ID；AC隶属Requirement；Task是可执行工作；Run是一轮长期目标执行；Iteration是一个可验证增量；Attempt是某角色的一次可重试执行；Session是底座会话；Candidate是冻结工件；Evidence是原始观察；Decision是Commander建议；Issue是需修复的事实；Release是最终工件与证据集合。

一个Run含多个Iteration，每轮含多个Task/Attempt；重试只新增Attempt，不把旧失败覆盖。Session可以续用，但QA与开发、Commander与Reviewer必须不同session identity。配置revision与role_epoch一起绑定到attempt；role_epoch按(run, role)维护（`role_bindings`），更换Commander不会隔离Developer在途结果。每个项目一个数据库（`.hoh/state.db`），因此`events.seq`就是项目内序号。

## 状态与事务

Run: CREATED→DISCOVERING→SPECIFYING→READY→RUNNING→VERIFYING→COMPLETED。任一非终态可进入PAUSE_REQUESTED→PAUSED、WAITING_EXTERNAL、BLOCKED、CANCEL_REQUESTED→CANCELLED、INCOMPLETE、FAILED。恢复回到保存的resume_state并先reconcile。COMPLETED不得因用户新目标重新打开同run；新run引用旧baseline。

Task: PENDING/READY/LEASED/RUNNING/IMPLEMENTED/VERIFYING/ACCEPTED/BLOCKED/CANCELLED。实现完成不代表ACCEPTED。需求验收状态是按(spec_revision,candidate,AC)计算的投影，不仅一个mutable done布尔。

事务原子写：状态update(WHERE revision=expected)、event append、outbox insert。ACK在commit之后。UI绝不能先显示事实成功再异步落盘。日志文本可异步写，但关键事件不得在内存队列满时静默丢弃。

## 标识与消息

使用UUID等不依赖墙钟排序的全局ID；展示短ID仅为UI。event_seq为每项目单调序号，sort依据seq而非timestamp。timestamp用UTC RFC3339；耗时用monotonic clock，重启间不可直接相减，另存UTC/checkpoints并明确测量区间。

HCP envelope包含schema_version、message_id、run_id、task_id、attempt_id、sender_role、recipient_role、role_epoch、correlation_id、causation_id、idempotency_key、expected_revision、spec_sha256、candidate_id、kind、payload。所有命令有ack/rejected，任务有completed/failed，两者不同。

ACK重复：同idempotency_key且同payload hash返回原结果；同key不同payload返回409 KEY_REUSE。消息有效期限不应删除重要结果；超期投递改成dead-letter可诊断。消费去重表以consumer+message_id唯一。

## Command API

StartRun、SetMode、SendInput、ConfigureTeam、ProposeSpecChange、PauseRun、ResumeRun、CancelRun、GetSnapshot、GetEvents、GetArtifact、GetCapabilities为内部操作。/plan/快捷键/Web按钮映射SetMode；不由每个入口重新解释Prompt。

ConfigureTeam 修改项目配置：payload 含 `bindings`（角色绑定，checkpoint 生效）、`scheduler`（调度参数，$defs.SchedulerSettings，CR-007）或二者。带 `scheduler` 且 run_id 指向已存在的 Run 时返回 409 RUN_CONFIG_FROZEN，整个命令不生效；run_id 为 null 时形成新的项目配置 revision，只对之后启动的 Run 生效。

HTTP `/v1/commands` POST接收typed command（含 ApproveSpec、AnswerQuestion 等类型化的 Plan 交互），返回202（已持久接受）含command_id、run_id和revision，不能把202理解为任务完成；StartRun 的 run_id 由 host 在同一接受事务内分配。同key同payload重放逐字节返回首次的202响应体并带 `Idempotent-Replayed: true` 头，同key不同payload返回409 KEY_REUSE（CR-003）。错误体的 code 取 protocol.schema.json 的 ReasonCode，附加上下文放在 details（键路径、环成员、required/available 等）。读取 `/v1/runs`、`/v1/runs/{id}` 及其 tasks/acceptance/issues/evidence/team/timeline/inputs 分页列表、`/v1/timeline`、`/v1/events?after=…&run_id=…`（SSE）、`/v1/artifacts/{id}`。CR-063 为 `listEvidence` 的 `items[].artifact` 增加可选的 `text_kind`，按绑定对象的 SHA-256 返回登记分类 `text`、`binary` 或无登记时的 `null`，客户端只为 `text` 读取正文，其他值或缺字段只显示元数据和下载动作。CR-062 为已提交事件补充 `/v1/runs/{run_id}/events` 和 `/v1/project/events`（仅无 Run 的公开事件）两条 JSON 分页路由，事件页和两条 timeline 路由支持 `order=asc|desc`（默认升序），inputs 按 `input_id` 查询时取最新已应用 seq 为水位。写操作带expected_revision；冲突409、缺能力422、host不可用503、token或Host/Origin不符403。对象空间预检不足返回 503 `STORAGE_LOW_SPACE`（`retryable=false`，`details` 含 `reason`/`available_bytes`/`required_bytes`/`min_free_bytes`，CLI 退出 69 且不自动重试），与状态事务满盘 503 `DB_FULL`（`retryable=true`）区分。未知command返回400，不静默忽略。

## 事件流

SSE id=event_seq；先记录high-watermark H，replay(after,H)，然后live>H；缓冲不足时客户端重新replay，不能遗漏窗口。Last-Event-ID与query after同时存在时拒绝矛盾值。保留期外cursor返回明确resync提示和snapshot_watermark，客户端装snapshot后续接。异步日志块不是逐字符都落DB：有界合并token delta，但tool/start/end、decision、acceptance必须完整。

## 规格、证据与备份

Git规格文件权威，DB保存索引及引用hash；索引构建失败保留旧snapshot并标stale，禁止基于半更新索引派发。对象文件写临时、fsync、rename后登记；清理仅删除未被活跃候选/证据/发布引用的对象。

SQLite在线备份API或暂停writer一致性备份 [S22]。升级前backup+integrity_check；迁移可逆与不可逆分开，回滚二进制时如schema更高必须恢复对应备份。禁止复制DB主文件丢WAL。

## Runtime记录与自举证据导出

protocol.schema.json的Candidate是运行时轻量引用（id+Git/spec/environment/test_plan身份）；candidate.schema.json是本开发工具的完整导出清单（candidate_id及source_files/原始ArtifactRef）。二者不是同一个序列化对象。导出器必须显式映射id→candidate_id并保留所有身份；不得把轻量引用当完整源代码校验证据。正式Rust实现可以采用同等或更强导出器，但门禁字段语义必须一致。

## M4 已批准的查询契约（CR-028，待实现）

2026-11-25 的 M4-T01 应用准备将命名读模型、timeline/Artifact Range/search、
对象错误与空间预检写入 `contracts/openapi.json`，实现由 M4-T09/T03/T02/T06 接续。
现有 tasks 路由和 getRun.projection.trace/regression 保留；SSE 的 seq 游标与
新查询页的 H+generation 游标不同，旧路由错误与顶层 snapshot_watermark 不变。
进度新增字段统计需求，原 acceptance 字段仍统计 AC。所有客户端只通过 host 查询。
SQL 003 只建派生结构，迁移运行器、分批回填、引用闭包和 GC 尚待对应任务接线，
本节不表示路由或回收已经可用。CTO 2026-11-25 的 C1–C5 应用决定见 CR-028 末尾；本应用分支保持 DRAFT、未 relock。

输入历史按既有 H/limit/cursor 读模型加法扩展：`InputStatePageRef` 精确为
`{run_id,watermark,limit,cursor}`，watermark 取 getRun 的 H，limit 为1–500、缺省100，
首 cursor 为 null。由新增只读 `GET /v1/runs/{run_id}/inputs` 返回既有 Page
（items/next_cursor/watermark）；续页保持同 Run/H/limit，cursor 绑定查询和 generation。
按 H 的已提交事实重建四态、实际角色/epoch/boundary和拒绝原因，后续事实不漂移旧页，
同H重建后新cursor所得内容相同，旧generation为410 CURSOR_EXPIRED并带顶层snapshot_watermark；
cursor绑定Run/query（含limit）/H/generation，错配为404 BAD_REQUEST。空页items=[]、
next_cursor=null、watermark=H，末页next_cursor=null。AC-064-01逐项核对。
不新增输入命令或投递循环。该扩展由 T03 交付，T02 消费，旧路由与错误语义保持。

启动时 Host 索引监督循环会在单写者线程上对已就绪代执行一次只读完整性检查（`ui::backfill` → `has_holes` + `missing_boundary`）：按主键顺序扫描 `events.seq <= indexed_through` 并对 `ui_event_index(generation, seq)` 做逐行 PK 探针（代价为 `O(N)`，遇首个空洞短路，健康库遍历全部 `N` 行），再扫描 `iterations`（`O(|iterations|)`）核对关闭边界；该检查不获取写锁、不触发命令钩子，也不在实时提交或 HTTP 读取路径上执行，覆盖缺失索引行与缺失关闭边界，不覆盖既有派生行字段级篡改，也不承诺百万事件下启动为 O(1)。

ui.task在同一H的RUNNING Task中，排序时间仅取该Task于H唯一RUNNING Attempt的attempts.started_at（runner接收派发、进入STARTING时持久化的启动事实）；重试使用当前新Attempt，忽略已结束历史Attempt，不用Task创建时间/首次启动/客户端时钟替代。按解析后的UTC时刻降序、同时间按task_id升序；无唯一RUNNING Attempt或started_at缺失/不可解析时排序值为unknown，排在已知时间之后，unknown之间仍按task_id升序，不借旧Attempt补值。没有RUNNING Task时ui.task=null；其它Task仍由tasks路由可查。决策依据取公开 basis/reason/note，
影响取已提交 effects，分别带来源；缺失显示 unknown 且不计 PASS。T02 经 refinement CR
以加法可选协议字段补齐缺失类别的真实生产者，fixture 不捏造依据或影响。
T02 先交付小屏显示与自身其余 AC；T06 写者在共享 progress 交付后补齐并执行
`test_011_04` 的四组事实、小尺寸交互和恢复断言，T12 依赖 T02/T06 收取完整验证证据。其 T02 属主与37条 AC 集合不变，T04 收取 T12 证据。

公开段的出现身份为 `(block_id,stream,first_offset)`；`artifact_id` 是可复用的内容对象外键。
相同正文的不同消息、同块不同offset的相同段均保留，重放按input/native身份/offset幂等；
AC-011-05与AC-015-03分别核对持久化和UI展开/导出。

M4-T03 slice 4 接入已登记对象的 `GET /v1/artifacts/{artifact_id}`：正文按需流式读取，
持有读 pin 至完成或取消；返回摘要 ETag、`Accept-Ranges: bytes`，支持单一 byte Range。
有效局部范围返回 206；无效、多重或越界范围返回 416 和 `Content-Range: bytes */<size>`。
首次读取流式校验完整大小/摘要，同一文件身份缓存校验结果；inode、大小或修改/变更时间变化后重验。
登记不可变对象时保存完整 UTF-8 且无 NUL 的 text/binary 分类。缺登记、缺文件和已回收分别用
404 `ARTIFACT_NOT_FOUND` 的 `details.reason=unknown_id/missing_file/collected` 区分；
摘要/大小不符为 409 `ARTIFACT_INVALID`，权限/IO 失败为 503 `ARTIFACT_UNREADABLE`。
低空间时原地登记的 Attempt 日志仍做完整校验与分类；GC 墓碑仅覆盖相应的 canonical 对象路径，
不使同摘要但位于 Attempt 目录的独立工件不可读。原地登记不清除 canonical 墓碑，成功 put 才能复活该对象。
旧登记缺少分类时，GET 校验正文后尝试补登分类；补登遇到 DB_BUSY/DB_FULL 等写入失败时记录诊断，
仍返回已校验的正文，后续读取可再次尝试补登。

同一单 writer 在启动 reconcile 之后和每小时发起对象回收。派生引用索引覆盖 CR-028 §5 和
应用核对列出的历史根；解析不可靠时保留对象并记录诊断。仅无根、无读 pin/发布 reservation、
已封口且达到 `observability.orphan_grace_seconds` 的对象可在事务内重查后写墓碑，再删除文件；
崩溃后重复执行可完成未清理的墓碑。删除范围仅 `.hoh/objects/sha256/**` 和已知过期 staged 文件，
不删除 events/evidence/acceptance，不轮换 Attempt 原始日志。artifact search 和查询页 cursor 由 M4-T03 slice 5 交付（CR-044）。
根闭包在每轮首批删除事务内刷新一次，路径根共用该轮的内存映射并补入 mark 后新增的登记。
每批最多处理 32 个候选并让出 writer；后续批次若检测到数据库写入，保留余下对象供下一轮重新扫描。
根查询、文档身份核对和引用索引写入均在取得 pin 互斥量之前完成；pin 锁仍从候选复查持有至墓碑提交和文件删除。
mark 之后出现或文件身份变化的 manifest 类根在该首批事务内有界解析（每个不超过 16 MiB 且核对摘要，每轮最多 64 个文档，且本轮所有迟到文档含嵌套引用在读文件前共用 16 MiB 总重读字节预算，LOW9-R-104），
不因单个迟到根把整轮推迟到下一小时；超过文档数或总字节预算上限时，本轮整次清扫延后（清空候选、不写墓碑且不删除任何对象）并记录诊断，等待下一轮完整 mark 扫描恢复。未解析的诊断在一轮内只报告一次；
未登记或损坏的内容寻址对象在每个进程内只完整列出一次，之后的各轮只汇总计数，新出现的仍完整列出；
这一次完整列出在该轮报告送达之后才记入。报告因扫描或清扫失败而未送达时，下一份送达的报告仍完整列出该路径。
无法解析的报告根来自损坏或缺失的报告对象，或 intake 之外写入的事件。intake 先做 schema 校验，
非对象 finding 与未知 schema 版本不会被写成 `report.rejected`。
这样的根使本轮保留该项目的全部未引用对象（含已知过期 staged 文件）并在 host stderr 报告诊断，不把该根当作空引用集
（AC-064-03 解析失败保留诊断；CR-028 §5 引用无法可靠解析时保留并诊断）。报告可解析、或该根被操作员经文档化路径移除之后回收才恢复；
目前没有这样的路径：事件只追加，产品没有删除事件或报告根的代码路径，同一报告以其它内容重放被拒为 KEY_REUSE。
因此这样的根会使该项目之后的每一轮都保留全部未引用对象，直到后续 CR 或任务提供移除路径。

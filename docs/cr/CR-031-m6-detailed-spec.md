# CR-031 · M6 的 6 项需求细化为 detailed，与 M6 实现任务的拆分

ID：CR-031
状态：APPROVED r2（2026-12-17，CTO 依 CR-003 D1；OQ-M6-1 除外，仍待所有者决定；r1 已于 2026-11-21 批准）；尚未应用：应用步骤第 0 步须先有所有者对 OQ-M6-1 的决定，M6-T01 领取时按当时的 main 重新核对后应用并 relock
批准人：r2：CTO 依 CR-003 D1 批准（2026-12-17）。独立的非 Claude 增量审查（Pi）PASS，其 medium CR031R2-R-100 与 low R-101、R-102 由 fix 1 修正并经 lead 核对（审查收敛规则：PASS 轮中的 medium 由 lead 核对，不另开一轮）；审查记录 `reports/reviews/M6-T01-CR-031-r2.md`。OQ-M6-1 由所有者决定，不在 CTO 的批准之内。r1：CTO 依 CR-003 D1 预授权批准（2026-11-22；批准提交 `a583141a` 的日期为 2026-11-21，两个日期都保留）：设计审查第 1 轮（Codex）FAIL、第 2 轮（Grok，修正差异）FAIL、第 3 轮（Codex，修正差异）PASS，第 3 轮的两条 medium 由第 4 稿修正并经 CTO 核对（审查收敛规则，所有者 2026-11-21）；C1 由所有者 2026-11-22 批准。批准不是应用：本 CR 在 M6-T01 领取时（M5-T04 之后）按当时的 main 重新核对后应用并 relock。各 C 项的决定状态只在“CTO 的问题与决定”的表中，取自 CTO 决定记录
日期：2026-11-22（第 4 稿；第 1 稿为 `05b2ef6c`，第 2 稿为 `39386bf0`，第 3 稿为 `ce5260a9`，设计审查第 1–3 轮的处置见“审查记录”）；r2 增量：2026-12-16
基线：拟改受锁文件 `contracts/requirements.json`（REQ-058、059、060、061、065、066 由 outline 细化为 detailed，共 27 条 AC，r1 为 23 条；REQ-018 增加一条决定：`[git]` 配置键）、`contracts/acceptance-scenarios.json`（这 6 项的 27 个场景，r1 为 23 个）、`contracts/protocol.schema.json`（`$defs.ErrorCode` 增加 `WEB_ASSETS_UNAVAILABLE`）、`contracts/openapi.json`（增加 Web 外壳的两条路径 `/` 与 `/assets/{asset}`，`/v1/events` 的说明增加 cursor_ahead 一句，`components.responses.Forbidden` 的说明写明 403 的 `details.reason`）；不在锁内、随 CR 一起改：`contracts/development-tasks.json`（M6 实现任务的拆分）。不新增受锁契约，不新增 SQL 迁移。批准后 `python3 tools/gen_spec_views.py` 重新生成 docs/02 与 docs/18，`python3 tools/baseline.py relock --cr docs/cr/CR-031-m6-detailed-spec.md`；同一提交须把 `WEB_ASSETS_UNAVAILABLE` 加进 Rust 的 `ErrorCode` 枚举（`crates/hoh-core/src/protocol.rs`，protocol_roundtrip 要求与 schema 逐项相等）并运行完整的 `cargo test --workspace --locked`（docs/24 第 5 节）。r2 输入基线：main `841d1cdb2`（锁 revision 44，31 个受锁文件；70 项需求、246 条 AC、51 项 detailed、73 个任务），加上已批准、尚未应用的 CR-030 r2（`prep/M5-T01-spec-r2` 的 `55f7aad8`；本文的 CR-030 r2 都指它）；r1 副本由 `a583141a` 逐字节带入，分支 `prep/M6-T01-spec-r2`。r2 另改的受锁内容见“r2 修订”与“应用时的步骤”

本 CR 是 M6-T01（“细化 M6 需求为 detailed：每项 2–5 条可判定 AC 与场景，写 CR 并 relock 基线”）的 CR，r1 已批准、未应用；**r2 已由 CTO 批准（OQ-M6-1 除外），未应用**。M6-T01 依赖 M5-T04，尚未领取；本 CR 的提交不改任何受锁文件。下文第 3–7 节的片段由应用脚本从本文的 JSON 块直接取出，已在仓库之外的副本上应用并通过 `tools/validate_bundle.py`（r1 的副本另过 bundle 自检；r2 的结果见“验证方式”）。r1 的输入（历史；r2 的输入见上面的“r2 输入基线”）：main `8d9ae599`（基线 revision 22，CR-026 已应用）、已批准未应用的 CR-028（`prep/M4-T01-spec` 的 `dde5109f`），以及仍在设计审查中的 CR-030 第 1 稿（M5，`prep/M5-T01-spec` 的 `6c0fc5b6`）。凡依赖 CR-028 或 CR-030 的地方都列在“对未应用规格的假设”中，M6-T01 领取时逐条重核；行号只作 `8d9ae599` 上的提示，以引文与函数名为锚。

## r2 修订（2026-12-16）

r2 是 r1 之上的增量。它不缩小范围、不降低门禁、不改 CONTRACT，也不改变所有者对 C1 的决定；除本节和各处标有“r2”的位置之外，规范文字与 r1 相同。输入是主会话的刷新清单 `.hoh-dev/m6-planning/cr031-refresh/refresh.md`（下称“刷新”，sha256 `8794b00f…`）与 CTO 裁定 `.hoh-dev/m6-planning/cr031-r2-decisions.md`（下称“裁定”）。每一条先对照 main `841d1cdb2` 或所引的分支核实，再写入；清单与实际不符的写明并跳过或改写。

结果：M6 六项需求 27 条 AC（r1 为 23），新增 AC-058-04、AC-058-05、AC-060-04、AC-060-05，各有同号的 TEST；这四个编号在 main 与 CR-030 r2 中都没有被使用。REQ-058、059、060、065 各 5 条，REQ-061 为 4 条，REQ-066 为 3 条。M6 共 8 个任务（r1 为 6）：1 个 spec、6 个 implement、1 个 verify。另有 CR-030 r2 交给 M6 的两条：AC-056-06 与 AC-057-05，本 CR 只分配归属，不改它们的文字。所以 M6-T04 核对 29 行。应用后的总数：在 main 加 CR-030 r2（280 条 AC、60 项 detailed、80 个任务）之上为 301 条 AC、66 项 detailed、84 个任务；只按 main（246、51、73）计算则为 267、57、77。

| 刷新项 | 改了什么 | CR 位置 | 核实依据 |
|---|---|---|---|
| CR031RF-001 | 依赖转发批准的子句标为 OPEN — owner decision OQ-M6-1：r1 原文保留，旁边写出 lead 建议的写法（PROPOSED, pending owner）；增加待所有者决定的一行 | 所有者表 O1 行；REQ-061 的引言、AC-061-01、-03 与 TEST；AC-060-03；A3-1；OQ-M6-1；应用步骤第 0 步 | `contracts/requirements.json` 的 REQ-008 行为 1；`host/origin.rs` 的 `service_or_proxy`；ADR-038；docs/12 |
| CR031RF-002 | 任务重新分配：新增 M6-T07（设置与多客户端编辑）与 M6-T08（无障碍）；AC-057-05 归 M6-T02，AC-056-06 归 M6-T06；写明“CR-030 r2 M6-T03 → M6-T06”的对应；M6-T04 按两行过滤 REQ-056、057 | 第 7、8 节 | CR-030 r2 的“M5 与 M6 任务对象”引言（允许重排）、M5-T04 的 done_when、docs/08 |
| CR031RF-003 | 双 OS 的 VM 设施复用 M5-T08；vA、vB 身份独立；每个 OS 三次恰好一次的写入；D10；deployment 的共同预算含 TEST-047-03，超出交 CTO 重规划 | 第 1 节“检查”；REQ-066；M6-T02、M6-T03；C31 | CR-030 r2 的 AC-057-05 与 M5-T08；`scripts/product/deployment.sh`；main 的 M6-T03 |
| CR031RF-004 | 最终提交 F 以新的 C' 与新的 V' 验证；scope、全局否决、低空间、收取义务与账本规则 U1–U12 按 CR-030 r2 承接 | 第 2a 节；REQ-065 行为 3、6；AC-065-01、-04 | CR-030 r2 共同约定 7、11；`dc-cr030-unknown.md` |
| CR031RF-005 | 新决定 C28 只取代 C5 的编辑禁令；写出团队与 Prompt 的真实编辑、预览、冲突、checkpoint 与 Web 中的交接；夹具改用非缺省的初始绑定 | C28；REQ-058 行为 4、7–10；REQ-060 行为 6；AC-058-02..05、AC-060-03..05 | docs/03 的“关键流程”与“验收归属”；REQ-018、019、047；缺省 `qa=pi` 使 r1 的“把 qa 改为 pi”不产生变化 |
| CR031RF-006 | 每个显示事实的页面都有启动前手写的期望值，在真实 host 与可见的浏览器上断言，成对处另看 PTY | 第 1、9 节；REQ-058..061 的 AC 与 TEST；AC-066-02 | DC-CTXUSE 第 2、3 部分；IAUD 审计的裁定；`verification/activity_view.rs` |
| CR031RF-007 | 保留 C1 与规范 authority；C25 收窄为传输层的 FORBIDDEN（C29）；增加 `projection.project_id`；实现 listSpecs 与 getCapabilities；显示的字段有类型；路由一一核对 | 第 1、5 节；C29；REQ-059 行为 7；AC-058-01..03、AC-059-05；A4-10 | `host/http.rs` 注册 17 个操作，openapi 声明 19 个；`approval_refused`；RunSnapshot 没有 project_id |
| CR031RF-008 | 有界启动、页错误与 SSE 错误、重连、revision 与 key 的规则对齐 main；真正实现 cursor_ahead；超大单条事件的规则；测试接缝只在测试目标中 | REQ-059 行为 1–6、AC-059-03、-04；REQ-060 行为 3、4；第 1 节“测试替身” | CR-062；`host/http.rs` 的 SSE 入口没有与 H 比较；AC-010-02 |
| CR031RF-009 | 承接九条 Git 教训 L01–L09；登记交付事件；保留候选与 diff 的来源、C26/C27 的生命周期与完整重验 | REQ-065；第 1 节“新事件”；docs/24 复核；M6-T06 | docs/24 2.24、2.25、6.1、6.2、6.7、6.10 与第 5 节三行；`hoh-core/src/kinds.rs`；AC-013-04 |
| CR031RF-010 | 应用步骤按当前的 schema、枚举、API、任务、检查、包与文档重写；r1 的验证结果标为历史 | 应用时的步骤；验证方式；不变的部分 | docs/21；`contracts/baseline-lock.json`（revision 44） |
| 应改 1 | 第一个带 Web 的 vA 写明产出者、版本与可复现的构建记录 | M6-T02 的 done_when；第 7 节“vA 与任务简报” | CR-030 r2 的 AC-057-05；`scripts/product/build.sh` 今天容忍缺少 web/ |
| 应改 2 | 每个任务简报带逐 TEST 的表：输入、夹具版本、可见选择器、原始路径与反例 | 第 7 节“vA 与任务简报” | docs/24 2.16 |
| 应改 3 | 只在交给 M7 的事项中记一行，不是 M6 的义务 | 交给 M7 的事项 | 裁定 Should-change 3 |
| 备注 | C1、C4、C6–C10、C14–C19、C26、C27 不变；沿用严格的双 scope 与双 OS 读法；没有新的发布、付费服务或网络许可；r1 的两个日期都保留 | 文首；不变的部分 | 裁定 Notes；CR-030 r2 的所有者确认项 |
| CR031R2-R-100（fix 1，medium） | OQ-M6-1 的一个问题同时写明两种来源：经 SSH 转发的浏览器与检查自己拉起的本机浏览器；AC-061-01、AC-060-03 各在 OPEN 标记旁加上 PROPOSED, pending owner 的写法；收口清单与影响列加入 M6-T05 与 TEST-060-03，M6-T05 的 done_when 加上与 M6-T03、M6-T08 相同的一句。OQ-M6-1 仍未决定，AC 没有放宽 | REQ-061 的引言、AC-061-01 与 TEST-061-01；AC-060-03 与 TEST-060-03；M6-T05；OQ-M6-1 与表后说明；应用步骤第 0 步 | `host/runner.rs` 给检查的命令设 `HOH_ATTEMPT_ID`；`host/processes.rs` 的 `ATTEMPT_ENV`；`host/origin.rs` 的 `observe`；`host/http.rs` 先判来源再读规格；`gate.rs` 的 `AGENT_KEPT_HOH`；CR-030 r2 把检查的 scope 算作 Attempt 的 cgroup |
| CR031R2-R-101（fix 1，low） | AC-058-03 与 TEST-058-03 的同一组意图由五个增为八个：加入 developer 的职责覆盖、两级 fallback 的次序与一个自定义职位，取值与 AC-060-04 相同，使 AC-060-04 的“与 Web 的同一意图相同”有真实浏览器一侧的断言；AC 与 TEST 的数目不变 | AC-058-03、TEST-058-03；第 8 节 AC-058-03 一行 | 本文 AC-060-04 的 when、then 与 REQ-058 行为 8 |
| CR031R2-R-102（fix 1，low） | “恢复默认”改走 RevisePrompt 之后重新验证 AC-047-02；写明 commands.kind 的 CHECK 需要前向迁移以及旧库升级与备份恢复的证明 | M6-T07 的 done_when | `crates/hoh-client/src/tui/settings.rs` 的 `restore`；REQ-047 的 AC-047-02（TEST-047-02，tui-pty）；`contracts/sql/001_initial.sql` 的 commands 表 |

**作者另外发现的四处（不在刷新清单中）。**

1. 端口：host 只在配置端口等于缺省值 8787 且被占用时才换空闲端口，其他端口被占用即启动失败（`crates/hoh-app/src/host/mod.rs` 的 bind）。r1 的 REQ-061 行为 4、C21 与 AC-059-05 (c) 写成一律换端口；前两处与 AC 已更正或注明。
2. 读接口：openapi 的 19 个操作中没有一个提供有效配置、Prompt 各层或合成预览，r1 的 Settings 页没有数据来源。C28 写明由 M6-T02 与 M6-T07 增加只读操作，不是第二个写接口；请审查者核对这一处是否越出裁定。
3. 对象读取：检查驱动从 `source_path` 的末段取摘要、经对象库读取，不是 r1 所写的 `project.join(source_path)`；第 2 节第 6 条已更正，C26 的结论不变。
4. 名称：本 CR 没有题为“CTO 决定与剩余问题”的节（那是 CR-030 的节名）；新决定与 OQ-M6-1 写在对应的“CTO 的问题与决定”一节。

**与刷新不同的写法。** L04（合入重测试前实测 CI 耗时）与 L05（长分支按切片边界跑目标矩阵）主要约束开发过程：本稿把它们写进 M6-T02 与 M6-T06 的 done_when，产品的 TEST-065-03 只断言“缺少要求的平台不算通过”，没有按刷新把矩阵的触发时机也写成产品行为。刷新 §2.3 与 §5 的逐号清单压缩为“main 上其他 CR 的约束”与第 10 节两张表，只留对 M6 有约束的条目。

## 背景

M6 的 6 项需求（REQ-058、059、060、061、065、066）都是 `spec_maturity=outline`、`required`、`release_targets=[v1]`、P1：每项只有 summary 与一条占位 AC（例如 AC-058-01 的 then 照抄 summary，TEST-065-01 的 fixture 为“待该里程碑 spec 任务细化”），没有 behavior、failure_modes、decisions、doc_refs。CONTRACT 第 17 条要求 outline 在实现前细化为 detailed，不得删范围、降门槛。M6-T01 的 done_when 另要求按每个实现任务至多 2 项需求、8 条 AC 拆分本里程碑的实现任务，每条 AC 只分给依赖闭包已提供其所需能力的任务（CR3R-02），verify 任务在最后。

`8d9ae599` 上与 M6 相关的现状（逐项核对过）：

- `hoh web` 只解析参数，执行时以 3 退出并打印 NOT_IMPLEMENTED（`crates/hoh-client/src/lib.rs` 的 `Invocation::Web` 分支）；`hoh web --help` 已写“启动或连接本项目的 host，并给出本机 Web 界面的地址”。
- host 已在 `127.0.0.1:<port>`（缺省 8787，被占用时取空闲端口并写进 host.json）与 `.hoh/host.sock` 上提供同一组路由；TCP 上每个请求的 Host 必须恰为 `127.0.0.1:<port>`、Origin 缺省或为 `http://127.0.0.1:<port>`，除 `/healthz` 外都要 `X-HoH-Token`（`crates/hoh-app/src/host/http.rs` 的 `check_request`）。`[web] host` 只接受 loopback 地址，`0.0.0.0` 被配置加载器拒绝（`crates/hoh-core/src/config/tests.rs`）。
- host 每次启动都生成新的 token（`crates/hoh-app/src/host/mod.rs` 的 `token()`：32 个随机字节的十六进制，写进 host.json），旧 token 在新 host 上一律 403；CLI 与 TUI 重读 host.json 取得新 token，浏览器页面读不到 host.json（第 1 稿审查 CR31D-01）。`check_request` 对 Host、Origin、请求目标的 authority 与 token 的拒绝都返回同一个 `FORBIDDEN`、没有 `details`（`http.rs` 的 `forbidden`），客户端无法从响应区分换 token 与地址被拒（设计审查第 2 轮 CR31D-53）。`/healthz` 不要 token，只返回 `{status}`。
- openapi 的 `localToken` 规定：`hoh web` 用 URL 片段中的 token 打开浏览器，页面只把它留在内存中；SSE 也用该头。`/v1/events` 的 409 与 410（`CURSOR_EXPIRED` 带顶层 `snapshot_watermark`）已声明；ADR-016 决定 7 写明 M2 不清理事件，所以 410 不会出现；`after` 大于当前水位的游标今天被接受，之后 seq 不超过它的新事件会被跳过。
- 写命令都带 `expected_revision`，不符为 409 `STALE_REVISION`（Run 与团队两种实体），幂等重放与 `KEY_REUSE` 已有（ADR-016 决定 4、6）；CLI 在 `STALE_REVISION` 时重读重提（`hoh-client/src/client.rs` 的 `fresh`，ADR-031 决定 9）。
- 产品没有任何分支、push、PR 的代码；候选从工作树的 `HEAD` 冻结（`crates/hoh-app/src/verify/freeze.rs`）：冻结驱动以调用方给的状态目录判定 HoH 自己的文件（environment 须是跟踪文件或该状态目录中的普通文件，路径不得含 `..`），并把对象写到该状态目录的父目录（`state.parent()`），`candidates.source_path` 是清单导出的对象路径（ADR-027 决定 4），检查驱动以 `project.join(source_path)` 读它（`check.rs` 的 `run_with`）；产品的环境描述是项目的 `.hoh/environment.json`（`verify/environment.rs`）。验证在项目树之外的运行目录中进行：`git clone --shared` 项目后 detach 到候选的 commit，写回冻结的环境文件，再做完整的前核对（`verify/rundir.rs`，ADR-028 决定 6）。`[delivery]` 表已被 HCP 消息投递占用（`max_delivery_attempts`），所以本 CR 的 Git 配置放在新的 `[git]` 表中。
- build 检查在有 `web/package.json` 时执行 `npm ci` 与构建，否则只打印提示（`scripts/product/build.sh`，注释写明 M6-T02 须把缺少 web/ 改为失败）；`bundle.sh` 已在 `web/dist` 存在时把它打进 `hoh/web`。web-e2e 检查的 argv 是 `not-implemented.sh web-e2e M6-T02`，归属 M6-T02。
- deployment 检查在私有 `systemd --user` 管理器与临时 HOME 中跑 TEST-005-06，没有全新 VM；`scripts/dev/test-infra.sh` 已装 qemu/KVM、cloud-image-utils 与 Playwright 的系统依赖（`.hoh-dev/test-infra.json`：`playwright_install_deps` 1.64.1、`kvm_group_configured`）。
- 本 VM 为 Ubuntu 26.04.1，`kernel.apparmor_restrict_unprivileged_userns = 1`：`unshare -rn` 以 “write failed /proc/self/uid_map: Operation not permitted” 失败，无特权的网络命名空间不可用（C11 的依据）。

以上是 r1 写作时 `8d9ae599` 的现状，保留为历史。r2 在 `841d1cdb2` 上重核，仍然成立的有：`hoh web` 是占位实现；host 恒绑 127.0.0.1 且每次启动换 token；`check_request` 的拒绝没有 `details`；没有分支、push、PR 的代码；build.sh 与 bundle.sh 容忍缺少 web/。有变化或须补充的有：

- openapi 已有 19 个操作（CR-028、CR-044、CR-046、CR-062、CR-063 之后），host 注册了 17 个，缺 listSpecs 与 getCapabilities。
- getRun 的 projection 除 `ui`、`progress` 外还返回 `status` 与 `activity`，schema 只给前两项写了类型，响应中没有 project_id。
- deployment 检查除 TEST-005-06 外已要求 TEST-047-03；它的 v2 是带改动的构建，不是冻结的 vB。安装器不复制 `hoh/manifest.json`。
- 迁移已到 006，另有 007 在 CR-064 的分支上；新的迁移编号以应用时的 main 为准。
- 事件种类由 `hoh-core/src/kinds.rs` 的登记表管理，每个产生的种类必须登记层级。
- 批准之外的 403：`SPEC_APPROVAL_NOT_USER` 由来源判定产生，带自己的 reason，不是 FORBIDDEN。

## 所有者已定的事项与约束（照录，不再讨论）

| 来源 | 决定 | 本 CR 中的落点 |
|---|---|---|
| CONTRACT 第 2、3 条 | Web 用 TypeScript/React，由 Axum host 服务；Shell 面只有 `hoh`、`hoh -p`、`attach`、`web`、`doctor` | REQ-058 行为 1、5；不增加子命令 |
| CONTRACT 第 13 条 | TUI/Web 是客户端，关闭客户端不停止已接受的工作 | REQ-058 行为 3 与 AC-058-01；REQ-060 行为 1 |
| CONTRACT 第 15 条 | 首发支持 Ubuntu 24.04/26.04 x86_64 VM，其他平台不得无测试宣称支持 | REQ-066 行为 5 与 AC-066-01 |
| docs/11、docs/03 | 默认监听 127.0.0.1，远程经 SSH 端口转发，不加多租户网关；每个 API 请求带 host 的本地 token 并校验 Host/Origin | REQ-061 行为 4；REQ-058 行为 2（外壳见 C1） |
| 所有者 O1（CR-026） | 只有用户批准规格；对端无法确认即拒绝 | Web 的批准走 CR-026 的同一批准应用点；AC-061-03 经 SSH 转发的批准来源为 user（r1 原文；r2：OPEN — owner decision OQ-M6-1。main 的 REQ-008 把转发来的批准判为非用户；PROPOSED, pending owner 的写法见 AC-061-03，它不满足这一句） |
| 所有者，“已推送分支只追加提交”（docs/24 第 5 节） | 不改写已发布的历史，不 force push | REQ-065 行为 4、7 与 AC-065-02、-05 |
| CR-024 | Commander 只读，不写工作区 | 交付由 Runtime 执行，不经 Commander；CI 失败只唤醒 Commander |
| CR-028 D1（已批准） | 读模型绑定 watermark H；SSE 的 409/410 形状保留；v1 不删除事件，SSE 的 410 在产品中不可达；分页游标的 generation 失效为可达的 410；超过已提交水位的分页游标按无效处理 | REQ-059 行为 4、5 与 AC-059-03；C3 |
| 所有者的保守缺省（O1–O6 的同一取向） | 对外、不可逆的动作要用户显式选择 | REQ-065：缺省本地交付，HoH 不合并 PR（C6、C7） |

## 决定

### 1. 共同约定（6 项共用）

- **同一 Engine**：Web 是 host 的又一个客户端，与 TUI 同一 CommandService（docs/03）。页面只经 `/v1` 读写，不读 SQLite、不读项目文件、不持有租约；`hoh web` 不启动第二个 host 或第二个循环。读模型完全沿用 CR-028 的约定：快照 H、按需分页、SSE `after=H`、块以 `block_id` 为身份、客户端缓存上限（1000 个块描述、4 MiB 正文、2 个在途页），本 CR 不另建 Web 专用的读接口（r2：Settings 的有效配置与 Prompt 各层没有现成的读接口，由 C28 所列的只读操作补上，TUI 与 Web 共用）。
- **外壳与 token（C1，所有者已于 2026-11-22 批准）**：`GET /` 与 `GET /assets/{asset}` 提供构建产物，不要 token、仍校验 Host/Origin；每个 `/v1` 请求（含 SSE）都要 token；token 只在 URL 片段与页面内存中，从不进入请求行、host 日志或 Referer。docs/03 第 51 行的“每个请求都要携带……token”（r2：现为第 53 行）在 M6-T01 应用本 CR 时改写为“每个 API 请求”，并写明外壳不含项目数据。
- **规范地址（C22）**：`[web] host` 的取值 v（加载器只接受 `localhost` 与 loopback IP，REQ-018）决定绑定地址、规范 authority 与打印的地址：IPv4 loopback 字面量绑定该地址，authority 为 `<v>:<port>`；`::1` 只绑定 IPv6 的 `::1`，authority 为 `[::1]:<port>`；`localhost` 绑定 `127.0.0.1`（固定映射，不经解析器或 hosts 文件），authority 为 `localhost:<port>`。缺省 v=127.0.0.1。Host 必须逐字节等于规范 authority，Origin 缺省或等于 `http://<规范 authority>`；其他任何 authority（包括同一机器的其他 loopback 写法）都 403。端口（r2 更正）：等于缺省值 8787 且被占用时取空闲端口，其他配置值被占用时启动失败；authority 与打印的地址都用实际监听的端口。`hoh web` 打印 `http://<规范 authority>/#token=<token>`。
- **403 的原因（C25，r2 由 C29 收窄）**：只对 code 为 `FORBIDDEN` 的传输层拒绝成立；批准因来源被拒的 403 `SPEC_APPROVAL_NOT_USER` 另有自己的 reason（marker、ancestor_marker、attempt_cgroup、origin_unknown），不属此条，也不触发重新授权。TCP 与 socket 上的每个 `FORBIDDEN` 都带稳定的 `details.reason`：`bad_token`（`X-HoH-Token` 缺失或不等于本 host 的 token）或 `bad_authority`（Host、Origin、请求目标的 authority 不符，Origin 多于一个，socket 上带 Origin 或 authority）；同一请求两者都不符时先判 authority，报 `bad_authority`（与今天 `check_request` 的顺序相同）。code 仍为 `FORBIDDEN`，message 不变，不新增 ErrorCode；这是给 openapi 已有的 403 响应补齐机器可读的字段（CR-003 D1 第 1 条），写进 `components.responses.Forbidden` 的说明（第 5 节）。页面只凭 `details.reason` 区分：`bad_token` 才可能进入重新授权，`bad_authority` 只提示用规范地址或相同端口转发打开，不改变已持有的 token。
- **重新授权（C21）**：host 每次启动换 token，页面持有的 token 在 host 重启后失效。此前有效的 token 被 `/v1` 以 403 且 `details.reason=bad_token` 拒绝时，页面进入“需要重新授权”状态（不清除投影与草稿，不重试该 token），提示运行 `hoh web` 并在新标签页打开它打印的地址；新页面读出片段 token、以它请求 getRun 成功后，经同源的 `BroadcastChannel("hoh-auth")` 发出 `{project_id, token}`；同源的旧页面收到后先核对消息中的 `project_id` 与自己的相同，再以该 token 请求自己的 Run 的 getRun，成功且返回的 `project_id` 相同才采用（否则不采用、不显示其数据），然后以 `Last-Event-ID` 续接 SSE（随后可能进入 409 cursor_ahead 的快照重同步）。`BroadcastChannel` 只在同一浏览器的同源文档之间传递，token 不写入任何存储、不发给 host 以外的地方。host 换了端口（配置端口为缺省值 8787 且被占用，现有规则取空闲端口）时新地址与旧页面不同源，旧页面收不到授权：它保持“需要重新授权/不可达”并提供“复制草稿”，草稿只在用户操作时进入剪贴板。
- **Web 资产的位置（C2）**：发布包与安装版本目录中的 `web/`，与二进制并列（`hoh/bin/hoh` 与 `hoh/web/`）；host 由自身可执行文件的位置找到它，不加环境变量入口。`web/manifest.json` 记录版本、commit 与每个文件的 sha256 与 Content-Type，host 在第一次提供外壳前核对，并按记录的 Content-Type 提供资产（CR31D-06）。
- **检查**：AC 只用 v1 档已有、且由 M6 实现任务的祖先或其自身交付的检查：web-e2e（M6-T02 交付）、integration（M0-T03）、recovery（M2-T05）、deployment（M2-T14）。web-e2e 在 run_check 下同时运行 web/ 的单元测试与 Playwright 场景；deployment 增加全新 VM 场景（M6-T03），argv 不变。r2：AC-060-04 另用 tui-pty（M1-T08）。全新 VM、镜像、VM 内浏览器、PTY 与 service 驱动都用 M5-T08 的设施，不另建；deployment 的预算含 TEST-005-06、TEST-047-03、M5 的用例与 M6 的四个 TEST，合计不超过 3000 s 工作加 600 s 收尾，web-e2e 单独实测，超出交 CTO 重规划（C31）。每条声明的子句有一个在它为假时失败的断言，漏掉一个必需子例或矩阵格，该 TEST 写 FAIL 行并非零退出（CR-030 r2 共同约定 10）。没有 AC 用 adapter-live、plugin-live、soak。
- **测试替身与模式**：FakeAgent、假 gh、本地 bare remote、debug 构建的接缝与标明 stub 的拦截都只在 product 检查中使用，结果记为 product，从不记为 live（docs/09）。host 的 debug 接缝只在 debug 构建中存在（`release_seams.sh` 核对）；页面的测试接缝只在 web/ 的 e2e 构建（`vite build --mode e2e`，输出到与 `web/dist` 不同的目录）中存在，web-e2e 核对发布用的 `web/dist` 不含接缝的标识（C24）。r2：HostHooks 等注入故障的实现只在测试目标中（REQ-036 的既有决定），由测试进程内的 host 承载，真实的外部浏览器连接它；`release_seams.sh` 的清单加入本里程碑的每个接缝，并以带接缝的对照构建证明它会失败。
- **新事件**（`$defs.Event.kind` 是开放字符串，不需 CR；AC 中出现的为定名。r2：wire 上的开放不免除登记，每个产生的种类都写进 `hoh-core/src/kinds.rs` 的登记表并给出层级，AC-013-04；Prompt 修订的事件同样如此）：`run.work_branch`、`delivery.completed`；另有交付过程的 `delivery.*` 事件，名称由 M6-T06 的 ADR 定。新的 Run 级问题原因：`work_branch_moved`、`delivery_conflict`、`delivery_pr_closed`、`delivery_merge_unverified`。`candidate.frozen` 的载荷增加 `branch` 与 `source`（`work_branch` 或 `merged`，第 2 节第 6 条），`source=merged` 时另有 `pr_url`、`pr_head` 与 `checkout`（核验 checkout 的绝对路径，只供审计与清理核对）；候选清单（`contracts/candidate.schema.json`，`additionalProperties: false`）、`candidates` 表与 `candidates.source_path` 的含义（导出的对象路径，ADR-027 决定 4）都不变。
- **可配置性**：新增 `[git]` 表三个键（第 4 节）；它们进入 `config/hoh.example.toml` 的时间是加载器接受它们的同一提交（CR26D-103 的规则），本 CR 不改 example。
- **独立期望值（r2，RF-006）**：每个显示 Run 事实的页面，都与启动 host 之前写好的期望表比较。期望值由人手从公开的输入、夹具的改动、源文件与外部时钟推出，不调用产品的代码，也不取自 API 响应。断言的对象是真实 host 上可见浏览器中排版之后的文字与可访问名称；有 TUI 对应处另看真实 PTY。每一层先各自与期望值比较，再相互比较。隐藏节点、只看 data 属性、整屏子串、截图、API 回显，以及两个同样错误的客户端一致，都不算证据。具体的页面表、数值与反例在第 9 节。先例是 DC-CTXUSE 第 2、3 部分与 IAUD 独立审计。
- **写入口（r2，C28）**：团队与 Prompt 的修改都经 `POST /v1/commands` 的类型化命令，没有第二个写接口；合成预览与差异是只读操作，不写命令、事件或文件。

### 2. 交付模型（REQ-065 的设计依据）

**要解决的**：REQ-065 要求“分支候选、PR/CI 可选、merge 后重新绑定最终 SHA、无 remote 本地 release 可验收”，同时守住单写者与单一工作树（写者在用户的工作树中工作，REQ-028 的脏文件规则以此为前提）、冻结候选（REQ-052）、effect ledger 与 kill -9 恢复（REQ-041）、不改写已发布历史（所有者）。

**取舍**：

1. **工作分支而不是每 Run 一个 worktree**：每个 Run 一个 `git worktree` 会把写者搬出用户的工作树，改变 M2/M3 已验收的写入位置与 REQ-028 的脏文件判定，超出细化的范围。改为：Run 在第一次写入时 HEAD 所在的分支上工作（HoH 不切换用户的分支）；只有 HEAD 游离，或 PR 交付而当前分支就是目标分支时，才新建 `hoh/run-<id>`。之后 HEAD 不在工作分支上就不派发写 Attempt 并提问，而不是由 HoH 切回去（C10）。
2. **本地交付为缺省**：release 绑定通过发布验证的候选；不触网。这就是“无 remote 本地 release 可验收”（C6）。
3. **PR 交付经 gh**：推送与建 PR 是 Runtime 的外部效果（不经 Agent），每步一条 effect；建 PR 前按 run 标记查找（docs/07 §5）。HoH 不合并 PR（C7）：合并对外且不可逆，由用户或仓库规则完成；HoH 观察合并，在目标分支的最终提交上重新冻结并完整验证（C18），这就是“merge 后重新绑定最终 SHA”。等待 CI 与合并时 Run 为 WAITING_EXTERNAL（已有状态，不改 Run 的迁移表与 AC-036-01）。
4. **目标分支前移用 merge**：rebase 会改写已推送的提交；merge 产生新提交、推送不需 force（C8）。
5. **载体**：交付的外部操作记在一个由 Runtime 执行、`attempts.agent` 为空的交付 Attempt 上（001 的 `attempts.agent` 可空，`effects.attempt_id` 必填），其 Task 为 `kind='work'`、由 Runtime 建立、不进 Agent 派发。具体形状由 M6-T06 的 ADR 定；若实现证明必须给 `tasks.kind` 增加取值，那需要新的迁移，须另写 CR（M4 的 CR-028 已预定 003），不在本 CR 中预设（C19）。
6. **两类候选（C23；取得、冻结与清理的机制见 C26）**：*工作分支候选*由写者在用户工作树中提交后冻结，commit 是工作分支的头，按 REQ-052 的规则从用户工作树冻结（未提交或未跟踪的文件即拒绝）；本地交付与 PR 头的验证都用它。*最终交付候选*只在 PR 交付且观察到合并后出现，commit 是目标分支上的最终提交 F，而用户工作树的 HEAD 仍在工作分支（merge、squash、rebase 三种合并后都可能仍是 H1）：Runtime (a) 以 `git fetch --no-tags --no-write-fetch-head --refmap= <remote> +refs/heads/<目标分支>:refs/hoh/delivery/<run_id>/base` 取得目标分支：只写 `refs/hoh/` 下 HoH 自己的这一个引用；`--no-tags` 使远端标签不被自动跟随写入 `refs/tags/`（CR31D-51），`--refmap=`（空）使 git 不按 `remote.<name>.fetch` 顺带更新 `refs/remotes/`（不加它时以 remote 名取得会顺带移动 `refs/remotes/<remote>/<目标分支>`，第 3 稿的实测见“验证方式”），`--no-write-fetch-head` 使 `.git/FETCH_HEAD` 不变；用户的分支、`refs/remotes/`、`refs/tags/`、HEAD、index 与工作树都不变。(b) 核对 F：`gh pr view` 报告 state=MERGED 与 mergeCommit=F，F 存在于取得的对象中且是取得的目标分支头的祖先或其本身，PR 的 baseRefName 等于 run.work_branch 当前记录的目标分支。第一次不符时不冻结、不提问，等待一个轮询间隔（30 s，第 3 条的起始间隔）后重做一次 (a) 与 (b)（合并刚发生时 forge 与目标分支可能短暂不一致，CR31D-54）；仍不符则 Run 以 NEED_DECISION 提问（delivery_merge_unverified），问题列出每个不符项（字段、forge 报告的值、本地核对的值）与三个选项：*再次取得并核对*（重做一次 (a) 与 (b)，通过即继续 (c)，仍不符再提同一问题）、*改为本地交付*（不再观察这个 PR，按第 2 条以已通过发布验证的 PR 头候选完成本地交付：releases 绑定它，`delivery.completed{mode: "local", branch: 工作分支, commit: H1, candidate_id}`）、*取消*（Run 取消，不绑定 release）。(c) 建立 F 的核验 checkout V：位置与验证者的运行目录同根、在项目树之外（ADR-028 决定 6）：`<运行目录的根>/<project_id>/delivery-<run_id>-<F 的前 12 个十六进制字符>/`，先把这个确切路径登记为交付 Attempt 的资源再创建。*V 不被运行目录清扫器删除（C27，CR31D-100）*：今天的清扫器（`host/verifying.rs` 的 `remove_unused`，host 启动时与 runner 的每个 tick 调用）只保留由存活 Attempt 的 id 经 `rundir::dir_of` 算出的目录，其余逐项交给 `rundir::remove`，后者只跳过在途检查持有的路径（`verify/check.rs` 的 `hold_checkout`），所以 V 必须显式进入保留：(c1) 登记在 `git clone` 之前提交，同时在 `rundir::remove` 查询的同一在途登记中取得 V 的进程内持有；(c2) 清扫器的保留集合除存活 Attempt 的运行目录外，还加入存活的交付 Attempt 登记而尚未注销的每个 V；(c3) `rundir::remove` 照旧在列出目录之后、删除每一项之前核对进程内持有，所以 tick 先读出存活 Attempt 与登记、之后 V 才建成的交错中，V 要么不在该 tick 的目录列表中，要么已被持有而被跳过；(c4) 持有与登记一直保留到冻结返回、V 上的全部文件操作（clone、checkout、environment 的复制、冻结对 V 的读取）结束、并由交付按确切路径删除 V 之后，才注销登记、释放持有。创建与运行目录相同：`git clone --shared --no-checkout` 项目（不复制对象、不写项目的仓库），`git checkout --detach F`，建立 V 的 `.hoh/`（被 git 忽略），把项目当前的 `.hoh/environment.json`（先按 `verify/environment.rs` 确保它是本环境的描述）逐字节复制到 V 的 `.hoh/environment.json`。任何写者与 Agent 都不在 V 中运行。(d) 冻结：以 V 为 checkout、V 的 `.hoh/` 为 HoH 的状态目录调用同一个冻结驱动，所以 REQ-052 的清洁规则、状态守卫与 environment 规则（`.hoh/environment.json` 是该状态目录中的普通文件）照常成立；对象库的根显式传入，为项目（M6-T06 给冻结驱动增加这个参数，现有调用方传 `state.parent()`，行为不变），所以清单导出、spec、environment、test plan 与 release policy 的对象都写进项目的 `.hoh/objects/`，`candidates.source_path` 仍是导出的对象路径（ADR-027 决定 4），检查驱动照旧从它的末段取摘要、经项目的对象库读它（`verify/check.rs`、`verify/rundir.rs` 的 `objects::get`；r2 更正，r1 写作以 `project.join(source_path)` 读）。清单为 commit=F、tree 为 F 的 tree、environment 的路径 `.hoh/environment.json` 与摘要同项目的环境描述；candidate.frozen 载荷为 `{branch: 目标分支, source: "merged", pr_url, pr_head, checkout: V}`，与原有字段（commit、tree、spec 与 CR-060 的 diff 来源）并存，不取代它们。(e) 冻结返回（冻结或被拒）后立即按登记的确切路径删除 V（交付自己删除，不经 `rundir::remove` 的持有判断），之后才注销登记、释放持有（c4）；V 只含 git 的检出与 `.hoh/` 下的两个文件，对象目录中只有指向项目的 alternates（实测见“验证方式”），HoH 的对象都在项目的 `.hoh/objects/` 中，所以删除 V 不会删掉候选的导出或任何冻结的输入。(f) 在 C' 上运行完整的发布验证（C18），与任何候选相同：验证者在各自的运行目录中从项目的对象与 F 检出（`verify/rundir.rs`），不使用 V；`refs/hoh/delivery/<run_id>/base` 使 F 在验证期间可达，release 绑定或 Run 结束后才以 `git update-ref -d` 删除 `refs/hoh/delivery/<run_id>/` 下的引用。V 存在期间 host 被 kill -9：重启后进程内持有为空而登记仍在，交付 Attempt 仍存活时清扫器按登记保留 V（c2），交付的恢复按登记的确切路径删除遗留的 V（不按名称模式查找）并注销登记，再从 (a) 重做；交付 Attempt 已结束时（例如 Run 被取消），它的结束处理同样按登记删除 V 并注销，没有存活登记也没有持有的残留目录才由清扫器与其他不再使用的运行目录一样删除；同一内容在同一 Run 中再冻结得到同一个候选（REQ-052 决定 1），不会产生第二个。最终交付候选验证失败时写 Issue（绑定该候选）并唤醒 Commander，Run 不 COMPLETED；修复仍在工作分支上按第 4 条 merge 目标分支后进行，产生新的 PR。

**未采用**：HoH 自动合并 PR（对外、不可逆，且会替用户改目标分支）；在本地自动把工作分支合并进 base（改用户的分支）；rebase 加 `--force-with-lease`（违反所有者规则）；不经 gh、自己实现 GitHub REST 客户端与认证（要处理凭证，超出“不读写凭证”）；合并后把用户工作树切到 F 再冻结（改用户的 HEAD 与工作树，且与写者所在的工作分支冲突）；把核验 checkout 的路径写进 `candidates.source_path`（第 2 稿的写法：违反 ADR-027 决定 4，检查驱动读不到导出，CR31D-50）；以 `git worktree add` 在项目的 `.hoh/` 下建立核验 checkout（写项目仓库的 worktree 管理数据；项目的 `.hoh/` 是它的父目录，冻结驱动的 environment 规则拒绝 `..`；若把状态目录放进它，对象随它一起被删除）；把 PR 头候选的证据转给 F（docs/07 §7）。

### 2a. 发布证据的承接（r2，RF-004）

r1 只写了“冻结新候选并完整验证”。CR-030 r2 的共同约定 7、11 与 DC-CR030-UNKNOWN（U1–U12）规定了发布证据怎样成立，M5-T02 与 M5-T07 交付实现；M6 只使用这些接口，不另写一套账本、读取者或门禁。适用于本地交付、PR 头的验证、最终提交 F、改为本地交付（AC-065-04 的 U2 情形）、Web 的 Quality 页与 M6-T04。

**记号。** C 是候选；V 是持久的 `release_validation_id`；第 2 节第 6 条与 C26、C27 中名为 V 的核验 checkout 在本节写作“核验 checkout”，两者无关：删除核验 checkout 不影响账本、发布证据与导出的对象。AC-065-04 的 U1、U2 是 mergeCommit 不符的两种情形，与下面的账本规则 U1–U12 无关。

- **scope 与生产者。** 每次交付引用 M5-T07 的一个持久发布义务，它以 CAS 绑定 run、spec、C、environment、test plan、profile、两个独立只读 Attempt 与送达确认集。`HOH_EVIDENCE_SCOPE` 与 `execution.json` 的 `evidence_scope` 由持久生产者决定，只有 `incremental`（旧记录的缺省）与 `release:<V>` 两种，冻结的 argv 不变。发布判定只读一个 `rel(C,V)`；增量的通过、另一个 V 的通过都不能补上缺项，另一个 V 的普通失败也不污染它；不移动、不复制、不改名、不拼接。归属不明、不一致或缺失即拒绝，不从目录或任务轮次猜测。
- **判定与提交。** Candidate Gate 与发布验证是两件事，发布验证不开增量轮次。其他 required 检查与两份独立报告入库之后，最后运行该 V 的 traceability；它读的成员清单（路径、记录 id、摘要、scope 与清单 hash）随 verdict 保存。提交时再以 CAS 核对身份、成员、账本、产物与 Issue 快照，含被取消 Task 的 critical/high Issue 与同事务的 `settle_all`；清单变了就重新验证。普通的发布失败只使该 V 失败并登记 Issue，不改增量行、源 Task 与候选状态，旧 V 与 Issue 都保留；返工产生新候选。
- **全局否决。** 任何 scope 的完整性 INVALID 在入库的同一事务否决 C，已是 ACCEPTED 的也一样，之后的通过与换 V 都不解除；只有新提交的新候选经完整的 Candidate Gate 才能继续。
- **低空间与未了结的收取。** 窗口内本来的 PASS 或合规 DEGRADED 为无结论的 LOW_SPACE，空间恢复后重跑可以补上；明确的 FAIL 与 INVALID 不受窗口影响，FAIL 之后的 PASS 是 FLAKY。发布记录缺 `disk_space` 不能满足门禁；阈值越界或与启动行不符为 RECORD_INVALID，只拒绝该记录。收取义务未了结（含 `seal_deferred`）时，发布不提交，该检查也不重跑。
- **合并之后（AC-056-06 与 REQ-065）。** 对 F 冻结新的 C' 并建立新的 V'，重新执行全部 required 发布检查；releases 行、发布 manifest 与 run.result 在同一事务中关联到同一个 candidate_id。PR 头的证据与它的 V 保留为历史，逐字节不变。

| 账本规则（DC-CR030-UNKNOWN；CR-030 r2 共同约定 11） | M6 怎样承接 | 必须能看到的失败 |
|---|---|---|
| U1 有启动事实而没有留下结果，即 RESULT_UNKNOWN | 以 C 的交付在任何 V 下都阻断；Quality 页与“仍在收取”分开显示 | 之后的 PASS 或腾出空间解除了阻断 |
| U2 只有“执行单元仍在运行”的正面证据才允许同一 V 重跑 | T06 的重启恢复只调用产品的对账，不自行判断 | 只剩子进程、unit 不在或身份不符时仍重跑 |
| U3 结束标记不给予任何资格 | 交付、页面与报告都不读它 | 过期的“运行中”标记换来重跑 |
| U4 每个候选一本账本，两道门禁读整本 | 核验 checkout 与 VM 内的检查都写同一个项目根的账本；发布清单带 `ledger` 的路径与 head | 只列 PASS 的清单被接受 |
| U5 恢复原结果的出口未启用 | 不提供该入口，`recovered` 行不被承认 | 以它满足了检查 |
| U6 七类故障由 M5 举证 | 合并路径另加一例：F 的 build 丢失结果，之后的 PASS 不能发布 | F 被发布 |
| U7 门槛与 M5 的 AC 不变 | 已证实的中断既不满足也不阻断检查 | 中断被记为通过 |
| U8 账本按字节只追加 | 恢复、清理与备份都不截短、不改写 | 残缺的末行被去掉后继续 |
| U9 写不下中断事实时等待再次对账 | 等待期间显示“等待对账”，不显示失败或通过 | 提前下了定论 |
| U10 不区分哪个驱动丢了结果 | `tools/run_check.py` 丢失的结果同样阻断产品的发布 | 产品的 PASS 盖过它 |
| U11 账本字节与所绑定的记录决定判定 | 页面显示的判定来自 host 投影，不来自驱动的退出码 | `ledger_unconfirmed` 被当成结论 |
| U12 每种断链形状都拒绝追加 | 显示 `ledger_broken`，出口是新候选 | 中间行损坏后仍启动了命令 |

### 3. 新增的原因码（`contracts/protocol.schema.json`，CR-003 D1 第 1 条）

| 码 | 位置 | 含义 |
|---|---|---|
| WEB_ASSETS_UNAVAILABLE | ErrorCode（503） | Web 外壳不可提供：`web/manifest.json` 缺失（details.reason=missing）、版本或 commit 与二进制不同（mismatch）、文件摘要不符（corrupt）；`/v1` 不受影响（REQ-058、REQ-066） |

SSE 的 cursor_ahead 沿用已有的 409 `CONFLICT`（openapi Error 的通用码），只加 `details`，不加新码（C3）。

r2：RevisePrompt（C28）的拒绝沿用已有的码，不增加 ErrorCode：基准过期为 409 `STALE_REVISION`，`current_revision` 为该职位该层当前的修订号，`details` 含当前摘要；内容不合法沿用 `PROMPT_TOO_LONG`、`PROMPT_VARIABLE_MISSING`；命令形状不合法为 400。main 的枚举现有 29 个值，`WEB_ASSETS_UNAVAILABLE` 仍不重名。

### 4. REQ-018 的配置键表

REQ-018 的 decisions 末尾增加一条（行为与 AC 不变）：

```json
"（CR-031）[git] 表：delivery（\"local\" 或 \"pr\"，缺省 \"local\"）、remote（remote 名，缺省 \"origin\"）、base（可选，PR 的目标分支名；缺省为 Run 第一个写 Attempt 准备时 HEAD 所在的分支）；其他值与未知键使配置被拒；它与 [delivery]（HCP 消息投递）无关（REQ-065）；example 中的缺省值与加载器的支持在同一提交加入（M6-T06）。"
```

### 5. `contracts/openapi.json` 的补充

在 `paths` 中增加下面两条（Web 外壳，`security: []`；`/assets/{asset}` 的 Content-Type 按 manifest 记录的类型，CR31D-06），在 `/v1/events` 的 `get.description` 末尾追加一句，并把 `components.responses.Forbidden` 整体换为本节最后的对象（只改说明，写明 `details.reason`，C25）；其余不变。CR-028 应用时也会改 openapi（新路由与命名 schema）：两者改的是不同的路径，M6-T01 应用时在 CR-028 之后的文件上增加这两条并核对没有同名路径。

```json
{
  "/": {
    "get": {
      "operationId": "webShell",
      "description": "The Web GUI shell (index.html of the build in the install's web/ directory; CR-031, REQ-058). It holds no project data and submits nothing, so it carries no token: the page reads the token from the URL fragment that hoh web prints, and the fragment never reaches the server, its logs or a Referer. Host and Origin are checked as for /v1 (the canonical authority of [web] host). 503 WEB_ASSETS_UNAVAILABLE (details.reason missing, mismatch or corrupt) when web/manifest.json is absent, names another version or commit than the binary, or a file's sha256 differs.",
      "security": [],
      "responses": {
        "200": {
          "description": "index.html; Content-Security-Policy default-src 'self', Referrer-Policy no-referrer, Cache-Control no-store",
          "content": {
            "text/html": {
              "schema": {
                "type": "string"
              }
            }
          }
        },
        "403": {
          "$ref": "#/components/responses/Forbidden"
        },
        "503": {
          "$ref": "#/components/responses/Error"
        }
      }
    }
  },
  "/assets/{asset}": {
    "get": {
      "operationId": "webAsset",
      "description": "A file of the Web GUI build listed in web/manifest.json (CR-031, REQ-058); no token, Host and Origin checked. The Content-Type is the one web/manifest.json records for the file, fixed at build time from its extension: .js text/javascript; charset=utf-8, .css text/css; charset=utf-8, .svg image/svg+xml, .png image/png, .woff2 font/woff2 (the build fails on any other extension); every response carries X-Content-Type-Options: nosniff. 404 for a name the manifest does not list; 503 WEB_ASSETS_UNAVAILABLE as for /.",
      "security": [],
      "parameters": [
        {
          "name": "asset",
          "in": "path",
          "required": true,
          "schema": {
            "type": "string",
            "pattern": "^[A-Za-z0-9._-]{1,200}$"
          }
        }
      ],
      "responses": {
        "200": {
          "description": "The file, with the Content-Type its manifest entry records",
          "content": {
            "text/javascript": {
              "schema": {
                "type": "string"
              }
            },
            "text/css": {
              "schema": {
                "type": "string"
              }
            },
            "image/svg+xml": {
              "schema": {
                "type": "string"
              }
            },
            "image/png": {
              "schema": {
                "type": "string",
                "contentMediaType": "image/png"
              }
            },
            "font/woff2": {
              "schema": {
                "type": "string",
                "contentMediaType": "font/woff2"
              }
            }
          }
        },
        "403": {
          "$ref": "#/components/responses/Forbidden"
        },
        "404": {
          "$ref": "#/components/responses/Error"
        },
        "503": {
          "$ref": "#/components/responses/Error"
        }
      }
    }
  }
}
```

`/v1/events` 的 `get.description` 追加：

```text
An after or Last-Event-ID greater than H is 409 CONFLICT with details {reason: "cursor_ahead", watermark: H}: the cursor is not from this store's history, and the client resyncs from a snapshot (CR-031, REQ-059). It is compared before any stream byte is written; a cursor equal to H is accepted, and an after that contradicts Last-Event-ID keeps its own 409, which is decided first.
```

`components.responses.Forbidden` 换为（旧：说明为 “Missing/invalid token, or Host/Origin not the bound loopback address”，content 相同；`Error.details` 本就是开放对象，schema 不变）：

```json
{
  "Forbidden": {
    "description": "Missing or invalid token, or Host/Origin not the host's canonical loopback authority (CR-031, REQ-061). details.reason says which, so a client can tell a restarted host from a refused address (CR-031, REQ-059): bad_authority when the Host, the Origin or the request target's authority is refused (also more than one Origin, or an Origin or an authority on the socket); bad_token when X-HoH-Token is missing or is not this host's token. A request failing both is bad_authority. The code stays FORBIDDEN; a client re-authorizes only on FORBIDDEN with bad_token. An approval refused for its origin is a different 403, SPEC_APPROVAL_NOT_USER, declared by submitCommand (CR-031 C29, REQ-008).",
    "content": {
      "application/json": {
        "schema": {
          "$ref": "#/components/schemas/Error"
        }
      }
    }
  }
}
```

r2 的补充（RF-007）：`submitCommand` 的 403 响应换为下面的第一个对象，区分两类 403；`RunSnapshot.projection.properties` 增加第二个对象中的字段（projection 仍允许其他字段，不设必填；M6-T05 交付之前响应中没有它，页面把缺少当作不相同）。

```json
{
  "403": {
    "description": "Two different refusals. FORBIDDEN: the transport check failed, details.reason is bad_authority or bad_token (components.responses.Forbidden). SPEC_APPROVAL_NOT_USER: an approval (ApproveSpec, an AnswerQuestion or a SendInput REPLY that approves) whose origin is not the user, details.reason is marker, ancestor_marker, attempt_cgroup or origin_unknown; nothing is written (REQ-008, ADR-038). Only FORBIDDEN with bad_token may start a re-authorization (CR-031 C29).",
    "content": {
      "application/json": {
        "schema": {
          "$ref": "#/components/schemas/Error"
        }
      }
    }
  }
}
```

```json
{
  "project_id": {
    "type": "string",
    "minLength": 1,
    "maxLength": 160,
    "description": "The project this host serves, from the host's own project identity and never from the request (CR-031, REQ-059). A page adopts another page's token only when the getRun it makes with that token returns its own project_id."
  }
}
```

**生成客户端的路由表（r2）。** main 的 openapi 声明 19 个操作，操作名照用，不改名、不增加别名：

| 操作 | M6 的处理 |
|---|---|
| submitCommand | 唯一的写入口；保留 CR-028、CR-036 的正文与错误规则，403 按上文分两类 |
| getRun | 增加 project_id；`status`、`activity` 按 M4 验收后的形状补写类型（见下） |
| streamEvents | 只有 SSE；保留两个既有错误，增加 cursor_ahead |
| getArtifact、searchArtifact | 沿用 Range、ETag、416、墓碑与 `text_kind`（CR-063）；只显示允许的公开文字，下载的字节逐一相等 |
| getCapabilities | 声明了而 host 没有实现：M6-T02 实现，形状有界、不含凭证；能力与可用性分开于职位配置 |
| listSpecs | 声明了而 host 没有实现：M6-T02 实现；写出修订、变更请求、已批准的 REQ→AC→check 的类型，以及它怎样与 getRun 的待批问题对应 |
| listRuns、listTasks、listAcceptance、listIssues、listEvidence、listTeam | 沿用；各自返回自己的 watermark |
| listTimeline、listProjectTimeline、listInputStates | 沿用次序、水位与 `input_id` 过滤（CR-062） |
| listRunEvents、listProjectEvents | JSON 分页；后者只含 `run_id=null` 的事件，不等于项目全部 Run 的事件 |
| 健康检查 `/healthz` | 保持独立的探针，不证明身份 |
| webShell、webAsset（本 CR 新增） | 只有外壳不要 token；清单之外的名字为 404 |

M6-T02 在 web-e2e 中逐项比较 openapi 的方法、路径、操作名与 host 实际注册的路由，删掉任一处理函数即失败；客户端在全部文档上重新生成并逐字节相同。

**同一 H 的限制。** listSpecs、listTeam、listTasks、listAcceptance、listIssues、listRuns 与 listEvidence 没有 H 参数，本 CR 不为它们发明查询键。静止的比较以前后两次 getRun 的 H 相同、各页自己返回的 watermark 相符为前提，包括同一列表的各页之间；中间有提交的读取作废重来。移动中的数据若必须取得同一截面（例如规格与待批问题、Settings 的各项），由交付该页面的任务提供经审查的类型化快照或绑定 H 的读取，并测试两次读取之间有并发写入的情形。M4 的 P1、P2 合并并验收之前，`activity` 与 `status` 的字段类型不在本 CR 中冻结；M6-T02 领取时按当时的形状写出受锁补丁，以新的已批准 CR 重锁。

### 6. 各需求的细化

每项给出替换后的整个需求对象与它的全部场景。AC 与 TEST 的 id 按 validate_bundle 的规则依次编号；原有的 AC-xxx-01 保留 id，改写为可判定的内容（原文各项的覆盖见“不变的部分”）。id、category、priority、milestone、title、required_release、release_class、release_targets、summary 都不变。顺序按实现任务分组。

#### REQ-058 Web GUI入口（5 条 AC；实现：M6-T02（AC-058-01、-02）与 M6-T07（AC-058-03、-04、-05））

`contracts/requirements.json` 中 REQ-058 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-058-01；第 2 稿改写行为 1、2、5，失败模式与 AC-058-01，CR31D-06、-07；第 3 稿给失败模式与 AC-058-01 加上 403 的 details.reason，CR31D-53；r2 按 C28 改写行为 4 的 Settings 一句与它的决定，增加行为 7–10、失败模式与 AC-058-04、-05，给 AC-058-01..03 追加独立期望值，RF-005、-006、-007）：

```json
{
  "id": "REQ-058",
  "category": "WEB",
  "priority": "P1",
  "milestone": "M6",
  "title": "Web GUI入口",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "同一Engine，不启动第二任务循环；可查看规格/团队/时间线/证据",
  "behavior": [
    "`hoh web [--project <目录>]` 是 Web 的唯一入口（CONTRACT 第 3 条）：按与 attach 相同的发现规则找到该项目正在运行的 host（.hoh/host.json 与 .hoh/host.sock），没有时按 ADR-023 的方式拉起（已安装时经 systemd --user unit）；已有 host 时绝不启动第二个 host，也不启动第二个调度或监督循环。它不创建 Run、Task、Attempt 或命令。成功时向 stdout 写恰一行地址 http://<规范 authority>/#token=<host.json 中的 token 原文>（规范 authority 由 [web] host 与实际端口按 REQ-061 行为 4 决定，缺省配置下为 127.0.0.1:<port>；token 只在 URL 片段中，片段不进请求行、host 日志或 Referer），退出码 0；有桌面环境（DISPLAY、WAYLAND_DISPLAY 或 BROWSER 非空）时另尝试打开浏览器，打开失败只在 stderr 说明，不改变退出码；没有桌面环境时不尝试（REQ-061）。host 不可用时与 attach 使用同一退出码（REQ-004 的客户端退出码表）。",
    "Web 外壳：host 在同一 loopback 源上提供构建产物：GET /（index.html）与 GET /assets/<文件名>（文件名带内容摘要）。外壳只含构建时的静态文件，不含任何项目数据，也不提交任何命令；它与 /v1 一样经 Host/Origin 校验，但不要求 X-HoH-Token（页面先加载，再从 URL 片段读出 token，C1）。外壳的响应带 Content-Security-Policy: default-src 'self'（没有内联脚本）、Referrer-Policy: no-referrer、X-Content-Type-Options: nosniff，index.html 另带 Cache-Control: no-store；/assets/ 的 Content-Type 取 web/manifest.json 为该文件记录的类型（.js 为 text/javascript; charset=utf-8，.css 为 text/css; charset=utf-8，.svg、.png、.woff2 为 image/svg+xml、image/png、font/woff2；构建遇到其他扩展名即失败），使模块脚本与样式表在 nosniff 下可被浏览器执行与应用。所有 /v1 请求（含 SSE）照旧要求 X-HoH-Token（openapi 的 localToken）。页面只把 token 留在内存中，读出后以 history.replaceState 从地址栏去掉片段，不写入 localStorage、sessionStorage、cookie、IndexedDB 或查询串；host 重启后的重新授权按 REQ-059 行为 7（同源 BroadcastChannel 交接，C21）。",
    "同一 Engine（docs/04）：页面的全部数据来自 host 的 /v1 读接口（getRun 的快照与 watermark H、M4 的分页与 /v1/timeline、tasks、acceptance、issues、evidence、team、specs、artifacts）与 SSE，不读 SQLite 或项目文件；写操作只经 POST /v1/commands 的类型化命令（与 TUI 同一 CommandService，docs/03），带 expected_revision 与 idempotency_key（REQ-060）。打开、浏览与切换页面不提交任何命令；关闭页面不暂停、不取消任何工作（CONTRACT 第 13 条）。",
    "七个页面（docs/03）：Overview 显示 Run 状态、已生效模式与待生效模式、阶段/任务、n/m 已验收需求与 blocked/open/reopened，取 M4 的同一 getRun 投影，与 TUI 状态栏的四组相同；Specs 显示已批准修订号与规格摘要、REQ→AC 树与每条 AC 的 check、待批问题与批准入口；Team 显示职位→Agent、模型、epoch、会话、可用性与待生效变更；Timeline 显示项目、轮次、Agent 三级，取 M4 的 /v1/timeline，块以 block_id 为身份，正文按需取 artifact；Quality 显示当前候选每条 AC 的标签、Issue 的 open/reopened、证据与 artifact 下载；History 列出 Run（最新在前）；Settings 显示有效配置（只读），职位绑定的修改经 ConfigureTeam 在 checkpoint 生效并先显示差异，Prompt 各层与修订、安装资源的原文只读显示，project 层覆盖的编辑、合成预览与新修订在单独的编辑器中进行（C28，取代 C5 的编辑禁令）。",
    "web/ 是 React、TypeScript、Vite 工程（CONTRACT 第 2 条），package-lock.json 锁定依赖；API 客户端由 contracts/openapi.json 生成并提交，重新生成必须逐字节相同（docs/04）。build 检查执行 npm ci 与构建，缺少 web/ 使 build 失败（docs/11、docs/23）。构建产物 web/dist 带 manifest.json（hoh 版本、构建 commit、每个文件的 sha256 与 Content-Type），进入发布包的 hoh/web/（REQ-066）。",
    "未知的事件 kind 显示为诊断块（保留 seq、kind 与公开摘要），不使页面崩溃（docs/07 §8）；Agent 产生的公开文本中的 HTML 与控制字符按文本显示，不作为标记或脚本执行。",
    "显示的事实各自独立（RF-006）：上下文占用、用量、费用、模型（请求的、实际解析的、待生效的）、历史、活动状态与时间各是一项，互不代替。占用只取当前 Attempt 的占用样本与上限，缺任一项即显示 unknown 与原因，不以累计用量计算；费用只显示 host 报告的值，部分已知时写明部分；迟到的旧 Attempt 事实只进入它自己的历史，不改变当前值；当前值、待生效值与历史值有不同的文字标签。页面不重新计算 host 已给出的事实，也不在 host 确认之前改变显示的状态。某页显示了其中一项，就按 CR-031 第 9 节的独立期望表断言它；不要求每页都有这些控件。",
    "设置编辑（C28，与 TUI 的 /team、/model 是同一命令）：Web Settings 可修改任一职位的 Agent、模型、职责覆盖与有序 fallback，也可新增自定义职位（REQ-018）。提交之前显示改动前后的差异，取消不产生任何命令；提交经 ConfigureTeam，带团队 revision、idempotency_key 与 apply_at=checkpoint；非法改动整体被拒，团队 revision 与各 role_epoch 不变。",
    "Prompt 编辑（C28、REQ-047）：单独的编辑器只改 project 层覆盖（设置页“恢复默认”的同一层）；builtin、global 与 run 层显示内容与来源，仍由用户的文件维护，安装的资源文件从不被修改。编辑器在保存前显示与上一修订的差异和合成预览；预览由 host 以与 Attempt 装箱相同的函数得出，只读，不写命令、事件或文件。保存与恢复默认都经 POST /v1/commands 的 RevisePrompt，带基准修订与基准摘要；成功恰产生一个新修订。运行中的 Attempt 继续使用它开始时的摘要，只有之后派发的 Attempt 使用新修订。基准过期（另一客户端已保存，或覆盖文件在 host 之外被改）时为 409 STALE_REVISION，页面显示当前修订、摘要与差异并保留草稿，不覆盖。",
    "待生效交接（REQ-019）：从安排到 checkpoint、拒绝或恢复，Team 与 Overview 同时显示旧绑定（Agent、实际模型、Attempt、epoch）与待生效绑定，待生效的值不显示为当前。交接成功时恰变化一次，为新 Attempt 与 epoch+1；能力探测失败时保留旧绑定与旧 epoch 并显示原因。历史在重连前后都归属原来的 Attempt。"
  ],
  "failure_modes": [
    "已有 host 时再运行 hoh web 不起新 host：host.json 的 pid 与 host_epoch 不变，hoh __host 进程仍只有一个。",
    "Web 资产缺失、web/manifest.json 的版本或 commit 与二进制不同、或文件摘要不符：GET / 返回 503 WEB_ASSETS_UNAVAILABLE（details.reason 依次为 missing、mismatch、corrupt），hoh web 以 1 退出、stdout 为空并在 stderr 说明；/v1、TUI 与 hoh -p 不受影响。",
    "页面从未取得有效 token（片段缺失或错误）：/v1 返回 403 且 details.reason=bad_token，页面显示“请用 hoh web 给出的地址打开”，不重试、不猜测；此前有效的 token 被以 details.reason=bad_token 拒绝（host 已重启换了 token）：进入 REQ-059 行为 7 的重新授权，不清除投影与草稿（C25）。",
    "Host 不是规范 authority，或 Origin 既非缺省也非 http://<规范 authority>（含同机的其他 loopback 写法与经 DNS 重绑定的名字）：外壳与 /v1 都返回 403 且 details.reason=bad_authority（REQ-061 行为 4，C25）；页面不把它当作 host 重启，不进入重新授权，也不丢弃已持有的 token。",
    "页面打开期间 host 重启：旧 token 失效，页面进入重连与重新授权（REQ-059 行为 3、7），保留草稿，不重复应用事件。",
    "批准因来源被拒（403 SPEC_APPROVAL_NOT_USER，details.reason 为 marker、ancestor_marker、attempt_cgroup 或 origin_unknown）：页面显示该原因与“只能由用户在本机批准”的说明，没有新修订；不当作 token 或地址问题，不进入重新授权，不重试（C29）。",
    "host 正在停止（503 GONE）、发现记录过期或 host 启动较慢：hoh web 在与 attach 相同的总期限内重新发现；/healthz 的响应不证明身份；期限到即以明确错误退出，不循环重启，不产生第二个 host。",
    "项目根过长使 .hoh/host.sock 的路径超过现有的 107 字节上限：host 按现有规则拒绝启动并说明，hoh web 以与 attach 相同的退出码报告，不改变发现规则。",
    "listSpecs 的规格来源不可读（SPEC_SOURCE_UNAVAILABLE）或索引重建中（503 DB_BUSY，details.reason=index_rebuilding）：页面显示原因与“重建中/不可用”，不显示为空、不显示为已批准。"
  ],
  "doc_refs": [
    "CONTRACT.md",
    "docs/03-ux.md",
    "docs/04-architecture.md",
    "docs/05-data-api.md",
    "docs/07-algorithms.md",
    "docs/11-deployment.md",
    "docs/12-user-guide.md",
    "contracts/openapi.json",
    "docs/adr/ADR-016.md",
    "docs/adr/ADR-021.md",
    "docs/adr/ADR-023.md"
  ],
  "acceptance": [
    {
      "id": "AC-058-01",
      "given": "夹具 git 项目，产品 host 已为它运行（FakeAgent 世界），Run R 处于 PAUSED，有已批准修订、两条 Task 与若干事件；[web] 为缺省配置；环境中没有 DISPLAY、WAYLAND_DISPLAY 与 BROWSER；启动 host 之前已手工写出本夹具的期望表（CR-031 第 9 节）",
      "when": "连续执行两次 hoh web，以 Chromium 与 Firefox 打开第一次给出的地址并浏览七个页面 60 s 后关闭，记录浏览器的网络日志与控制台；另以去掉 token 片段的地址打开一次，并以 Host: rebind.test:<port> 请求 GET / 与 GET /v1/runs 各一次",
      "then": "两次都退出 0，stdout 各恰一行 http://127.0.0.1:<port>/#token=<token> 且相同；hoh __host 进程恰一个，host.json 的 pid 与 host_epoch 不变；浏览期间没有 POST，commands、tasks、attempts 行数与 R 的 revision 不变；关闭页面后 R 仍为 PAUSED；读出 token 后地址栏不含片段，localStorage、sessionStorage 与 cookie 中没有 token；无 token 时外壳可加载、/v1 返回 403 且 details.reason=bad_token、页面显示重新打开的提示；Host 为 rebind.test 时两个请求都 403 且 details.reason=bad_authority；外壳响应带 Content-Security-Policy: default-src 'self' 与 Referrer-Policy: no-referrer；页面加载的每个 /assets/ 响应为 200 且 Content-Type 等于 web/manifest.json 对该文件的记录（脚本为 text/javascript，样式为 text/css），带 nosniff；页面的根组件已渲染（data-testid=app-ready 可见），控制台没有脚本加载、MIME 或 CSP 违规的错误；两种浏览器中 Overview 可见 R 的目标文字与状态、Team 可见 developer 一行的模型名，各等于期望表中本夹具专属的值，浏览七页之后重读仍相同；GET /v1/specs 与 GET /v1/capabilities 由真实 host 应答，缺 token 或 Host 不符时为 403 且响应不含项目数据",
      "test_id": "TEST-058-01"
    },
    {
      "id": "AC-058-02",
      "given": "夹具项目的 Run R（FakeAgent 世界）：已批准修订 2（3 条 REQ、7 条 AC），候选 C 上 4 条 AC 为 PASS、1 条为 FAIL，一个 OPEN 与一个 REOPENED 的 Issue，六个职位中 developer 有待 checkpoint 生效的变更，项目、轮次、Agent 三级时间线都有块，一份证据 artifact；TUI 在 120×32 的 PTY 中附着 R；候选 C 的另外 2 条 AC 没有观察；启动 host 之前已手工写出七页的期望表（CR-031 第 9 节），含两个职位与两个 epoch 的请求、实际解析与待生效模型，当前与历史 Attempt 的占用、用量、费用与最近活动，以及两个时间窗不重叠的 Run",
      "when": "R 暂停于固定的 watermark H 后，页面依次打开 Overview、Specs、Team、Timeline、Quality、History、Settings，读出每页以 data-testid 标注的事实，同时在同一 H 读取对应的 /v1 接口与 TUI 状态栏；在 Quality 中下载该 artifact；另在 checkpoint 交接之后、以及令一次 checkpoint 的能力探测失败之后各读一次 Team；再注入旧 Attempt 的迟到事实并读一次各页",
      "then": "每页的事实与同一 H 的 API 响应逐字段相等；Overview 的模式、待生效模式、n/m 与 blocked/open/reopened 与 TUI 状态栏的四组相同；Specs 的 REQ→AC 树与每条 AC 的 check 与规格索引一致；Team 显示 developer 的待生效变更；Timeline 三级的 block_id 与 /v1/timeline 相同且按 seq 递增；Quality 显示 4 条 PASS、1 条 FAIL、open=1、reopened=1；下载字节的 sha256 等于 artifact 的登记值；History 最新在前；Settings 的 Prompt 区只读显示各层原文与修订，安装资源的原文没有可写控件；以上每个可见文本与可访问名称先等于期望表的值，再与 API 比较，API 与页面都错时不能通过；Quality 的七条 AC 标签为 4 条 PASS、1 条 FAIL、2 条没有观察，没有一条多算为通过；占用与累计用量分开显示，占用按期望表的手算值，上限缺失时为 unknown 与原因；迟到的旧 Attempt 事实只出现在它的历史中，当前的模型、占用、费用、状态与最近活动不变；同一 H 的比较以前后两次 getRun 的水位相同为前提，之间有事件提交的读取作废重来，没有 H 参数的路由以它自己返回的 watermark 为准，不发明查询参数；listSpecs 跨两页时修订次序、已批准摘要、变更请求的基准与状态、REQ→AC→check 等于手工写出的 Git 夹具",
      "test_id": "TEST-058-02"
    },
    {
      "id": "AC-058-03",
      "given": "两个同构的夹具项目 P1、P2（同一提交与同一 FakeAgent 脚本），各有一个 RUNNING 的 Run；两个项目的模式都为 BUILD，qa 的初始绑定显式设为 codex 与模型 m-old（不取缺省值，缺省的 qa 就是 pi）",
      "when": "在 P1 用 TUI、在 P2 用 Web 页面依次完成同一组意图：切到 PLAN 模式、向 commander 发送输入“继续核对”、暂停、恢复、先取消一次、再把 qa 职位改为 pi 与模型 m-new；再依次修改 developer 的职责覆盖、修改它两级 fallback 的次序、新增一个自定义职位，各提交一次，取值与 AC-060-04 的同一意图相同；记录页面发出的全部 HTTP 请求；随后在 web/ 中重新生成 API 客户端；并对 openapi 的每个操作比较方法、路径与 host 实际注册的路由",
      "then": "P1 与 P2 的 commands 行按顺序 kind 两两相同、payload 去掉 id、idempotency_key 与时间后相同，两个项目的事件 kind 序列相同；页面的请求只有外壳的 GET 与 openapi 声明的 /v1 操作，写请求只有 POST /v1/commands；重新生成的客户端与提交的文件逐字节相同；两端在提交前显示的差异、待生效状态与 checkpoint 之后 qa 的 Agent、模型和 role_epoch 各等于期望表，取消没有产生命令；职责覆盖、fallback 次序与自定义职位各恰产生一条 ConfigureTeam，两端的差异与规范化载荷相同并等于期望表；openapi 声明的操作与 host 的路由一一对应（含 listSpecs 与 getCapabilities），删掉任一处理函数或把页面上的值换成另一职位的值都使本场景失败",
      "test_id": "TEST-058-03"
    },
    {
      "id": "AC-058-04",
      "given": "夹具项目的 Run R 为 RUNNING，团队 revision=t；developer 的 Attempt A1 运行中：配置模型 X、实际解析模型 Y、role_epoch=1，已有手工给定的占用、用量与费用帧；另一组相同夹具中，目标 Agent 在 checkpoint 的能力探测失败；期望表在启动 host 之前写出",
      "when": "在 Web Settings 把 developer 改为另一 Agent 与模型 Z：先查看差异并取消一次，再确认；观察 Team 与 Overview，直到 A1 结束、checkpoint 交接、A2 开始并报告第一份用量；交接之前关闭页面的 SSE 一次并重连；失败的一组做同样的操作",
      "then": "取消之后 commands 与 team_revisions 不变；确认后恰一条 ConfigureTeam 得到 202，团队 revision=t+1；交接之前页面同时显示当前绑定（Agent、Y、A1、epoch 1）与待生效的 Z，两者标签不同，A1 的实际绑定不变；交接恰一次，之后显示 A2、epoch 2 与 A2 实际解析的模型；A2 报告之前它的占用、用量与费用为 unknown 与原因，不沿用 A1 的值；A1 的事实仍可在它的历史中读到；重连前后显示相同；失败的一组保留旧绑定与 epoch 1 并显示失败原因，没有部分生效；每个可见值等于期望表",
      "test_id": "TEST-058-04"
    },
    {
      "id": "AC-058-05",
      "given": "developer 契约有 project 层覆盖 O1（摘要 D1，修订 p）；developer 的 Attempt A1 运行中并记录 D1；cto 有一份基于旧内置版本、已标为漂移的覆盖；合成预览与差异的期望文本由人手写出；已记录安装目录中资源文件的 sha256",
      "when": "在 Web Settings 打开 developer 的 Prompt，查看各层；在编辑器中把覆盖改为 O2，查看差异与合成预览，取消一次，再次编辑并保存；让 A1 结束并派发 A2；重新加载页面再打开编辑器，执行恢复默认并派发 A3；查看 cto 的漂移",
      "then": "各层显示来源、路径与摘要；差异与预览逐行等于手写的期望；查看、预览与取消不产生命令、事件、修订或文件变化；保存恰产生一条 RevisePrompt 与一个父修订为 p、摘要为 D2 的新修订；A1 全程为 D1，A2 的覆盖链与 prompt_sha256 为 D2，且 A2 实际收到的 Prompt 含 O2 的标记文字；恢复默认之后 project 层覆盖不存在，A3 用 builtin；重新加载后编辑器显示同一修订与摘要；漂移的覆盖显示旧内置、新内置与覆盖的对照；安装目录中资源文件的 sha256 全程不变",
      "test_id": "TEST-058-05"
    }
  ],
  "decisions": [
    "外壳（GET / 与 /assets/）不要求 token、仍校验 Host/Origin，/v1 全部要求 token：openapi 的 localToken 把 token 放在 URL 片段里，外壳必须先于 token 加载；外壳不含项目数据、不调用命令；token 从不进入 host 日志或 Referer（CR-031，C1，所有者 2026-11-22 批准）。",
    "Web 资产放在发布包与安装版本目录的 web/ 下，由 web/manifest.json 与二进制的版本、commit 核对，不嵌入二进制（workspace 不允许构建脚本，CR-031，C2）。",
    "各层原文、修订与安装资源在 Web 中只读；project 层覆盖经单独的编辑器、以唯一写入口的类型化命令 RevisePrompt 修改，不另开写接口（CR-031，C28，只取代 C5 的编辑禁令）。",
    "web-e2e 在 Chromium 上运行全部场景，在 Firefox 上运行 AC-058-01 与 AC-061-01；docs/12 只声明这两种测过的浏览器（CR-031，C4）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-058 的场景（旧：只有 TEST-058-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-058-01",
    "requirement_id": "REQ-058",
    "acceptance_id": "AC-058-01",
    "check_id": "web-e2e",
    "fixture": "临时 git 项目 + 由 hoh -p --detach 拉起的产品 host（FakeAgent）+ 已暂停的 Run R + Playwright（Chromium、Firefox），无桌面环境变量；启动前写出的期望表（CR-031 第 9 节）",
    "steps": [
      "记录 host.json、进程表与 commands/tasks/attempts 行数",
      "运行 hoh web 两次并收集 stdout、stderr 与退出码",
      "两种浏览器打开地址并浏览七页 60 s 后关闭",
      "以无 token 地址打开一次",
      "以 Host: rebind.test:<port> 请求 GET / 与 GET /v1/runs",
      "再次读取 host.json、进程表与行数"
    ],
    "pass_criteria": [
      "两次退出 0、各恰一行相同地址",
      "host 进程恰一个且 pid、host_epoch 不变",
      "浏览期间无 POST、行数与 revision 不变，R 仍 PAUSED",
      "地址栏无片段、存储与 cookie 中无 token",
      "无 token 时外壳 200、/v1 403 且 reason=bad_token、页面提示",
      "rebind.test 的两个请求 403 且 reason=bad_authority",
      "外壳的 CSP 与 Referrer-Policy 头",
      "/assets/ 的 Content-Type 与 manifest 一致且带 nosniff",
      "app-ready 可见、控制台无加载/MIME/CSP 错误",
      "两种浏览器中 R 的目标文字、状态与 developer 的模型名可见且等于期望表，浏览后不变",
      "listSpecs 与 getCapabilities 由真实 host 应答，403 时不含项目数据"
    ],
    "observables": [
      "stdout/stderr 与退出码",
      "host.json 与进程表前后",
      "浏览器网络日志与控制台",
      "表行数前后",
      "响应头",
      "判定结果"
    ]
  },
  {
    "id": "TEST-058-02",
    "requirement_id": "REQ-058",
    "acceptance_id": "AC-058-02",
    "check_id": "web-e2e",
    "fixture": "夹具项目（FakeAgent）达到给定状态后暂停于 watermark H + TUI 附着在 120×32 PTY + Playwright（Chromium）；启动前写出的七页期望表（CR-031 第 9 节）与独立制作的公开输入帧",
    "steps": [
      "暂停并记录 H",
      "依次打开七页并读出 data-testid 事实",
      "在同一 H 读取 getRun、specs、team、timeline、acceptance、issues、evidence、runs",
      "读取 TUI 状态栏",
      "下载 artifact 并计算 sha256",
      "交接成功与能力探测失败之后各读一次 Team",
      "注入旧 Attempt 的迟到事实后重读各页",
      "跨两页读取 listSpecs 并与 Git 夹具比较"
    ],
    "pass_criteria": [
      "七页事实与 API 逐字段相等",
      "Overview 四组与 TUI 状态栏相同",
      "Specs 树与索引一致",
      "Team 显示待生效变更",
      "Timeline block_id 与 API 相同且 seq 递增",
      "Quality 计数 4/1、open=1、reopened=1",
      "artifact sha256 相等",
      "History 顺序",
      "Prompt 区只读显示各层与修订，安装资源的原文无写控件",
      "七页的可见文本与可访问名称逐项等于期望表，再与 API 比较",
      "七条 AC 为 4 PASS、1 FAIL、2 条没有观察",
      "占用与累计用量分开，占用等于手算值，缺上限为 unknown",
      "迟到的旧 Attempt 事实不改变当前值",
      "同一 H 以前后水位相同为前提，混合读取作废",
      "反例都变红：正确职位上的错误值、错误职位或隐藏元素中的正确值、API 与页面同错、缺一个子例"
    ],
    "observables": [
      "页面事实导出",
      "API 响应",
      "TUI 屏幕文本",
      "artifact 摘要",
      "判定结果",
      "期望表与其 sha256",
      "每格的输入、期望、API 值、可见文本与判定"
    ]
  },
  {
    "id": "TEST-058-03",
    "requirement_id": "REQ-058",
    "acceptance_id": "AC-058-03",
    "check_id": "web-e2e",
    "fixture": "两个同构夹具项目 P1、P2（同一提交与 FakeAgent 脚本）+ P1 的 TUI（PTY）+ P2 的 Playwright 页面 + web/ 的客户端生成器；qa 的初始绑定显式为 codex 与模型 m-old，模式为 BUILD；期望表",
    "steps": [
      "P1 在 TUI 中完成八个意图（含 developer 的职责覆盖、两级 fallback 的次序与一个自定义职位，取值与 AC-060-04 相同）",
      "P2 在页面中完成同样八个意图并记录全部请求",
      "导出两个项目的 commands 与事件 kind 序列",
      "重新生成 API 客户端并比较",
      "比较 openapi 的操作与 host 注册的路由"
    ],
    "pass_criteria": [
      "commands 的 kind 序列与规范化 payload 两两相同",
      "事件 kind 序列相同",
      "页面请求只有外壳 GET 与 openapi 声明的 /v1 操作，写只有 POST /v1/commands",
      "重新生成的客户端逐字节相同",
      "两端的差异、待生效与生效后的 Agent、模型、epoch 等于期望表，取消无命令",
      "职责覆盖、两级 fallback 的次序与自定义职位各恰一条 ConfigureTeam，两端的规范化载荷相同且等于期望表",
      "操作与路由一一对应，含 listSpecs 与 getCapabilities",
      "删掉一个处理函数的变体变红"
    ],
    "observables": [
      "commands 导出",
      "事件导出",
      "浏览器网络日志",
      "生成文件 diff",
      "判定结果"
    ]
  },
  {
    "id": "TEST-058-04",
    "requirement_id": "REQ-058",
    "acceptance_id": "AC-058-04",
    "check_id": "web-e2e",
    "fixture": "产品 host（FakeAgent，可控的 checkpoint 与能力探测）+ Playwright（Chromium）+ 启动前写出的期望表；成功与探测失败两组",
    "steps": [
      "打开 Settings，查看差异后取消",
      "再次修改并确认",
      "交接之前读取 Team 与 Overview，关闭 SSE 并重连",
      "A1 结束、交接、A2 开始，A2 报告前后各读一次",
      "失败的一组重复以上步骤",
      "导出 commands、team_revisions、attempts 与事件"
    ],
    "pass_criteria": [
      "取消无命令、无修订",
      "恰一条 ConfigureTeam，revision=t+1",
      "交接前当前与待生效并列且标签不同，A1 不变",
      "交接恰一次，A2、epoch 2 与实际解析模型",
      "A2 报告前占用、用量与费用为 unknown 与原因",
      "A1 的事实仍在历史中，重连前后相同",
      "失败组保留旧绑定与 epoch 1 并显示原因"
    ],
    "observables": [
      "页面状态时间线",
      "期望表与逐格判定",
      "表与事件导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-058-05",
    "requirement_id": "REQ-058",
    "acceptance_id": "AC-058-05",
    "check_id": "web-e2e",
    "fixture": "产品 host（FakeAgent 记录收到的 Prompt）+ developer 的 project 层覆盖 O1 + 已漂移的 cto 覆盖 + Playwright（Chromium）+ 手写的差异与合成预览",
    "steps": [
      "查看各层、差异与预览后取消",
      "编辑为 O2 并保存",
      "结束 A1 并派发 A2",
      "重新加载后重开编辑器",
      "恢复默认并派发 A3",
      "查看 cto 的漂移",
      "导出 commands、prompt_revisions、attempts、覆盖文件与资源摘要"
    ],
    "pass_criteria": [
      "差异与预览逐行等于手写期望",
      "查看、预览与取消无命令、事件、修订与文件变化",
      "保存恰一条 RevisePrompt、一个新修订，父修订为 p",
      "A1 为 D1，A2 为 D2 且实际收到 O2 的标记文字",
      "恢复默认后 A3 用 builtin",
      "重新加载后修订与摘要相同",
      "漂移显示三方对照",
      "安装资源的 sha256 不变"
    ],
    "observables": [
      "页面文本",
      "FakeAgent 收到的 Prompt",
      "表与文件摘要",
      "判定结果"
    ]
  }
]
```

#### REQ-061 无障碍和远程体验（4 条 AC；实现：M6-T08（AC-061-01、-02、-04）与 M6-T03（AC-061-03））

`contracts/requirements.json` 中 REQ-061 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-061-01；第 2 稿改写行为 4 并增加 AC-061-04，CR31D-07；第 3 稿给行为 4、失败模式、AC-061-03、-04 与决定加上 403 的 details.reason，CR31D-53；r2 更正行为 4 的端口规则，给四条 AC 追加独立期望值，并把依赖转发批准的子句标为 OPEN — owner decision OQ-M6-1，RF-001、-006）。

**OPEN — owner decision OQ-M6-1（r2，RF-001）。** r1 的 AC-061-03 要求经 SSH 转发的批准被判为 user。main 的 REQ-008 写明“同用户的服务或端口转发来的请求不被当作用户批准”，`host/origin.rs` 的 `service_or_proxy` 把 ssh、sshd 与 sshd-session 判为 `origin_unknown`（ADR-038），所以这一子句在现有规则下不可能成立。r2 不改 REQ-008，也不删去 r1 的子句：下面的 AC 同时写出 r1 原文（标 OPEN）与 lead 建议的写法（标 “PROPOSED, pending owner”）。AC-061-01（以及 REQ-060 的 AC-060-03）的批准来自另一种来源，即检查自己拉起的本机浏览器：在 Runtime 的 Attempt 执行的检查中，它是 marker、ancestor_marker 或 attempt_cgroup，同样不是 user；这两条各有自己的 PROPOSED 写法，由同一个 OQ-M6-1 一并决定（fix 1，R-100）。**在所有者决定之前，建议的写法不满足 r1 的子句**，任何报告都不得把它记为 r1 子句已通过；带这两个标记的条文不能应用到 contracts/（见“应用时的步骤”第 0 步）：

```json
{
  "id": "REQ-061",
  "category": "WEB",
  "priority": "P1",
  "milestone": "M6",
  "title": "无障碍和远程体验",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "核心功能可用；默认loopback；没有桌面环境也可访问",
  "behavior": [
    "键盘：全部核心流程（在七个页面间导航、改模式、发送输入、暂停/恢复/取消、答复问题与批准规格、修改职位绑定、打开证据）只用键盘可以完成；焦点始终可见，顺序与视觉顺序一致，没有键盘陷阱；Esc 关闭对话框与抽屉等临时层而不取消工作（与 TUI 一致，docs/03）；每个交互元素有可访问名称；冲突、重连与重同步经 aria-live 区域播报。",
    "可达性基线：锁定版本的 axe-core 对七个页面的默认状态与打开的批准对话框检查 WCAG 2.1 A 与 AA 规则，违规为 0；状态不只用颜色表达（带文字）；遵从 prefers-reduced-motion。",
    "小视口：360×640、768×1024、1280×800 三种视口与 1280×800 下 200% 缩放时页面没有横向滚动（文档的 scrollWidth 不大于视口宽度）；核心动作可见，或在可由键盘打开的菜单中；长文本在块内换行或滚动，不撑破布局。",
    "默认 loopback 与规范地址：[web] host 的取值 v（缺省 127.0.0.1；加载器只接受 localhost 与 loopback IP，REQ-018）决定三件事，三者一致（C20、C22；今天 host 不读这个键、恒绑 127.0.0.1）：(1) 绑定地址：IPv4 loopback 字面量绑定该地址；::1 只绑定 IPv6 的 ::1；localhost 绑定 127.0.0.1（固定映射，不经解析器或 hosts 文件）；端口为 [web] port；它等于缺省值 8787 且被占用时取空闲端口并写进 host.json，配置为其他值且被占用时 host 启动失败并说明（现有规则，r2 更正）。(2) 规范 authority：IPv4 为 <v>:<port>，::1 为 [::1]:<port>（IPv6 加方括号），localhost 为 localhost:<port>，<port> 为实际监听端口。(3) TCP 上 Host 必须逐字节等于规范 authority、Origin 缺省或等于 http://<规范 authority>，其他任何 authority（包括同机的其他 loopback 写法，例如配置为 ::1 时的 127.0.0.1:<port>）都 403 且 details.reason=bad_authority，token 缺失或错误的 403 为 details.reason=bad_token，两者都不符时为 bad_authority（C25）；hoh web 打印 http://<规范 authority>/#token=<token>。没有配置能让它监听非 loopback 地址；外部只能经 SSH 端口转发访问，且本地端口必须与远端端口相同（缺省配置下为 ssh -L <port>:127.0.0.1:<port> <vm>，docs/11），因为 Host 校验绑定的是规范 authority。",
    "没有桌面环境：hoh web 在 DISPLAY、WAYLAND_DISPLAY 与 BROWSER 都为空时只打印地址、不尝试启动浏览器并退出 0；docs/12 给出在没有桌面的 VM 上经 SSH 转发打开地址的步骤，这些步骤按 REQ-066 实跑。"
  ],
  "failure_modes": [
    "经转发访问时本地端口与远端不同：Host 校验返回 403 且 details.reason=bad_authority，页面据此提示必须用相同端口转发（不进入重新授权），docs/12 写明同一要求。",
    "有桌面但浏览器启动失败：stderr 说明，仍打印地址并退出 0。",
    "窄屏下被收起的动作：仍可从菜单到达，不会消失。",
    "第一次请求就用了错误的端口或 authority，外壳从未加载：403 的响应体除 details.reason=bad_authority 外，另有一句不含项目数据的可读提示，说明须用相同端口的转发或 hoh web 打印的地址；已加载的页面在之后的请求中得到同一原因时显示同一提示。host 从不向被拒的 authority 提供应用。"
  ],
  "doc_refs": [
    "docs/03-ux.md",
    "docs/11-deployment.md",
    "docs/12-user-guide.md",
    "docs/22-tooling.md",
    "contracts/openapi.json",
    "config/hoh.example.toml"
  ],
  "acceptance": [
    {
      "id": "AC-061-01",
      "given": "Run R 处于有待答问题、待批修订与证据的夹具状态，模式为 BUILD，qa 的初始绑定显式为 codex（不取缺省值）；Chromium 与 Firefox",
      "when": "只用键盘（Tab、Shift+Tab、Enter、Space、Esc、方向键）依次完成：在 Specs 批准修订、在 Overview 把模式改为 PLAN、发送输入、暂停并恢复、在 Settings 把 qa 改为 pi（先查看差异）、在 Quality 打开一份证据；在七个页面默认状态与打开的批准对话框上运行 axe-core；另在单独的 Run 中只用键盘编辑并预览一份 Prompt 覆盖后取消、再保存，答复一个问题，取消一个 Run，并在页面获得焦点时制造一次写入冲突与一次断线重连",
      "then": "commands 依次新增 ApproveSpec、SetMode、SendInput、PauseRun、ResumeRun、ConfigureTeam 且都被接受，过程中没有鼠标事件；每次 Tab 后获得焦点的元素可见（outline 或 box-shadow 不为 none）并有可访问名称；Esc 关闭对话框前后 Run 的状态与 revision 不变；两种浏览器中 axe-core 的 WCAG 2.1 A/AA 违规都为 0；获得焦点的职位、修改后的模型、差异、团队 revision 与 checkpoint 状态以可访问名称读出并等于期望表；RevisePrompt、AnswerQuestion 与 CancelRun 各被接受一次，取消编辑不产生命令；冲突与重连各由 aria-live 区域播报一次；在列表中选择、筛选、翻页、调整窗口与重新加载之后，选中的项仍在屏幕上，或显示正确的空状态。【OPEN — owner decision OQ-M6-1：本条的批准在 host 所在机器的浏览器中以键盘完成，不经转发；它只在 host 判定来源为 user 时成立。测试设计须写明在冻结的检查规则下怎样取得真实的用户来源；去掉标记、更换父进程、伪造或由检查自身发起的批准成功都不算】【PROPOSED, pending owner：检查自己拉起的浏览器以键盘走到批准对话框，并核对焦点与可访问名称；它的提交只作为拒绝对照：来源为 marker、ancestor_marker 或 attempt_cgroup，得到 403 SPEC_APPROVAL_NOT_USER 且 details.reason 等于该来源，没有新修订、没有采用，页面显示该原因且不进入重新授权。六个命令中的 ApproveSpec 由同一 host 上可单独归属的真实用户路径提交：一个人在 host 所在机器的键盘前自己运行 hoh web，在自己打开的浏览器中只用键盘批准同一提议（Chromium 与 Firefox 的夹具各一次），host 判定来源为 user，恰写入预期的一个修订，检查的页面收敛到同一修订；其余五个命令与本条的其他断言不变。这一步记为 runbook 步骤，写明操作者、时间、浏览器与版本、候选，以及 host 侧来源为 user 的证据；没有人执行时为 NOT_RUN，不算通过。去掉标记、更换父进程、伪造或由检查自身发起的批准成功都不算。这一写法在所有者决定之前不满足 r1 的子句】",
      "test_id": "TEST-061-01"
    },
    {
      "id": "AC-061-02",
      "given": "同一夹具状态，时间线有 500 个块，其中一个块含 2 KB 不换行的字符串",
      "when": "以 360×640、768×1024、1280×800 三种视口与 1280×800 下 200% 缩放打开七个页面，并在 360×640 下只用键盘改模式与发送输入",
      "then": "每种视口的每一页 document.scrollingElement.scrollWidth 不大于 window.innerWidth；Overview 的四组状态（模式、阶段/任务、n/m、blocked/open/reopened）在每种视口都可见；360×640 下两项动作经菜单完成且命令被接受；长字符串在块内换行或滚动；四组状态与 developer 一行的模型、预算、最近活动和时间在每种设置下都能读到（可经滚动或菜单到达），并等于期望表；被裁切、只在屏幕外、属于另一职位或已过期的值都不算",
      "test_id": "TEST-061-02"
    },
    {
      "id": "AC-061-03",
      "given": "全新 Ubuntu 26.04 云镜像 VM（无桌面、qemu/KVM），已安装本候选的发布包，VM 中的夹具项目配置 [web] port=P（P 为宿主上空闲的端口）并有待批的规格修订；宿主可用密钥 ssh 到 VM，VM 的 PATH 中 xdg-open 是记录调用的垫片",
      "when": "经非交互 ssh 在 VM 中执行 hoh web --project <夹具>；在 VM 中列出监听套接字；从宿主直接连接 VM 的网络地址:P；建立 ssh -N -L P:127.0.0.1:P 后在宿主用无头 Chromium 打开打印的地址，浏览 Overview、把模式改为 PLAN 并批准待批修订【OPEN — owner decision OQ-M6-1：“并批准待批修订”是 r1 原文】【PROPOSED, pending owner：在转发的页面上分别经 ApproveSpec、AnswerQuestion 答复 spec_approval 与 SendInput{REPLY, target_role: null} 三个入口批准，再重放其中一次；之后在同一 VM 上由可单独归属的真实用户路径（VM 内的浏览器，以键盘操作）批准同一提议，转发的页面保持打开】；再经 ssh -N -L Q:127.0.0.1:P（Q≠P）访问一次",
      "then": "hoh web 退出 0，stdout 恰一行地址，xdg-open 垫片未被调用；TCP 监听只有 127.0.0.1:P，没有 0.0.0.0、:: 或 VM 的网络地址；直连被拒绝；经同端口转发页面可用，两个命令被接受，批准的来源判定为 user 且写入新修订【OPEN — owner decision OQ-M6-1：“两个命令被接受……写入新修订”是 r1 原文，在 main 的 REQ-008 下不成立】【PROPOSED, pending owner：转发的页面上 Overview 的 Run、阶段、生效与待生效模式等于期望表，模式命令被接受；三个入口的转发批准与重放都返回 403 SPEC_APPROVAL_NOT_USER 且 details.reason=origin_unknown，没有新修订、没有采用、没有验收变化，页面显示该原因且不进入重新授权；真实用户路径批准同一提议后恰写入预期的一个修订，转发的页面收敛到同一修订。每个拒绝来源（marker、ancestor_marker、attempt_cgroup、origin_unknown）各有一个对照；去掉标记、更换父进程、伪造或由检查自身发起的批准成功都不算。这一写法在所有者决定之前不满足 r1 的子句】；经 Q 转发时请求 403 且 details.reason=bad_authority，页面显示必须用相同端口转发的提示、不显示需要重新授权",
      "test_id": "TEST-061-03"
    },
    {
      "id": "AC-061-04",
      "given": "同一夹具项目依次以三种 [web] 配置启动产品 host：缺省（无 host 键）、host=\"::1\"、host=\"localhost\"；各配置的 port 为测试取得的空闲端口 P；Playwright（Chromium）",
      "when": "每种配置下运行 hoh web 并列出 host 进程的 TCP 监听套接字，用 Chromium 打开打印的地址并浏览 Overview；再以 Host 依次为 127.0.0.1:P、[::1]:P、localhost:P、127.0.0.2:P 与 rebind.test:P（Origin 与 Host 同名）请求 GET / 与 GET /v1/runs（带正确 token）；最后以规范 Host 带错误 token、以 rebind.test:P 带错误 token 各请求一次 GET /v1/runs",
      "then": "三种配置打印的地址依次为 http://127.0.0.1:P/、http://[::1]:P/、http://localhost:P/（各带 #token= 片段）；监听套接字依次恰为 127.0.0.1:P、[::1]:P、127.0.0.1:P，没有 0.0.0.0 或 ::；每种配置下页面可用，Overview 显示 Run；Host 等于该配置的规范 authority 时 GET / 为 200、GET /v1/runs 为 200，其余四种 Host 的两个请求都 403 且 details.reason=bad_authority；带规范 Host 而 token 错误的 GET /v1/runs 为 403 且 details.reason=bad_token；Host 与 token 都不符的请求为 bad_authority；每种配置下 Overview 显示的正是本夹具的 Run、它的目标文字与一个事先写好的状态，换成另一项目的页面时本场景失败；配置缺省端口且它被占用时，打印的地址、监听与规范 authority 都用实际取得的端口；只有 Origin 不符时同样 403 且 details.reason=bad_authority",
      "test_id": "TEST-061-04"
    }
  ],
  "decisions": [
    "可达性以 axe-core 的 WCAG 2.1 A/AA 规则零违规加键盘全流程判定（CR-031，C14）。",
    "远程访问在全新的无桌面 Ubuntu 云镜像 VM 中验证：Host 精确校验使同机转发无法使用相同端口，本机也不允许无特权用户命名空间（CR-031，C11）。",
    "绑定地址、规范 authority、Host/Origin 校验与 hoh web 打印的地址都由 [web] host 决定：localhost 固定绑定 127.0.0.1、authority 为 localhost:<port>；::1 的 authority 加方括号；其他 authority 一律 403（CR-031，C20、C22）；403 以 details.reason 区分 bad_authority 与 bad_token，两者都不符时为 bad_authority（CR-031，C25）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-061 的场景（旧：只有 TEST-061-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-061-01",
    "requirement_id": "REQ-061",
    "acceptance_id": "AC-061-01",
    "check_id": "web-e2e",
    "fixture": "产品 host（FakeAgent）在有待答问题、待批修订与证据的状态 + Playwright（Chromium、Firefox）+ 锁定版本的 axe-core；期望表；另备 Prompt 覆盖、待答问题与可取消的 Run",
    "steps": [
      "只用键盘完成六项动作",
      "记录每次 Tab 后的焦点元素样式与可访问名称",
      "在对话框中按 Esc",
      "七页与对话框运行 axe-core",
      "导出 commands",
      "只用键盘编辑、预览、取消与保存一份 Prompt 覆盖，答复问题，取消一个 Run",
      "制造一次写入冲突与一次断线重连并记录 aria-live 播报",
      "（PROPOSED, pending owner）检查的浏览器以键盘提交批准，作为拒绝对照",
      "（PROPOSED, pending owner）一个人在 host 所在机器的键盘前，用自己打开的浏览器只以键盘批准同一提议，记为 runbook 步骤"
    ],
    "pass_criteria": [
      "六个命令依次被接受且无鼠标事件",
      "焦点可见且有可访问名称",
      "Esc 前后状态与 revision 不变",
      "两浏览器 axe 违规为 0",
      "焦点职位、模型、差异、revision 与 checkpoint 状态的可访问名称等于期望表",
      "冲突与重连各播报一次",
      "选择、筛选、翻页、缩放窗口与重载后选中项仍可见或为正确的空状态",
      "批准只在来源被判为 user 时计入（OPEN — owner decision OQ-M6-1）",
      "（PROPOSED, pending owner）检查的浏览器的批准是 403 SPEC_APPROVAL_NOT_USER，reason 等于它的来源，无修订、无采用、无重新授权",
      "（PROPOSED, pending owner）真实用户路径恰写入预期的一个修订，有 host 侧来源为 user 的证据，检查的页面收敛；没有人执行时为 NOT_RUN",
      "在所有者决定之前，PROPOSED 各项通过不等于 r1 子句通过"
    ],
    "observables": [
      "键盘事件日志",
      "焦点记录",
      "axe 报告",
      "commands 导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-061-02",
    "requirement_id": "REQ-061",
    "acceptance_id": "AC-061-02",
    "check_id": "web-e2e",
    "fixture": "产品 host + 时间线 500 块（含 2 KB 不换行字符串）+ Playwright（Chromium）四种视口设置",
    "steps": [
      "四种设置下打开七页并读取 scrollWidth 与 innerWidth",
      "读取 Overview 四组状态的可见性",
      "360×640 下用键盘改模式与发送输入"
    ],
    "pass_criteria": [
      "无横向滚动",
      "四组状态可见",
      "两项动作经菜单完成且被接受",
      "长字符串换行或块内滚动",
      "四组状态与模型、预算、活动、时间在每种设置下可读到且等于期望表；裁切、屏幕外、错职位或过期的值变红"
    ],
    "observables": [
      "尺寸读数",
      "截图与 DOM 快照",
      "commands 导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-061-03",
    "requirement_id": "REQ-061",
    "acceptance_id": "AC-061-03",
    "check_id": "deployment",
    "fixture": "全新 Ubuntu 26.04 云镜像 VM（qemu/KVM，cloud-init 只建非 root 用户与 ssh 密钥）+ 本候选的发布包 + VM 中的夹具项目 + xdg-open 垫片 + 宿主的无头 Chromium；VM、镜像与 VM 内浏览器用 M5-T08 的设施；期望表",
    "steps": [
      "在 VM 中运行 hoh web",
      "列出 VM 的监听套接字",
      "从宿主直连 VM 地址:P",
      "同端口转发后在宿主打开地址并完成两项动作",
      "以不同本地端口转发访问",
      "（PROPOSED, pending owner）在转发的页面上经三个入口批准并重放一次",
      "（PROPOSED, pending owner）在 VM 内的浏览器中以键盘批准同一提议，观察转发的页面",
      "四个拒绝来源各跑一个对照"
    ],
    "pass_criteria": [
      "退出 0、一行地址、垫片未调用",
      "只监听 127.0.0.1:P",
      "直连被拒",
      "转发后页面可用、两个命令被接受、批准来源为 user 并写入新修订（OPEN — owner decision OQ-M6-1；r1 原文）",
      "不同端口 403（bad_authority）并有同端口提示、无重新授权",
      "转发页面上的 Run、阶段、生效与待生效模式等于期望表",
      "（PROPOSED, pending owner）转发的批准与重放都是 403 SPEC_APPROVAL_NOT_USER、origin_unknown，无修订、无采用、无验收变化、无重新授权",
      "（PROPOSED, pending owner）真实用户路径恰写入预期的一个修订，转发页面收敛",
      "四个拒绝来源的对照各得到对应的 reason",
      "在所有者决定之前，PROPOSED 各项通过不等于 r1 子句通过"
    ],
    "observables": [
      "ssh 会话的 stdout/stderr 与退出码",
      "监听套接字列表",
      "连接结果",
      "浏览器网络日志",
      "specs 导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-061-04",
    "requirement_id": "REQ-061",
    "acceptance_id": "AC-061-04",
    "check_id": "web-e2e",
    "fixture": "夹具项目 + 产品 host 依次以缺省、host=\"::1\"、host=\"localhost\" 三种 [web] 配置启动（空闲端口 P）+ Playwright（Chromium）",
    "steps": [
      "每种配置下运行 hoh web 并记录打印的地址",
      "列出 host 进程的 TCP 监听套接字",
      "Chromium 打开地址并浏览 Overview",
      "以五种 Host（与同名 Origin）请求 GET / 与 GET /v1/runs"
    ],
    "pass_criteria": [
      "三种配置打印的地址依次为 127.0.0.1、[::1]、localhost 的规范形式",
      "监听套接字依次恰为 127.0.0.1:P、[::1]:P、127.0.0.1:P",
      "页面可用",
      "规范 authority 的两个请求 200，其余四种 Host 403 且 bad_authority，错误 token 为 bad_token，两者都不符为 bad_authority",
      "Overview 显示本夹具的 Run 与状态，另一项目的页面变红",
      "缺省端口被占用时三处都用实际端口",
      "只有 Origin 不符时 403 bad_authority"
    ],
    "observables": [
      "hoh web 的 stdout 与退出码",
      "监听套接字列表",
      "HTTP 状态",
      "页面截图",
      "判定结果"
    ]
  }
]
```

#### REQ-059 事件重连（5 条 AC；实现：M6-T05）

`contracts/requirements.json` 中 REQ-059 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-059-01；第 2 稿增加行为 7 与 AC-059-05，改写 AC-059-03、-04，CR31D-01、-04、-05；第 3 稿让行为 7 只认 bad_token，增加一条失败模式，AC-059-05 断言 reason 并增加子例 (d)，CR31D-53；r2 按 CR-062 与 main 的 host 行为补写启动、页错误、cursor_ahead 与超大单条事件的规则，project_id 改由本任务交付，RF-006、-007、-008）：

```json
{
  "id": "REQ-059",
  "category": "WEB",
  "priority": "P1",
  "milestone": "M6",
  "title": "事件重连",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "序号去重、replay/live交接无遗漏；过期cursor走snapshot resync",
  "behavior": [
    "启动：页面先取 getRun 快照（watermark H），加载不超过 H 的最新一页时间线摘要，再以 after=H 订阅 SSE（M4 的读模型约定）；之后每条事件按 seq 应用。有界启动（CR-062，与 TUI 同一约定）：首个稳定画面之前只取一次 getRun，得到 H0；在 H0 上倒序读取事件尾页，填满视窗或到驻留上界即停，再读同水位的输入首页，显示时按 seq 重排，然后订阅 after=H0；窗口已装入且流的 “: upto” 标记已应用才算稳定，此前保留“数据可能过期”的标记。",
    "事件存储：按 seq 去重（已应用的 seq 再到达不改变状态）、按 seq 递增应用；过滤造成的 seq 空隙不当作丢失；未知 kind 保留为诊断；投影是 (state, event)→state' 的纯函数，一次重放、分批重放与快照加增量得到逐字段相同的状态（docs/07 §8）。",
    "断线与重连：SSE 结束或出错时页面立即显示“重连中，数据可能过期”与最后已应用的 seq，保留输入草稿、展开状态与锚点；按 1 s 起、加倍至 30 s 的退避（±20% 抖动）重连，以 Last-Event-ID=最后已应用的 seq 续接，补齐 (last, H'] 后接 live，补齐（“: upto” 已应用）之前不清除标记（docs/03）。“: upto” 之前的补齐超出驻留上界时，放弃该流、保持过期标记，重新取快照与尾页，较早的历史仍可分页读取；这与行为 6 稳定之后的队列溢出是两种情形。重连期间写命令照常提交（命令通道与 SSE 独立），结果以之后到达的事件为准。",
    "游标失效时按快照重同步：SSE 以 409 CONFLICT 且 details.reason=cursor_ahead 拒绝游标（游标超过 host 已提交的水位，例如项目数据库被换成较早的副本），或以 410 CURSOR_EXPIRED 拒绝（v1 不删除事件，这一分支在产品中不可达，只以标明 stub 的注入响应覆盖页面的处理，CR-028），或分页游标以 410 CURSOR_EXPIRED 过期（M4 的派生索引 generation）：页面丢弃该视图的本地投影与缓存块，重新取快照与页，从新快照的 watermark 续接，并显示“已按快照重新同步”与原因；草稿保留；不把旧投影与新快照拼接。其他页错误不触发重同步：索引重建中为 503 DB_BUSY 且 details.reason=index_rebuilding，页面显示“重建中”并重试，不显示为空；非法参数、非法游标或未来水位在项目路径为 400 QUERY_INVALID、在 Run 路径为 404 BAD_REQUEST，按错误显示；host 单纯重启不使分页游标失效。",
    "host 端：SSE 的 after 或 Last-Event-ID 大于连接时已提交的水位 H 时返回 409 CONFLICT，details 为 {reason: \"cursor_ahead\", watermark: H}，什么也不推送（今天这样的游标被接受，之后 seq 不超过游标的新事件被跳过）；比较在写出任何流字节之前进行，游标等于 H 时照常接受；after 与 Last-Event-ID 矛盾或不可解析的 409 先判；after 与 Last-Event-ID 矛盾的 409 与 410 的形状不变（ADR-016，CR-028）。",
    "慢客户端：页面待应用的事件队列至多 2000 条且正文合计至多 4 MiB，超过即主动关闭 SSE、丢弃未应用的部分，并从最后已应用的 seq 续接（这是续接，不是快照重同步）；host 端每条 SSE 按页从数据库读取（ADR-016 决定 7），慢连接不在内存中缓冲无界数据，不阻塞 writer、命令或其他连接。单个事件自身的正文超过队列的字节上限时不整条入队：页面为它保留一个带 seq 与身份的“未载入”占位，经 listRunEvents 的 oversize 页或 artifact 的 Range 有界取回，续接游标照常越过它，不因它反复关闭连接。",
    "重新授权（C21）：host 每次启动换 token（M2 的现状）。页面此前有效的 token 被 /v1 以 403 且 details.reason=bad_token 拒绝时（只认这个原因；bad_authority 或没有该原因的 403 不触发重新授权，按 REQ-058 失败模式与 REQ-061 处理，C25），页面进入“需要重新授权”：停止以该 token 重试，保留投影、草稿、展开状态与锚点，显示“host 已重启：运行 hoh web 并在新标签页打开它给出的地址”。同源的新页面读出片段 token 并以它请求 getRun 成功后，经 BroadcastChannel(\"hoh-auth\") 发出 {project_id, token}；旧页面收到后先核对消息中的 project_id 与自己的相同，再以该 token 请求自己的 Run 的 getRun，成功且返回的 projection.project_id 相同才采用该 token（project_id 由 host 从自己的项目身份写入，M6-T05 交付；缺少该字段按不相同处理，不同项目恰有相同 run_id 时同样不采用），然后按行为 3 以 Last-Event-ID 续接（游标超过新水位时按行为 4 重同步）；project_id 不同或 getRun 失败（例如 404）则不采用、不显示其数据。token 只在页面内存与这条同源通道中，不写入任何存储、URL 或日志。host 换了端口时（只发生在配置端口为缺省值 8787 且被占用时）新地址与旧页面不同源，旧页面收不到授权：它保持“需要重新授权/不可达”，继续按行为 3 的退避探测原地址，并提供“复制草稿”（只在用户操作时写入剪贴板）。有未提交的草稿时离开页面触发浏览器的离开确认。",
    "重放与补齐不改变事实的归属（RF-006）：补齐期间到达的旧 Attempt、旧 epoch 或旧会话的用量、工具完成、摘要、费用与终态只进入它自己的历史；当前模型、占用、费用、活动状态与最近活动时间只由当前 Attempt 的事实决定；压缩完成之后到下一份占用样本之前，占用为 unknown。"
  ],
  "failure_modes": [
    "重连后服务端重发已应用的 seq：不重复显示、不重复计数。",
    "快照与旧投影来自不同 watermark：整体替换，禁止拼接。",
    "断线期间提交的命令响应丢失：按 REQ-060 以同一 idempotency_key 重试，不当作新命令。",
    "事件 data 无法解析：页面停止跟随，显示该 SSE id 与诊断，不跳过（与 TUI 相同，ADR-031 决定 10），提示重新加载。",
    "重新授权收到另一项目的 token（同一端口上换成了另一项目的 host）：消息或 getRun 的 project_id 不同、或 getRun 失败，不采用，页面不显示其数据，保持需要重新授权。",
    "此前有效的 token 得到 details.reason=bad_authority 的 403（例如用户改从另一个 loopback 写法或不同端口的转发打开）：不进入重新授权，保留并继续使用该 token，显示用规范地址或相同端口转发打开的提示。",
    "以受支持的恢复（REQ-063，M5-T05）把库换回较早的备份：host_epoch 递增，旧 token 失效；页面重新授权后按行为 4 重同步，恢复之前较晚的活动、用量与费用不再出现，seq 被重新使用时也不沿用旧事件。"
  ],
  "doc_refs": [
    "docs/03-ux.md",
    "docs/05-data-api.md",
    "docs/07-algorithms.md",
    "docs/09-testing.md",
    "docs/adr/ADR-016.md",
    "docs/adr/ADR-031.md",
    "contracts/openapi.json"
  ],
  "acceptance": [
    {
      "id": "AC-059-01",
      "given": "事件夹具 seq 1..200：run_id 过滤造成的空隙、3 个未知 kind、带 HTML 标记与控制字符的公开文本；另备一组交错的活动事实：两个职位、两个 epoch、迟到的旧 Attempt 用量与工具完成，期望行由人手写出",
      "when": "以三种方式送入页面的事件存储并比较规范化投影：一次顺序送入；以 7 条与 23 条为批并重复送入 seq 50..80；先送 1..100，再以 watermark=100 的快照替换后续送 101..200；再让真实 host 以两种到达次序提交同一组活动事实，由 Chromium 显示",
      "then": "三种方式的投影逐字段相同；每个 seq 恰应用一次；空隙不产生丢失诊断；3 个未知 kind 各有一个保留 seq 的诊断块；HTML 标记与控制字符作为文本出现在 DOM 文本节点中、没有生成元素或执行脚本；浏览器中每个边界处可见的行与值等于手写的期望，与到达次序无关，迟到的旧 Attempt 事实不改变当前行",
      "test_id": "TEST-059-01"
    },
    {
      "id": "AC-059-02",
      "given": "页面附着 RUNNING 的 Run，FakeAgent 每 50 ms 提交一条事件；debug 构建的 host 接缝可关闭全部 SSE 连接而不影响命令；另一个页面始终在线",
      "when": "页面已应用到 seq=S 时关闭 SSE 并使其后 3 s 内的连接失败（其间 host 再提交约 60 条事件，用户在输入框中写入草稿“继续核对”），之后恢复并持续 20 s；断开期间另提交旧 Attempt 的一份用量与一个新 epoch 职位的活动",
      "then": "断开期间页面显示“重连中”与 S；第一次成功的重连带 Last-Event-ID=S；结束时页面已应用的 seq 集合等于该 Run 在页面附着后提交的事件 seq 集合（与 /v1/events 及数据库导出一致），无重复、无缺失、递增；两个页面的最终投影相同；草稿保留；标记在补齐后消失；断开之前、断开期间（带过期标记）与补齐之后三处可见的模型、用量与最近活动时间各等于期望表，补齐过程中没有一刻把旧值显示为当前",
      "test_id": "TEST-059-02"
    },
    {
      "id": "AC-059-03",
      "given": "Run R 运行到项目 seq=120 时暂停（静止：没有 Attempt 在运行，也没有客户端提交命令），停止 host 并离线复制项目数据库（含 WAL），再启动 host；恢复 R 运行到项目 seq 不小于 200 后再次暂停；页面已应用到 L（L≥200），输入框中有草稿“继续核对”；时间线页持有一个分页游标；恢复点前后的模型、用量、费用与活动由人手写成互不相同的值；另有 M5-T05 的受支持备份一份",
      "when": "(a) 停止 host，用副本替换数据库文件，重启 host（它在提供 HTTP 前照常 reconcile，写入的恢复事件不被关闭）；页面显示需要重新授权后运行 hoh web 并在同一浏览器上下文的新标签页打开打印的地址；等旧页面续接后恢复 R 并让它提交 5 条事件；(b) 经 M4 的重建路径（debug 接缝）递增派生索引的 generation 后翻页；(c) 以标明 stub 的拦截使下一次 SSE 返回 410 CURSOR_EXPIRED{snapshot_watermark}；索引重建期间另读一次页面；(d) 在单独的一组中以 M5-T05 的维护动作恢复该备份并重新授权",
      "then": "(a) 记重启后 409 响应时的已提交水位为 H（夹具静止，H 等于 409 之后立即读出的数据库最大 seq），且 120≤H<L；旧页面以新 token 发出的 SSE 请求带 Last-Event-ID=L，得到 409 CONFLICT 且 details={reason: cursor_ahead, watermark: H}；页面丢弃旧投影，加载快照（watermark H'，H'≥H）并以 after=H' 续接，显示重同步与原因；之后页面的可见块与 H' 的快照加其后事件得到的投影逐字段相同，旧投影中 seq 大于 H 的块不再出现；恢复后的 5 条事件各显示一次；(b) 翻页得到 410 CURSOR_EXPIRED 与顶层 snapshot_watermark，页面重取快照与页后锚点块仍在视窗内；(c) 页面按 snapshot_watermark 重同步，该子例的证据标为 stub；三种情况草稿都保留；(a)、(d) 中恢复点之后的旧活动、分析、用量与费用都不再显示，重新使用的 seq 显示新事件的值；(b) 重建期间得到 503 DB_BUSY 且 details.reason=index_rebuilding，页面显示“重建中”而不是空；(d) host_epoch 递增、旧 token 为 403 且 bad_token，重新授权后页面等于备份的期望状态，草稿保留；after 与 Last-Event-ID 两种形式的超前游标都得到 cursor_ahead，等于 H 的游标照常续接，两者矛盾时先得到原有的 409",
      "test_id": "TEST-059-03"
    },
    {
      "id": "AC-059-04",
      "given": "两个页面 A、B 附着同一 RUNNING 的 Run：A 以 web/ 的 e2e 构建加载（只有它带消费暂停接缝 holdApply/releaseApply，C24：暂停的只是把已收到的事件应用到投影，接收、排队、溢出关闭与续接仍是发布构建的同一代码），B 以发布构建加载；FakeAgent 脚本可按测试的指令提交给定条数与大小的事件",
      "when": "(a) 条数界限：A 调用 holdApply，host 提交 2100 条正文约 200 B 的事件，A 第一次溢出后调用 releaseApply；(b) 字节界限：A 再调用 holdApply，host 提交 300 条正文约 16 KiB 的事件（合计约 4.7 MiB，少于 2000 条），A 第一次溢出后调用 releaseApply；(c) 双客户端：A 不暂停，host 在 30 s 内提交 5000 条小事件，期间每 5 s 从 B 提交一次 SendInput；每个子例在 releaseApply（(c) 为最后一条事件提交）后至多等待 30 s；(d) A 不暂停，host 提交一条正文约 5 MiB 的事件与其后的 10 条小事件",
      "then": "(a)、(b) 各至少发生一次溢出，且 (a) 的第一次溢出发生在待应用队列将超过 2000 条时、(b) 的第一次发生在将超过 4 MiB 时；每次溢出时 A 关闭当时的 SSE、丢弃未应用的部分，下一个 SSE 请求带 Last-Event-ID=溢出时最后已应用的 seq，期间没有 getRun 快照请求（是续接，不是快照重同步）；诊断面板记录的队列最大值不超过 2000 条且不超过 4 MiB；三个子例都在 30 s 期限内使 A 已应用的 seq 集合等于数据库中该 Run 的事件 seq 集合，无重复；(c) B 在每条事件提交后 2 s 内显示它，B 的每个 SendInput 在 1 s 内得到 202，A 是否溢出不作要求；全程 host 的 RSS 增量不超过 64 MiB；(a)、(b) 溢出前后 A 上可见的用量等于期望表，补齐后最新职位的值正确；(c) 的 2 s 以外部时钟从已知的提交时刻量到 B 上指定的可见行；(d) 大事件显示为带 seq 的“未载入”占位，可有界取回且字节一致，其后 10 条事件都显示，没有因它重复关闭 SSE，队列仍不超过两种上限",
      "test_id": "TEST-059-04"
    },
    {
      "id": "AC-059-05",
      "given": "产品 host 以缺省配置在端口 P 上为夹具项目 X 运行，另有项目 Y 的夹具（[web] port 也为 P）；页面 A（Chromium）由 X 的 hoh web 打开并附着 RUNNING 的 Run，已应用到 seq=S，输入框中有草稿“继续核对”；X 与 Y 的模型、费用与时间标记互不相同，且两个 Run 的 run_id 相同；(c) 以 P 为缺省端口 8787 为前提（配置为其他端口时被占用即启动失败），在 M5-T08 的 VM 中运行，或先核对 8787 空闲，不空闲时该子例为前提缺失，不通过，也不停止占用者",
      "when": "(a) 同址：停止并重启 X 的 host（仍在 P 上），A 显示需要重新授权后，在 X 中运行 hoh web 并在同一浏览器上下文的新标签页打开打印的地址；(b) 换项目：停止 X 的 host，在 P 上启动 Y 的 host，在 Y 中运行 hoh web 并在新标签页打开；然后停止 Y 的 host，按 (a) 回到 X；(c) 换地址：停止 X 的 host，测试占用 P（接受 TCP 连接后立即关闭），重启 X 的 host，在 X 中运行 hoh web 并在新标签页打开，在 A 上触发“复制草稿”；(d) 原因区分（先于 (a)，host 未重启、A 的 token 有效）：以标明 stub 的 Playwright 路由拦截使 A 的下一个 /v1 请求得到 403 FORBIDDEN 且 details.reason=bad_authority，之后撤去拦截",
      "then": "每次重启后 host.json 的 token 与此前的都不同，旧 token 对新 host 的 /v1/runs 为 403；(a) 重启后 A 以旧 token 得到的第一个 403 的 details.reason=bad_token，A 在这个 403 之后显示需要重新授权，不再以旧 token 发请求，投影与草稿保留；新标签页打开后 A 采用新 token 并以 Last-Event-ID=它最后已应用的 seq 续接，最终 A 已应用的 seq 集合等于数据库中该 Run 的事件 seq 集合且无重复，草稿仍为“继续核对”；(b) Y 的授权消息带 Y 的 project_id，A 不采用（不以 Y 的 token 请求 X 的 Run 以外的任何数据），A 不显示 Y 的任何数据并保持需要重新授权；回到 X 后结果同 (a)；(c) hoh web 打印的地址的端口为 P2≠P；A 保持需要重新授权或不可达，复制得到的剪贴板文本为“继续核对”；P2 上的新页面可用；全程 token 不出现在任一页面的 localStorage、sessionStorage、cookie、IndexedDB、请求 URL 与 Referer 中，也不出现在 .hoh/ 下 host 的日志中；(d) A 不显示需要重新授权，显示用规范地址或相同端口转发打开的提示，撤去拦截后 A 的下一个 /v1 请求仍带原 token 且为 200，SSE 续接不缺 seq，该子例的证据标为 stub；X 的页面上任何时刻都没有 Y 的模型、费用或时间标记，重新授权前的旧值带过期标记，重新授权后等于 X 的期望表；返回的 projection.project_id 缺失、不同或 getRun 为 404 时都不采用；截图、日志与证据文件中没有 token",
      "test_id": "TEST-059-05"
    }
  ],
  "decisions": [
    "SSE 游标超过已提交水位是无效游标：409 CONFLICT 加 details.reason=cursor_ahead 与 watermark，不用 410；与 CR-028 对超过水位的分页游标按无效处理一致，SSE 的 410 在 v1 仍不可达（CR-031，C3）。",
    "页面事件队列上限 2000 条或 4 MiB，与 M4 客户端缓存上限（1000 个块描述、4 MiB 正文、2 个在途页）同一量级；溢出续接而不是重同步（CR-031，C15）；溢出以 e2e 构建的消费暂停接缝确定地触发，双客户端时延与 RSS 另作子例（CR-031，C24）。",
    "host 重启换 token；页面以同源 BroadcastChannel 从新打开的页面取得新 token，按 project_id 核对后采用；不持久化 token、不固定 token（CR-031，C21）；只有 details.reason=bad_token 的 403 触发重新授权（CR-031，C25）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-059 的场景（旧：只有 TEST-059-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-059-01",
    "requirement_id": "REQ-059",
    "acceptance_id": "AC-059-01",
    "check_id": "web-e2e",
    "fixture": "页面事件存储模块（web/ 的单元测试，在 web-e2e 检查中运行）+ 固定事件夹具 seq 1..200；另有真实 host、Chromium 与手写期望行的活动事实夹具",
    "steps": [
      "顺序送入",
      "分批并重复送入 50..80",
      "快照 100 加增量 101..200",
      "比较规范化投影与 DOM 文本"
    ],
    "pass_criteria": [
      "三种投影逐字段相同",
      "每个 seq 恰一次",
      "空隙无丢失诊断",
      "3 个未知 kind 各一个诊断块",
      "HTML 与控制字符为文本、无脚本执行",
      "真实 host 的两种到达次序下可见行等于手写期望",
      "迟到的旧 Attempt 事实不改变当前行"
    ],
    "observables": [
      "规范化投影导出",
      "诊断列表",
      "DOM 快照",
      "判定结果"
    ]
  },
  {
    "id": "TEST-059-02",
    "requirement_id": "REQ-059",
    "acceptance_id": "AC-059-02",
    "check_id": "web-e2e",
    "fixture": "debug 构建的产品 host（SSE 断开接缝）+ FakeAgent 每 50 ms 一条事件 + 两个 Playwright 页面",
    "steps": [
      "页面附着并记录 S",
      "关闭 SSE 并使 3 s 内重连失败",
      "写入草稿",
      "恢复并运行 20 s",
      "导出两页的已应用 seq 与数据库事件"
    ],
    "pass_criteria": [
      "断开期间显示重连与 S",
      "首次重连带 Last-Event-ID=S",
      "seq 集合与数据库一致、无重复无缺失、递增",
      "两页投影相同",
      "草稿保留、标记消失",
      "断开前、断开中与补齐后的模型、用量与最近活动等于期望表，旧值从不显示为当前"
    ],
    "observables": [
      "页面状态时间线",
      "SSE 请求头",
      "已应用 seq 导出",
      "events 导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-059-03",
    "requirement_id": "REQ-059",
    "acceptance_id": "AC-059-03",
    "check_id": "web-e2e",
    "fixture": "产品 host + Playwright 页面（同一浏览器上下文）+ Run 在 seq=120 暂停时停机离线复制的数据库文件 + M4 派生索引重建的 debug 接缝 + 标明 stub 的 SSE 410 拦截；M5-T05 的受支持备份；恢复点前后各自的手写期望值",
    "steps": [
      "用副本替换数据库并重启 host",
      "运行 hoh web 并在新标签页打开以重新授权",
      "记录 409 与其后读出的数据库最大 seq H",
      "恢复 R 并提交 5 条事件",
      "触发索引重建后翻页",
      "拦截 SSE 返回 410",
      "检查草稿",
      "重建期间读取页面",
      "以 M5-T05 的维护动作恢复备份并重新授权",
      "以 after 与 Last-Event-ID 各发一次超前、相等与矛盾的游标"
    ],
    "pass_criteria": [
      "120≤H<L，409 CONFLICT 且 details 为 cursor_ahead 与 watermark H",
      "页面以 H'≥H 的快照重同步，可见块与 H' 的投影一致，旧投影中 seq>H 的块不再出现，新事件各一次",
      "翻页 410 与顶层 snapshot_watermark，锚点仍在视窗",
      "stub 410 触发重同步且证据标为 stub",
      "草稿保留",
      "恢复点之后的旧值不再显示，重用的 seq 显示新值",
      "重建期间 503 index_rebuilding 且页面不显示为空",
      "恢复后 host_epoch 递增、重新授权后等于备份的期望状态",
      "超前为 cursor_ahead、相等照常、矛盾先得到原有的 409"
    ],
    "observables": [
      "HTTP 状态与错误体",
      "页面状态与可见块",
      "SSE 请求头",
      "stub 标记",
      "判定结果"
    ]
  },
  {
    "id": "TEST-059-04",
    "requirement_id": "REQ-059",
    "acceptance_id": "AC-059-04",
    "check_id": "web-e2e",
    "fixture": "产品 host + 按指令提交事件的 FakeAgent 脚本 + Chromium 页面 A（web/ 的 e2e 构建，带消费暂停接缝）与 B（发布构建）+ host RSS 采样",
    "steps": [
      "开始 RSS 采样",
      "holdApply 后提交 2100 条小事件，第一次溢出后 releaseApply",
      "holdApply 后提交 300 条约 16 KiB 的事件，第一次溢出后 releaseApply",
      "A 不暂停，30 s 内提交 5000 条事件并每 5 s 从 B 发送输入",
      "每个子例至多等待 30 s，导出队列读数、SSE 请求、已应用 seq、B 的显示时延与命令时延",
      "提交一条约 5 MiB 的事件与其后 10 条小事件"
    ],
    "pass_criteria": [
      "条数与字节两种界限各触发溢出，首次溢出发生在对应界限",
      "溢出后以 Last-Event-ID=最后已应用的 seq 续接，没有快照请求",
      "A 的队列最大值不超过 2000 条与 4 MiB",
      "每个子例 30 s 内 A 的 seq 集合与数据库一致无重复",
      "B 的显示时延不超过 2 s，B 的 202 不超过 1 s",
      "host RSS 增量不超过 64 MiB",
      "溢出前后可见用量等于期望表",
      "超大事件为带 seq 的占位、可有界取回、不引起重复关闭，其后 10 条都显示"
    ],
    "observables": [
      "诊断面板读数",
      "SSE 请求头",
      "已应用 seq 导出",
      "时延记录",
      "RSS 采样",
      "判定结果"
    ]
  },
  {
    "id": "TEST-059-05",
    "requirement_id": "REQ-059",
    "acceptance_id": "AC-059-05",
    "check_id": "web-e2e",
    "fixture": "两个夹具项目 X、Y（[web] port 都为 P）+ 产品 host + Playwright（Chromium，同一浏览器上下文、授予剪贴板权限）+ 占用端口的 TCP 监听器；X 与 Y 的 run_id 相同而模型、费用、时间标记不同；P 为缺省端口 8787，使用前核对空闲",
    "steps": [
      "A 由 X 的 hoh web 打开并写入草稿",
      "(d) 以标明 stub 的拦截使 A 的一个 /v1 请求得到 403 bad_authority，再撤去拦截",
      "重启 X 的 host，运行 hoh web 并在新标签页打开",
      "在 P 上换成 Y 的 host 并打开它的地址，再回到 X",
      "占用 P 后重启 X 的 host，运行 hoh web 并在新标签页打开，在 A 上复制草稿",
      "导出各 host.json 的 token、页面存储、网络日志、host 日志与已应用 seq"
    ],
    "pass_criteria": [
      "每次重启 token 都变，旧 token 403 且 reason=bad_token，A 在该 403 后进入需要重新授权",
      "bad_authority 的 403 不触发重新授权，原 token 继续使用（stub 子例）",
      "同址时 A 重新授权后续接，seq 集合与数据库一致无重复，草稿保留",
      "另一项目的授权不被采用，A 不显示其数据",
      "换地址时打印 P2，A 保持需要重新授权并可复制草稿",
      "token 不在存储、URL、Referer 与 host 日志中",
      "X 的页面从不出现 Y 的标记值",
      "projection.project_id 缺失、不同或 404 时不采用",
      "证据与日志中没有 token"
    ],
    "observables": [
      "host.json 前后",
      "页面状态时间线",
      "浏览器网络日志与存储导出",
      "剪贴板读数",
      "host 日志",
      "判定结果"
    ]
  }
]
```

#### REQ-060 多客户端操作（5 条 AC；实现：M6-T05（AC-060-01..03）与 M6-T07（AC-060-04、-05））

`contracts/requirements.json` 中 REQ-060 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-060-01；r2 分开“已证明过期”与“受理不明”两种重试，增加行为 6 与 AC-060-04、-05，并改正 AC-060-03 中以缺省值为改动的夹具，RF-005、-008）：

```json
{
  "id": "REQ-060",
  "category": "WEB",
  "priority": "P1",
  "milestone": "M6",
  "title": "多客户端操作",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "expected_revision校验；冲突明确；只有一写者，可读多个客户端",
  "behavior": [
    "多个 TUI 与 Web 客户端可以同时附着同一 host；每个项目只有一个 host 与一个数据库 writer（REQ-062），客户端只经 /v1 读写、不持有任何租约，客户端的数量、附着与关闭不影响执行（CONTRACT 第 13 条）。",
    "每个写命令带 expected_revision（Run 的 revision；ConfigureTeam 为团队配置的 revision）与 idempotency_key：revision 不符时返回 409 STALE_REVISION，current_revision 为存储中的值，什么也不写；ApproveSpec 的摘要不符为 409 SPEC_CONFLICT（CR-026）；同 key 同载荷的重放返回首次的 202 字节并带 Idempotent-Replayed: true，同 key 不同载荷为 409 KEY_REUSE（CR-003）。",
    "Web 的冲突处理：依据所见内容的决定（SetMode、ConfigureTeam、ApproveSpec、AnswerQuestion）遇到 STALE_REVISION 或 SPEC_CONFLICT 时不自动重提，页面显示冲突与对方已生效的值（当前模式与待生效模式、团队配置的差异、两个摘要），由用户重新确认；与所见无关的控制（PauseRun、ResumeRun、CancelRun）按 ADR-031 决定 9 的规则重读 revision 并以新的 idempotency_key 重提，直到同一等待窗口结束（与 CLI 相同）。SendInput 得到 409 STALE_REVISION 即已证明没有受理：重读 revision 后以新的 idempotency_key 提交（AC-010-02 的既有规则）；针对写者的输入若其代码来源已不成立（CANDIDATE_MISMATCH），不改写来源，由用户重新决定。Prompt 修订与团队配置同属依据所见内容的决定。",
    "响应丢失（连接在提交后断开或超时）时，受理与否不明，Web 以同一 idempotency_key 与同一载荷重试至多 3 次（间隔 1 s、2 s、4 s），不生成新 key；得到 202（首次或重放）之前页面显示“提交中”，成功只显示一次。",
    "各客户端由同一事件流收敛：一个客户端的写入只经已提交的事件反映到其他客户端，客户端不乐观地显示尚未被事件确认的结果（docs/05：UI 绝不能先显示事实成功）。",
    "设置与 Prompt 的多客户端编辑（C28）：TUI 的 /team、/model 与设置页、Web 的 Settings 对同一意图产生同一种命令与同样的规范化载荷；各客户端显示当前、待生效与自己草稿三者，草稿在冲突后保留；运行中的 Attempt 不受任何一端的编辑影响，只有之后符合条件的 Attempt 使用获胜的修订；验收核对的是实际派发的 Attempt 与它收到的输入，不只看编辑器的响应。"
  ],
  "failure_modes": [
    "两个客户端以同一 revision 并发写：恰一个 202，另一个 409 STALE_REVISION，数据库中只有一次变更。",
    "重试时载荷被改动：409 KEY_REUSE，页面显示为错误，不改用新 key 自动提交。",
    "host 在提交之后、响应之前崩溃：重启后同 key 的重试得到首次的结果，不重复生效。",
    "503 DB_BUSY、DB_FULL 或 STORAGE_LOW_SPACE（CR-028）：页面保留草稿并显示原因，只对 retryable=true 的提示重试。",
    "粘贴的多行文字、控制字符或未知的斜杠命令：不安排任何团队或 Prompt 修改，文字留在输入框中。",
    "覆盖文件在 host 之外被改动后以旧基准保存：409 STALE_REVISION，不覆盖该文件，显示文件当前的摘要与差异。"
  ],
  "doc_refs": [
    "docs/03-ux.md",
    "docs/04-architecture.md",
    "docs/05-data-api.md",
    "docs/adr/ADR-016.md",
    "docs/adr/ADR-031.md",
    "contracts/openapi.json",
    "contracts/protocol.schema.json"
  ],
  "acceptance": [
    {
      "id": "AC-060-01",
      "given": "Run R 为 RUNNING、模式 BUILD、revision r；TUI 在 PTY 中附着 R，Web 页面 A、B 附着 R",
      "when": "TUI（/plan，切到 PLAN）与页面 A（选 AUTO）以同一 expected_revision=r 在同一时刻提交 SetMode，页面 B 只观看；随后页面 A 以已过期的 revision 提交 PauseRun；两个 SetMode 的获胜方另以先后提交各固定一次",
      "then": "两个 SetMode 中恰一个得到 202，另一个得到 409 STALE_REVISION 且 current_revision 为存储中的值；数据库中只有获胜方的一次模式变更事件；失败方不自动重提并显示冲突与当前的模式与待生效模式；TUI 与两个页面最终显示相同的模式与待生效状态；PauseRun 经重读后恰被接受一次（一个 run.pause_requested）；全程只有一个 hoh __host 进程；两种获胜顺序下，TUI 与两个页面从提交到安全点显示的生效模式与待生效模式都等于期望表",
      "test_id": "TEST-060-01"
    },
    {
      "id": "AC-060-02",
      "given": "debug 构建的 host 的“提交后丢弃连接”接缝（ADR-016 决定 11 的 HostHooks）对页面的下一个命令生效；Run R 为 RUNNING",
      "when": "页面提交 SendInput“继续核对”，连接在提交后被丢弃，页面按规则重试；随后测试以同一 idempotency_key、不同的文本直接提交一次",
      "then": "页面的重试带同一 idempotency_key 与同一载荷，得到 202、带 Idempotent-Replayed: true，响应正文与 commands.result_json 逐字节相同；commands 一行、input_queue 一行、该输入的接受事件一条；页面只显示一次成功；改了文本的提交返回 409 KEY_REUSE，数据库不变；该输入按 ID、职位与 epoch 依次显示 QUEUED、DELIVERED、APPLIED 或明确的拒绝原因，受理与完成是两种不同的显示；重放不增加用量或活动，也不改变最近活动时间；另一组中 SendInput 得到 409 STALE_REVISION 时以新 key 提交并恰被接受一次",
      "test_id": "TEST-060-02"
    },
    {
      "id": "AC-060-03",
      "given": "团队配置 revision t；Run R 有待批的规格修订（spec_approval 问题，摘要 S2）；页面 A、B 都显示 Settings 与 Specs；qa 的初始绑定显式为 claude（不取缺省值 pi）",
      "when": "页面 B 先把 qa 改为 pi（ConfigureTeam，被接受）；页面 A 随后以 revision t 把 qa 改为 codex；用户在工作树中改一份规格 Markdown 并重新生成索引（摘要 S3）后，页面 A 以 S2 批准【OPEN — owner decision OQ-M6-1：该批准由本机的真实用户来源提交；来源先于摘要判定，来源不是 user 时得到的是 403 SPEC_APPROVAL_NOT_USER，不能以它代替本条的 409】【PROPOSED, pending owner：页面 A 是检查自己拉起的浏览器，它以 S2 的批准只作为拒绝对照：来源为 marker、ancestor_marker 或 attempt_cgroup，得到 403 SPEC_APPROVAL_NOT_USER 且 details.reason 等于该来源，不进入摘要比较，没有新修订。本条的 409 由同一 host 上可单独归属的真实用户路径取得：一个人在 host 所在机器的键盘前自己运行 hoh web，S3 生成之前在自己打开的浏览器中显示 Specs（S2），S3 生成之后以键盘批准，得到本条 then 所写的 409 SPEC_CONFLICT；两个摘要与重新加载 Specs 在该页面上核对。这一步记为 runbook 步骤，写明操作者、时间、浏览器与版本、候选；host 侧来源为 user 的证据就是越过来源判定之后的这个 409；没有人执行时为 NOT_RUN，不算通过。去掉标记、更换父进程、伪造或由检查自身发起的结果都不算。这一写法在所有者决定之前不满足 r1 的子句】",
      "then": "页面 A 的 ConfigureTeam 返回 409 STALE_REVISION 且 current_revision=t+1，页面显示当前绑定 qa→pi 与自己改动的差异，没有覆盖；批准返回 409 SPEC_CONFLICT 且 details 含 expected=S2 与 actual=S3，没有新修订，页面显示两个摘要并重新加载 Specs；team_revisions 只多了 B 的一行；B 的改动在 checkpoint 之前只改变团队 revision，Run 中 qa 的生效绑定与 epoch 不变，之后才为 pi 与 epoch+1；两个页面显示的差异逐行等于手写的期望，A 的草稿保留",
      "test_id": "TEST-060-03"
    },
    {
      "id": "AC-060-04",
      "given": "Run R 为 RUNNING，各职位的初始绑定、模型与 fallback 显式设为非缺省值，团队 revision=t，developer 的 Attempt A1 运行中；TUI 在真实 PTY 中附着 R；另一客户端以 web/ 生成的 API 客户端提交与 Web Settings 相同的命令；差异与结果的期望表由人手写出",
      "when": "在 TUI 中依次经 /team 与 /model 修改 developer 的 Agent、模型、职责覆盖与两级 fallback 的次序，并新增一个自定义职位：每项先看差异、取消一次、再提交；再提交三个非法改动（未注册的 Agent、删除 qa、未知的键）；两端以同一 revision 对 developer 提交不同的模型；粘贴一段多行文字并输入一个未知的斜杠命令；最后让 A1 结束并派发后继",
      "then": "每项在 PTY 中显示的差异逐行等于期望表，取消不产生命令；每个合法改动恰一条 ConfigureTeam，团队 revision 各加一，规范化载荷与 Web 的同一意图相同，/team 与 /model 得到同一种命令；非法改动返回 400 并给出键路径，revision 与全部 epoch 不变；并发的一组恰一个 202，另一端 409 STALE_REVISION，显示当前 revision 与差异并保留草稿，不自动重提；A1 全程使用旧绑定，后继实际使用的 Agent、resolved_model、职责覆盖、fallback 次序与 epoch 等于获胜的配置；粘贴与未知命令没有安排任何修改",
      "test_id": "TEST-060-04"
    },
    {
      "id": "AC-060-05",
      "given": "Web 页面 A 与 TUI 的设置编辑器（PTY）打开 developer 的同一份 project 层覆盖（修订 p、摘要 D1），developer 的 Attempt A1 运行中并记录它的模型与 D1；两份合成预览由人手写出",
      "when": "两端各编辑并预览不同的内容，各取消一次，再编辑并同时保存；失败的一端重新打开编辑器；A 断开并重连一次；让 A1 结束并派发 A2；另一组中先在 host 之外改动覆盖文件，再以旧基准保存；再一组中后继的激活失败",
      "then": "两份预览各等于手写的合成文本；恰一次保存被接受，另一端 409 STALE_REVISION，显示当前修订、摘要与差异，草稿仍在，没有静默覆盖；prompt_revisions 只多一行，命令恰接受一条；A1 保留旧模型与 D1，只有 A2 使用获胜的修订，以 A2 实际收到的输入与它的身份作证；重开与重连之后两端显示相同；在 host 之外改动过的文件没有被覆盖；激活失败时 role_epoch 不前进，旧绑定继续有效",
      "test_id": "TEST-060-05"
    }
  ],
  "decisions": [
    "过期写的重提规则按意图分两类：依据所见内容的决定不自动重提，控制命令按 ADR-031 决定 9 重读重提（CR-031，C17）；与 CR-028 中 TUI 对 SetMode 的 409 不自动重发一致；SendInput 的 409 按 AC-010-02 的既有规则处理（r2）。",
    "AC-060-04 的 TUI 一侧在 tui-pty 检查中以真实 PTY 验收，浏览器一侧的配对证据是同一候选上的 TEST-058-03；两者缺一，M6-T04 不能把 AC-060-04 记为通过（CR-031 r2，RF-002、-005）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-060 的场景（旧：只有 TEST-060-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-060-01",
    "requirement_id": "REQ-060",
    "acceptance_id": "AC-060-01",
    "check_id": "web-e2e",
    "fixture": "产品 host（FakeAgent）+ TUI 在 PTY 中附着 + 两个 Playwright 页面",
    "steps": [
      "记录 revision r",
      "TUI 与页面 A 同时以 r 提交 SetMode",
      "页面 B 观看",
      "页面 A 以过期 revision 提交 PauseRun",
      "导出命令、事件与三个客户端的显示"
    ],
    "pass_criteria": [
      "恰一个 202、一个 409 STALE_REVISION 且 current_revision 正确",
      "只有一次模式变更事件",
      "失败方不重提并显示冲突",
      "三个客户端显示一致",
      "PauseRun 恰被接受一次",
      "只有一个 host 进程",
      "两种固定的获胜顺序下三个客户端的生效与待生效模式等于期望表"
    ],
    "observables": [
      "HTTP 响应",
      "commands 与 events 导出",
      "TUI 屏幕文本",
      "页面状态",
      "进程表",
      "判定结果"
    ]
  },
  {
    "id": "TEST-060-02",
    "requirement_id": "REQ-060",
    "acceptance_id": "AC-060-02",
    "check_id": "web-e2e",
    "fixture": "debug 构建的产品 host（提交后丢弃连接的接缝）+ Playwright 页面",
    "steps": [
      "启用接缝",
      "页面提交 SendInput",
      "观察页面的重试",
      "同 key 改文本直接提交",
      "导出 commands、input_queue 与事件"
    ],
    "pass_criteria": [
      "重试同 key 同载荷",
      "202 带 Idempotent-Replayed 且正文与 result_json 相同",
      "各表恰一行、接受事件一条",
      "页面只显示一次成功",
      "改载荷 409 KEY_REUSE 且数据库不变",
      "输入状态按 ID 依次显示，受理与完成分开",
      "重放不改变用量与最近活动",
      "409 STALE_REVISION 的输入以新 key 恰被接受一次"
    ],
    "observables": [
      "浏览器网络日志",
      "响应头与正文",
      "表导出",
      "页面状态",
      "判定结果"
    ]
  },
  {
    "id": "TEST-060-03",
    "requirement_id": "REQ-060",
    "acceptance_id": "AC-060-03",
    "check_id": "web-e2e",
    "fixture": "产品 host + 待批规格修订的夹具项目 + 两个 Playwright 页面；qa 的初始绑定显式为 claude；手写的差异",
    "steps": [
      "页面 B 提交 ConfigureTeam",
      "页面 A 以旧 revision 提交 ConfigureTeam",
      "改规格 Markdown 并重新生成索引",
      "页面 A 以旧摘要批准",
      "（PROPOSED, pending owner）页面 A 的批准作为拒绝对照；一个人在 host 所在机器的键盘前，用自己打开的浏览器以旧摘要批准，记为 runbook 步骤",
      "导出 team_revisions 与 specs"
    ],
    "pass_criteria": [
      "ConfigureTeam 409 STALE_REVISION 且 current_revision=t+1，页面显示差异",
      "批准 409 SPEC_CONFLICT 且含两个摘要，无新修订",
      "页面重新加载 Specs",
      "team_revisions 只多一行",
      "checkpoint 之前 qa 的生效绑定不变，之后为 pi 与 epoch+1",
      "两页的差异等于手写期望，A 的草稿保留",
      "批准的来源为 user 时才得到 SPEC_CONFLICT（OPEN — owner decision OQ-M6-1）",
      "（PROPOSED, pending owner）页面 A 的批准是 403 SPEC_APPROVAL_NOT_USER，reason 等于它的来源，无新修订",
      "（PROPOSED, pending owner）真实用户路径得到 409 SPEC_CONFLICT，含 S2 与 S3，无新修订；没有人执行时为 NOT_RUN",
      "在所有者决定之前，PROPOSED 各项通过不等于 r1 子句通过"
    ],
    "observables": [
      "HTTP 响应",
      "页面状态",
      "表导出",
      "判定结果"
    ]
  },
  {
    "id": "TEST-060-04",
    "requirement_id": "REQ-060",
    "acceptance_id": "AC-060-04",
    "check_id": "tui-pty",
    "fixture": "产品 host（FakeAgent 记录实际启动的 Agent、模型与 Prompt）+ 真实 PTY 中的 TUI + web/ 生成的 API 客户端 + 显式的非缺省初始绑定 + 手写期望表；浏览器一侧的配对证据为同一候选的 TEST-058-03",
    "steps": [
      "经 /team 与 /model 依次修改五项，每项先取消再提交",
      "提交三个非法改动",
      "两端以同一 revision 提交不同模型",
      "粘贴多行文字并输入未知斜杠命令",
      "结束 A1 并派发后继",
      "导出 commands、team_revisions、attempts 与 PTY 屏幕"
    ],
    "pass_criteria": [
      "PTY 中的差异逐行等于期望表，取消无命令",
      "每个合法改动一条 ConfigureTeam，载荷与 Web 的同一意图相同",
      "非法改动 400 带键路径，revision 与 epoch 不变",
      "并发恰一个 202、一个 409，草稿保留、不重提",
      "A1 用旧绑定，后继的实际 Agent、模型、覆盖、fallback 与 epoch 等于获胜配置",
      "粘贴与未知命令不安排修改"
    ],
    "observables": [
      "PTY 屏幕与设备身份",
      "命令与修订导出",
      "FakeAgent 的启动记录",
      "判定结果"
    ]
  },
  {
    "id": "TEST-060-05",
    "requirement_id": "REQ-060",
    "acceptance_id": "AC-060-05",
    "check_id": "web-e2e",
    "fixture": "产品 host（FakeAgent 记录收到的 Prompt）+ Playwright（Chromium）+ PTY 中的 TUI 设置编辑器 + 手写的两份合成预览 + 外部改动与激活失败两组",
    "steps": [
      "两端编辑、预览、取消",
      "两端同时保存不同内容",
      "失败一端重开编辑器，页面 A 断线重连",
      "结束 A1 并派发 A2",
      "在 host 之外改动文件后以旧基准保存",
      "后继激活失败的一组",
      "导出 commands、prompt_revisions、attempts 与文件摘要"
    ],
    "pass_criteria": [
      "两份预览等于手写文本",
      "恰一次保存被接受，另一端 409 并显示修订、摘要与差异，草稿保留",
      "prompt_revisions 只多一行",
      "A1 为旧模型与 D1，A2 实际收到获胜修订",
      "重开与重连后两端相同",
      "外部改动的文件未被覆盖",
      "激活失败时 epoch 不前进"
    ],
    "observables": [
      "页面与 PTY 文本",
      "HTTP 响应",
      "FakeAgent 收到的 Prompt",
      "表与文件摘要",
      "判定结果"
    ]
  }
]
```

#### REQ-065 Git集成与交付（5 条 AC；实现：M6-T06）

`contracts/requirements.json` 中 REQ-065 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-065-01；第 2 稿改写行为 2、6 与 AC-065-01、-02、-04，CR31D-02、-03、-08；第 3 稿改写行为 2、6、两条失败模式、决定与 AC-065-04，增加一条失败模式，CR31D-50、-51、-54；r2 承接 docs/24 的九条 Git 教训 L01–L09、发布证据契约与交付事件的登记，给五条 AC 各追加子句，RF-004、-009）：

```json
{
  "id": "REQ-065",
  "category": "RELEASE",
  "priority": "P1",
  "milestone": "M6",
  "title": "Git集成与交付",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "分支候选、PR/CI可选；merge后重新绑定最终SHA；无remote本地release可验收",
  "behavior": [
    "工作分支：Run 的第一个写 Attempt 准备时，Runtime 写 run.work_branch{branch, base_branch, base_commit}。HEAD 在分支 B 上时工作分支就是 B，HoH 不切换用户的分支；HEAD 游离、或 [git] delivery=\"pr\" 而 B 就是 PR 的目标分支时，Runtime 在当前提交上新建并切换到 hoh/run-<run_id 的前 12 个十六进制字符>（git switch -c，保留未提交的改动；无法切换时提问），记为该 Attempt 的 effect（C10）。目标分支为 [git] base，未配置时为 B。之后每个写 Attempt 派发前核对 HEAD 在工作分支上；不在时不派发，Run 以 NEED_DECISION 提问（问题原因 work_branch_moved：回到工作分支后继续，或取消）。由 Runtime 登记的恢复（REQ-044：失败引用加上以 CAS 把工作分支前移到新的恢复提交）不算用户切走，恢复提交照常重新冻结与验证。",
    "候选绑定分支，两类候选（C23）：工作分支候选从用户工作树冻结（REQ-052 的清洁规则不变：有未提交或未跟踪的文件即拒绝，被 git 忽略的文件不在此列），commit 必须是工作分支的头，candidate.frozen 的载荷加 {branch: 工作分支, source: \"work_branch\"}；最终交付候选只在 PR 交付观察到合并后按行为 6 产生，commit 是目标分支上的最终提交 F，从项目树之外的核验 checkout 冻结、对象写进项目的对象库，载荷为 {branch: 目标分支, source: \"merged\", pr_url, pr_head, checkout}。本地交付与 PR 头的验证只用工作分支候选。branch、source、pr_url、pr_head 与 checkout 是 candidate.frozen 的增加项：它原有的 commit、tree、spec、superseded、source_path 与冻结 diff 的来源和工件（CR-060）全部保留，diff 仍是自最早写者起点的累计补丁，不取 commit 的父提交。",
    "本地交付（[git] delivery=\"local\"，缺省，C6）：Run 的最终候选在一个持久的发布验证 V 下通过（REQ-056，CR-031 第 2a 节）后，Runtime 写 delivery.completed{mode: \"local\", branch, commit, tree, candidate_id}，releases 行绑定该候选；不 push、不调用 gh、不增删 remote、不改其他分支的引用；没有 remote 的仓库照样完成（docs/11）。",
    "PR 交付（[git] delivery=\"pr\"；[git] remote 缺省为 origin，须指向 github.com；PATH 中有 gh 且 gh auth status 成功）：最终候选通过发布验证后，Runtime (a) 以 git push <remote> <工作分支> 推送（不带 --force、--force-with-lease，从不推送目标分支）；(b) 先以 gh pr list --head <工作分支> --state all 按 run 标记（PR 正文中的 hoh-run: <run_id>）查找已有 PR，没有才 gh pr create --base <目标分支> --head <工作分支>；(c) Run 进入 WAITING_EXTERNAL（resume_state 为当时的状态），轮询 PR 与 CI 的状态（间隔 30 s 起加倍，至多 600 s；常量）。每个外部操作是交付 Attempt 的一条 effect（PREPARED→STARTED→OBSERVED→COMMITTED，REQ-041）；重启后按远端引用与 run 标记核对，不重复推送或建 PR（docs/07 §5），无法确认的为 UNKNOWN_EFFECT 并交诊断。",
    "CI 可选：PR 没有检查时不等待；有检查时等全部结束；任一失败时写 Issue（severity high，fingerprint ci:<检查名>，绑定 PR 头的候选）并唤醒 Commander，交付停止直到出现新的候选；CI 全部成功不等于合并。采信 CI 之前核对它测的是什么（L06）：记录 PR 的 head、目标分支当时的头与该次运行实际测试的合并父提交；PR 重新打开、目标前移、父提交过期或读不到时，旧结果不算当前证据，等待刷新后的运行。没有配置检查、尚未出现、缺少要求的平台、失败是四种不同的显示，缺少的不算通过。",
    "合并后重新绑定最终 SHA：HoH 不合并 PR（C7）。观察到 PR 已合并后，Runtime 取得并核对最终提交 F（merge 提交、squash 或 rebase 合并产生的新提交），再冻结最终交付候选 C'（C23、C26）：(a) git fetch --no-tags --no-write-fetch-head --refmap= <remote> +refs/heads/<目标分支>:refs/hoh/delivery/<run_id>/base：只写 refs/hoh/ 下 HoH 自己的这一个引用，不改用户的分支、refs/remotes/、refs/tags/、.git/FETCH_HEAD、HEAD、index 与工作树；(b) 核对：gh pr view 报告 state=MERGED、mergeCommit=F、baseRefName 等于 run.work_branch 当前记录的目标分支，且 F 是取得的目标分支头的祖先或其本身；第一次不符时不冻结、不提问，等待一个轮询间隔（30 s）后重做一次 (a) 与 (b)；仍不符则 Run 以 NEED_DECISION 提问（delivery_merge_unverified），列出每个不符项（字段、forge 报告的值、本地核对的值）与三个选项：再次取得并核对（重做一次 (a) 与 (b)，通过即继续，仍不符再提同一问题）、改为本地交付（不再观察这个 PR，以已通过发布验证的 PR 头候选按行为 3 完成本地交付）、取消（Run 取消，不绑定 release）；(c) 核验 checkout V：先登记确切路径 <运行目录的根>/<project_id>/delivery-<run_id>-<F 的前 12 个十六进制字符>/（与验证者的运行目录同根、在项目树之外，ADR-028 决定 6），登记在创建之前提交并同时取得 V 的进程内持有；运行目录清扫器（host 启动时与每个 tick）保留存活的交付 Attempt 登记而未注销的 V，并在列出目录之后、删除每一项之前核对持有，所以从创建之前到冻结返回、V 上的文件操作结束，V 都不会被清扫（C27）；再以 git clone --shared --no-checkout 项目、git checkout --detach F 建立，V 的 .hoh/ 被 git 忽略，其中的 environment.json 是项目 .hoh/environment.json 的逐字节副本；任何写者与 Agent 都不在 V 中运行；(d) 以 V 为 checkout、V 的 .hoh/ 为状态目录、项目为对象库的根调用同一个冻结驱动（REQ-052 的清洁规则、状态守卫与 environment 规则不变）：清单 commit=F、tree 为 F 的 tree、environment 为 .hoh/environment.json（摘要等于项目的环境描述）；导出与冻结的输入都写进项目的 .hoh/objects/，candidates.source_path 为导出的对象路径（ADR-027 决定 4）；candidate.frozen 的载荷为 {branch: 目标分支, source: \"merged\", pr_url, pr_head, checkout: V}；(e) 冻结返回（冻结或被拒）后立即按登记的确切路径删除 V，之后才注销登记、释放持有；V 中没有 HoH 的对象，删除它不影响候选的导出与冻结的输入；(f) 在 C' 上运行完整的发布验证：验证者照常在各自的运行目录中从项目的对象与 F 检出，不复用 PR 头候选的任何证据，即使 tree 相同（docs/07 §6、§7，C18），也不以任何一次 CI 代替；它是 C' 上新的发布验证 V'，全部 required 记录都属于 rel(C',V')，releases、发布 manifest 与 run.result 在同一事务中关联（AC-056-06）；release 绑定或 Run 结束后删除 refs/hoh/delivery/<run_id>/ 下的引用。用户工作树的 HEAD、分支与文件在整个过程中不变。通过后 releases 行与 delivery.completed{mode: \"pr\", pr_url, merged_commit: F, candidate_id} 绑定 C'，Run 才能 COMPLETED；PR 头候选的证据保留为历史。最终交付候选的验证失败：写 Issue（绑定该候选）并唤醒 Commander，Run 不 COMPLETED，修复在工作分支上按行为 7 先 merge 目标分支再进行，并产生新的 PR。PR 被关闭而未合并：NEED_DECISION（delivery_pr_closed：重新打开后继续、改为本地交付或取消）。",
    "目标分支前移与改目标：PR 落后于目标分支，或 PR 的目标被改为另一分支时，Runtime 在持有写者租约、工作树干净、HEAD 在工作分支上时 fetch，并把目标分支 merge 进工作分支（新提交，第一父为原分支头）；不 rebase、不改写已推送的提交、不 force push（docs/24 第 5 节；未推送过的工作分支也用 merge，一条规则，C8）；推送前先对合并结果运行项目配置的全目标编译或静态检查（L08；Rust 项目为 cargo clippy --all-targets），失败即停，不启动完整检查，也不以它满足任何检查；推送后在新提交上冻结候选并重新验证（完整检查，L07），旧候选不再是交付候选。目标分支上新增了整树门禁时，合并后先更新该门禁所需的清单并重新验证，清单的每一处扩大都列出理由，不静默放宽（L03）。merge 冲突：git merge --abort，HEAD 与工作树回到 merge 之前，不推送，Run 以 NEED_DECISION 提问（delivery_conflict，列出冲突路径）。",
    "只用 git 与 gh 的 argv（不经 shell，docs/04）；不读写凭证，认证由 git 与 gh 自己的配置负责；hoh doctor 报告 git 与 gh 的版本与 gh auth status 的结论，不输出凭证。",
    "派发修复之前先查重（L01、L02）：CI 失败需要修复时，先读目标分支的最新提交与排队中的改动，按受影响的行或失败指纹查找已有的修复，并把查过的提交与匹配写进任务简报。已有匹配的修复时只安排同步与重新验证，不再派发写任务；没有匹配、或查询结果已过期时重新查询后再决定。多个分支因同一上游原因失败时，只有一个修复负责人与一个阻塞项，其他分支暂缓改动该依赖，修复合入并验证后各自恢复。",
    "可合并性（L09）：PR 建成后立即读取 forge 报告的可合并状态（含变基合并是否可用的字段），区分尚未算出与明确拒绝。明确拒绝时（例如提交过多）提出拆分建议：拆成几个可审查的 PR，最后一个的 tree 等于已审查的 tree，并保留历史；不改写已推送的提交。按读到的字段判断，不以提交数量推断。",
    "交付事件的登记（RF-009）：run.work_branch、delivery.completed 与每个 delivery.* 都登记在受编译检查的事件种类表中，写明时间线层级（REQ-013、AC-013-04）；未登记的种类不得产生。"
  ],
  "failure_modes": [
    "delivery=\"pr\" 而 gh 缺失：Run BLOCKED(BLOCKED_CAPABILITY)；gh 未认证：BLOCKED(BLOCKED_AUTH)；问题给出“修好后继续”或“改为本地交付”，不自动降级为本地交付。",
    "推送被拒（远端工作分支有本地没有的提交）：不 force；fetch 后按 merge 规则产生新提交与新候选。",
    "推送或建 PR 期间 kill -9：重启后 STARTED 的 effect 按远端核对（远端分支已是该提交、按标记找到 PR 即采用而不重做；确认远端没有该效果才执行），无法确认的（例如 forge 查询失败）为 effect UNKNOWN、交付 Attempt UNKNOWN_EFFECT 并交诊断，不盲目重做（REQ-041）。",
    "合并后的 F 核对不符（PR 不是 MERGED、mergeCommit 不在取得的目标分支中、目标分支名不符）：等待 30 s 后再取得并核对一次；仍不符才不冻结最终交付候选，NEED_DECISION（delivery_merge_unverified：再次取得并核对、改为本地交付或取消）。",
    "核验 checkout 存在期间 host 被 kill -9：重启后清扫器按未注销的登记保留 V，交付的恢复按登记的确切路径删除遗留的 V 并注销登记，再从行为 6 (a) 重做；同一内容在同一 Run 中再冻结得到同一个候选，不产生第二个。",
    "工作分支候选冻结时用户有普通未跟踪文件：REQ-052 拒绝冻结，HoH 不提交、不删除、不忽略该文件，Run 不能以它完成；用户删除、提交或忽略它之后才能继续。",
    "工作分支被用户切走或删除：不派发写 Attempt，以 work_branch_moved 提问。",
    "delivery=\"local\" 时完全不触网，有无 remote 都一样。",
    "CI 记录的父提交不是当前的目标分支头：显示“CI 已过期”，不进入等待合并，也不作为任何候选的证据。",
    "F 的任一 required 检查结果丢失、账本断链或收取未了结：该次发布不提交，PR 头的证据不能代替（CR-031 第 2a 节）。"
  ],
  "doc_refs": [
    "docs/04-architecture.md",
    "docs/07-algorithms.md",
    "docs/11-deployment.md",
    "docs/12-user-guide.md",
    "docs/14-resilience.md",
    "docs/24-dev-lessons-to-product.md",
    "contracts/sql/001_initial.sql",
    "docs/adr/ADR-028.md",
    "config/hoh.example.toml"
  ],
  "acceptance": [
    {
      "id": "AC-065-01",
      "given": "三个没有 remote 的夹具 git 仓库：G1 的 HEAD 在分支 feature、工作树干净，另有用户文件 notes.local，它由 .git/info/exclude 忽略（不改任何已跟踪文件）；G2 的 HEAD 游离、工作树干净；G3 同 G1，但另有一个未被忽略的用户未跟踪文件 notes.txt；PATH 中的 gh 是记录调用的垫片；产品 host 与 FakeAgent 可把 BUILD Run 跑到 COMPLETED（含发布验证），FakeAgent 不触碰 notes.local 与 notes.txt",
      "when": "在 G1、G2 各运行一个 Run 直到 COMPLETED；在 G3 运行同样的 Run 直到它不再派发写 Attempt；前后导出全部引用（git for-each-ref）、git remote -v 与用户文件的 sha256",
      "then": "G1：run.work_branch 的 branch=feature，没有新分支，候选 commit 是 feature 的头，candidate.frozen 的 source=work_branch，releases 行绑定该候选，delivery.completed 的 mode=local、branch=feature、commit 为候选 commit；notes.local 字节不变，未被跟踪，也不在任何提交中；G2：新建 hoh/run-<run_id 前 12 位> 并在其上提交；G1、G2 的 git remote -v 前后为空，gh 垫片被调用 0 次，没有 push，引用导出前后只有工作分支变化；G3（反例，REQ-052 不变）：每次冻结都被拒且拒绝原因列出 notes.txt，candidates 行数为 0，没有 delivery.completed 与 releases 行，Run 不是 COMPLETED；notes.txt 字节不变、未被跟踪、不在任何提交中，.gitignore 与 .git/info/exclude 不变；releases 行与 delivery.completed 引用同一个发布验证 V，V 的成员只有 rel(C,V)；该候选上有一次未了结的收取或 RESULT_UNKNOWN 的执行时不产生 releases 行；candidate.frozen 仍含 commit、tree、spec 与 diff 来源，run.work_branch 与 delivery.completed 在时间线上按登记的层级显示",
      "test_id": "TEST-065-01"
    },
    {
      "id": "AC-065-02",
      "given": "夹具仓库的 origin 是形如 https://github.com/o/r.git 的地址，经 git 的 url.<path>.insteadOf 指向本地 bare 仓库；PATH 中的 git 是记录每次 argv 后转调真实 git 的垫片，gh 是按录制的 gh JSON 字段形状实现的假 forge（记录每次 argv，可设为查询失败）；debug 构建的 host 有交付屏障接缝：在指定 effect 已为 STARTED 而外部调用之前，或外部调用已返回成功而 OBSERVED 尚未提交时停住并通知测试；[git] delivery=\"pr\"、base=main，工作分支 feature；Run 的最终候选 C 已通过发布验证；交付屏障接缝另有最终交付候选的两处：V 已建成而冻结之前（B1），冻结已返回而删除 V 之前（B2）；debug 构建的清扫接缝让测试在 runner 的 tick 之外触发一次清扫（与 tick 调用同一个清扫函数、同一个读者，在自己的线程上执行，所以交付是否在 tick 中推进都不受影响），并可让该次清扫在读出保留集合之后、列出目录之前停住，直到测试放行；测试可在 <运行目录的根>/<project_id>/ 下放置不属于任何 Attempt 的哨兵目录，每次清扫都应删除它（证明清扫确实执行）；(f)、(g) 中假 forge 以 merge 提交 F 合并该 PR",
      "when": "七次独立运行。(a)–(e) 各在一个屏障处对 host kill -9 并重启，直到 PR 建成或 Run 停下：(a) push 的外部调用之前；(b) push 已在 bare 仓库生效、OBSERVED 未提交；(c) gh pr create 之前；(d) forge 已建成 PR、OBSERVED 未提交；(e) 同 (d)，但重启后 forge 的查询（gh pr list）返回失败。(f) 跨 tick：PR 合并之前，测试触发一次在读出保留集合之后停住的清扫 S0（它的保留集合在 V 的登记提交之前读出）；之后假 forge 合并 PR，交付取得、核对并建成 V 后停在 B1，再放行 S0（它的目录列表中有 V 而保留集合中没有）；之后在 B1 与 B2 各两次放一个哨兵并触发一次清扫，再放行交付，直到 C' 进入发布验证后再放一个哨兵并触发一次清扫。(g) 重启：交付停在 B1 时对 host kill -9 并重启（host 启动时照常清扫），直到 C' 进入发布验证后再放一个哨兵并触发一次清扫",
      "then": "(a)–(d)：bare 仓库中 feature 指向 C 的提交，main 未被推送，所有 git push 都不带 --force 或 --force-with-lease；(a) 重启后 git push 恰执行一次；(b) 重启后不再执行 git push（远端分支已是该提交即采用）；(c) gh pr create 恰被调用一次；(d) 重启后按标记的 gh pr list 找到已建的 PR 并采用，gh pr create 总共恰一次，forge 上只有一个 PR；每个 gh pr create 之前都有按标记查找的 gh pr list；PR 正文含 hoh-run: <run_id>；push 与 create 两条 effect 为 COMMITTED，create 那条的 external_ref 为 PR 地址；没有 UNKNOWN；Run 为 WAITING_EXTERNAL；(e)（反例）：create 那条 effect 为 UNKNOWN，交付 Attempt 为 UNKNOWN_EFFECT，有含该 effect_key 的诊断事件，重启后 gh pr create 被调用 0 次，forge 上只有一个 PR，Run 既不是 WAITING_EXTERNAL 也不是 COMPLETED；(f)：S0 结束后，以及 B1、B2 处的每次清扫之后，V 都存在，其 HEAD 为 F、.hoh/environment.json 的摘要等于项目的环境描述；冻结成功，candidates 中恰有 C' 一行；B2 放行后 V 不存在，最后一次清扫之后 C' 的导出对象与冻结输入（清单所引的 spec、environment、test plan 与 release policy 的对象）都在项目的 .hoh/objects/ 中且摘要与清单相符，没有未注销的 V 登记，哨兵都已被删除；(g)：重启后取得从行为 6 (a) 重做（git 垫片记录第二次相同 argv 的 fetch 与第二次向同一路径的 clone，后者成功），candidates 中 C' 恰一行（同一内容同一候选），之后的清理结论同 (f)：V 不存在、导出对象与冻结输入都在且摘要相符、没有未注销的 V 登记；清理全程只删除登记的确切路径，(f)、(g) 中账本、发布证据与导出对象的摘要在清理前后相同",
      "test_id": "TEST-065-02"
    },
    {
      "id": "AC-065-03",
      "given": "AC-065-02 的 PR 已建成；假 forge 有三种情形：PR 没有检查；两个检查先 pending 后都 success；两个检查中一个 failure；假 forge 另有五种情形：检查记录的父提交是旧的 main；PR 关闭后重新打开；要求的两个平台只出现一个；可合并性先为尚未算出，后为明确拒绝（rebaseable=false）；两个分支因同一上游原因失败，且 main 上或排队中已有或没有匹配的修复",
      "when": "以可控时钟推进轮询直到每种情形稳定",
      "then": "没有检查：不等待 CI，直接等待合并；pending→success：轮询间隔依次为 30、60、120…s 且不超过 600 s，成功后 Run 仍为 WAITING_EXTERNAL 等待合并；failure：写一条 Issue（severity high，fingerprint ci:<检查名>，candidate_id 为 PR 头的候选），Commander 被唤醒，交付停止、不再观察合并；三种情形下假 forge 都没有收到 gh pr merge；过期父提交与重新打开的 PR：旧的 success 不计入，记录期望与实际的父提交，等到在当前目标上重新运行的结果；缺一个平台时显示缺少的平台，不当作全部成功，也不当作没有检查；可合并性尚未算出时继续读取，明确拒绝时给出拆分建议，没有改写已推送的提交；同一上游失败只有一个修复任务与一个阻塞项，已有匹配的修复时派发的写任务为 0，简报写明查过的提交与匹配，没有匹配时恰派发一个，查询结果过期时先重新查询",
      "test_id": "TEST-065-03"
    },
    {
      "id": "AC-065-04",
      "given": "PR 头候选 C（commit H1、tree T1）已通过发布验证；用户工作树的 HEAD 在 feature=H1、工作树干净，用户的本地分支 main 与 refs/remotes/origin/main 都指向 M0；PATH 中的 git 是记录每次 argv 后转调真实 git 的垫片；可控时钟；FakeAgent 验证者开始时记录核验 checkout 的路径是否存在；假 forge 合并该 PR 并以 gh pr view 报告 state=MERGED 与 mergeCommit，合并后在 bare 仓库的新 main 头上加标签 v-new。六种情形各一次独立运行：R（rebase 合并，得到 tree 与 T1 相同、SHA 不同的 F1）、M（merge 提交 F2，两个父）、S（squash，F3）；T（短暂不一致：第一次 gh pr view 报告的 mergeCommit 不在 bare 仓库的 main 中，30 s 后与 main 一致）；U1、U2（持续不一致：mergeCommit 一直不在 main 中，U1 在问题出现后由测试使 forge 一致）",
      "when": "host 观察到合并，测试按需推进可控时钟；U1 在问题出现后以 AnswerQuestion 选择“再次取得并核对”，U2 选择“改为本地交付”",
      "then": "R、M、S：git 垫片记录的每次取得的 argv 都是 git fetch --no-tags --no-write-fetch-head --refmap= origin +refs/heads/main:refs/hoh/delivery/<run_id>/base；新候选 C' 的 commit=F、tree 为 F 的 tree，candidate.frozen 的 source=merged、branch=main、checkout 为 <运行目录的根>/<project_id>/delivery-<run_id>-<F 前 12 位>/（在项目树之外）；C' 的 candidates.source_path 是项目 .hoh/objects/ 下的对象路径，该对象存在、其 sha256 等于路径中的摘要、内容的 git_commit=F，清单的 environment 为 .hoh/environment.json 且摘要等于项目 .hoh/environment.json 的摘要；C' 的每个 FakeAgent 验证者开始时核验 checkout 的路径都已不存在；新的检查记录与证据都属于 C'，C 的证据不计入 C' 的验收；C' 通过之前 Run 不是 COMPLETED；通过后 releases 行与 delivery.completed 绑定 C' 与 F，Run 为 COMPLETED，此时 C' 的导出对象与冻结输入（清单所引的 spec、environment、test plan 与 release policy 的对象）都仍在项目的 .hoh/objects/ 中且摘要与清单相符，没有未注销的核验 checkout 登记；R 中 F1≠H1 而 tree 相同，仍重新验证；从观察到合并到结束，用户工作树的 HEAD 仍为 feature=H1，git status 与文件摘要不变，refs/heads/、refs/remotes/、refs/tags/ 下的引用与 .git/FETCH_HEAD 不变（本地 main 与 origin/main 仍为 M0，没有 v-new）；结束后 refs/hoh/delivery/<run_id>/ 下没有引用。T：两次取得之间的可控时钟间隔为 30 s，没有提问，之后结果同 R、M、S。U1、U2：恰两次取得与核对之后（间隔 30 s）Run 为 BLOCKED(NEED_DECISION)，问题原因 delivery_merge_unverified，不符项列出 mergeCommit 字段、forge 报告的值与“不在取得的 main 中”，选项恰为再次取得并核对、改为本地交付、取消，此前没有冻结任何候选；U1 作答后再取得一次并冻结 C'，之后结果同 R、M、S；U2 作答后不再调用 gh pr view，releases 与 delivery.completed{mode: local, branch: feature, commit: H1} 绑定 C，Run 为 COMPLETED；C' 的 candidate_id 按冻结清单重算相同，发布验证是与 C 不同的新 V'，全部 required 记录只在 rel(C',V') 中，releases 行、发布 manifest 与 run.result 在同一事务中关联；把 C 的记录复制到 C' 名下、只引用合并前的 CI、或令 C' 的 build 丢失结果后再补一次 PASS，三种反例都不能发布；candidate.frozen 保留原有的 spec 与 diff 来源",
      "test_id": "TEST-065-04"
    },
    {
      "id": "AC-065-05",
      "given": "PR 已建成，工作分支 feature 的头 H1 已推送；假 forge 依次：main 前移一个不冲突的提交；把 PR 的目标改为 release；把目标改回 main 并使 main 前移一个与 feature 冲突的提交",
      "when": "host 观察到每一次变化",
      "then": "第一次：feature 上出现第一父为 H1、第二父为新 main 头的 merge 提交 M1，推送不带 force，bare 仓库中 feature 的历史包含 H1，在 M1 上冻结新候选并重新验证，旧候选不再是交付候选；第二次：run.work_branch 的 base_branch 记为 release，release 被 merge 进 feature 并产生新候选；第三次：merge 冲突后执行 merge --abort，HEAD 不变、git status 干净，没有推送，Run 为 BLOCKED(NEED_DECISION)，问题原因 delivery_conflict 并列出冲突路径；全程没有 force push 与 rebase；每次合入目标分支之后先运行全目标编译或静态检查：在文本无冲突而编译失败的变体中停在这一步，没有启动完整检查；目标分支新增整树门禁的变体中，先更新清单并逐处写明理由再重新验证；目标代码变化后完整检查在合并结果上重跑，之前的通过不沿用",
      "test_id": "TEST-065-05"
    }
  ],
  "decisions": [
    "交付缺省为本地（[git] delivery=\"local\"）；PR 交付须显式配置，因为推送与建 PR 是对外的动作（CR-031，C6）。",
    "HoH 不合并 PR，只观察合并并在最终提交上重新冻结与验证（CR-031，C7、C18）。",
    "两类候选：工作分支候选从用户工作树冻结，最终交付候选从项目树之外 F 的核验 checkout 冻结，F 先经 forge 报告与目标分支的祖先关系核对；用户的 HEAD、分支与工作树不因交付而改变（CR-031，C23）。最终交付候选的对象写进项目的对象库，source_path 仍是导出的对象路径，核验 checkout 在冻结后即删除（CR-031，C26）；从创建之前到冻结与其文件操作结束，它由交付 Attempt 的登记与进程内持有保护，不被运行目录清扫器删除（CR-031，C27）。",
    "目标分支前移时以 merge 更新工作分支，从不 rebase 或 force push 已推送的分支（docs/24 第 5 节，所有者的“已推送分支只追加提交”，CR-031，C8）。",
    "HoH 在当前分支上工作，只在 HEAD 游离或 PR 交付而当前分支就是目标分支时新建 hoh/run-<id> 分支，之后不切换分支（CR-031，C10）。",
    "PR 路径的测试以本地 bare 仓库作 remote、以按真实 gh 只读录制的 JSON 字段形状实现的假 gh 作 forge，结果记为 product 而不是 live；不新增 live 检查（CR-031，C9）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-065 的场景（旧：只有 TEST-065-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-065-01",
    "requirement_id": "REQ-065",
    "acceptance_id": "AC-065-01",
    "check_id": "integration",
    "fixture": "三个无 remote 的临时 git 仓库（G1：feature 分支、干净、info/exclude 忽略的 notes.local；G2：游离 HEAD、干净；G3：同 G1 加未忽略的未跟踪 notes.txt）+ 产品 host + FakeAgent + gh 记录垫片",
    "steps": [
      "导出引用、remote 与用户文件摘要",
      "G1、G2 各跑一个 BUILD Run 到 COMPLETED",
      "G3 跑同样的 Run 直到不再派发写 Attempt",
      "再次导出引用、remote 与用户文件摘要",
      "读取 run.work_branch、candidate.frozen、冻结拒绝原因、delivery.completed 与 releases"
    ],
    "pass_criteria": [
      "G1 工作分支为 feature 且无新分支",
      "候选为分支头、source=work_branch 且 releases 绑定它",
      "delivery.completed 为 local 且分支与提交正确",
      "notes.local 不变、未跟踪、不在提交中",
      "G2 新建 hoh/run-<前 12 位>",
      "G1、G2 remote 为空、gh 0 次、无 push、引用只有工作分支变化",
      "G3 冻结被拒并列出 notes.txt，无候选、无 release，Run 未 COMPLETED，notes.txt 不变且未进入提交",
      "releases 与 delivery.completed 引用同一个 V，成员只有 rel(C,V)",
      "收取未了结或 RESULT_UNKNOWN 时无 releases 行",
      "candidate.frozen 保留原有字段，两种交付事件按登记的层级显示"
    ],
    "observables": [
      "引用导出前后",
      "events 导出",
      "releases 行",
      "垫片日志",
      "文件摘要",
      "判定结果"
    ]
  },
  {
    "id": "TEST-065-02",
    "requirement_id": "REQ-065",
    "acceptance_id": "AC-065-02",
    "check_id": "recovery",
    "fixture": "临时仓库 + 本地 bare 仓库作 origin（insteadOf 改写的 GitHub 地址）+ 记录 argv 的 git 垫片 + 假 gh forge（可设查询失败，(f)、(g) 以 merge 提交合并）+ debug 构建的产品 host 与交付屏障接缝（含 B1、B2）、清扫接缝 + 运行目录根下的哨兵目录",
    "steps": [
      "(a) 在 push 外部调用之前 kill -9 并重启",
      "(b) 在 push 生效而 OBSERVED 未提交时 kill -9 并重启",
      "(c) 在 pr create 之前 kill -9 并重启",
      "(d) 在 PR 已建成而 OBSERVED 未提交时 kill -9 并重启",
      "(e) 同 (d) 且重启后 forge 查询失败",
      "(f) 合并前触发停在保留集合之后的清扫 S0，合并后交付建成 V 停在 B1 时放行 S0，B1、B2 各触发两次清扫（每次先放哨兵），放行后到发布验证再触发一次",
      "(g) 在 B1 kill -9 并重启，到发布验证后再等一次清扫",
      "每次导出 bare 仓库引用、git 与 forge 的 argv 记录、effects 与诊断事件；(f)、(g) 另在每次清扫后导出运行目录根的列表、V 的 HEAD 与 environment 摘要，最后导出 candidates、对象摘要与 V 的登记"
    ],
    "pass_criteria": [
      "(a)–(d) feature 指向 C 的提交、main 未推送、无 force",
      "(a) push 一次；(b) 重启后不再 push",
      "(c)、(d) pr create 总共恰一次且之前有按标记的 pr list，forge 上一个 PR",
      "PR 正文含 run 标记",
      "(a)–(d) 两条 effect COMMITTED 且 external_ref 为 PR 地址，无 UNKNOWN，Run 为 WAITING_EXTERNAL",
      "(e) effect UNKNOWN、Attempt UNKNOWN_EFFECT、有诊断、重启后 pr create 0 次",
      "(f) S0 结束后与 B1、B2 的每次清扫后 V 都存在且 HEAD 为 F、environment 摘要相符，C' 恰一行",
      "(f) 放行后 V 不存在，导出对象与冻结输入都在且摘要相符，没有未注销的 V 登记，哨兵已删除",
      "(g) 重启后从 (a) 重做、clone 成功，C' 恰一行，清理结论同 (f)",
      "清理前后账本、发布证据与导出对象的摘要相同"
    ],
    "observables": [
      "bare 仓库引用",
      "git 与 forge 的 argv 记录",
      "effects 与诊断事件导出",
      "Run 状态",
      "运行目录根的列表与对象摘要",
      "判定结果"
    ]
  },
  {
    "id": "TEST-065-03",
    "requirement_id": "REQ-065",
    "acceptance_id": "AC-065-03",
    "check_id": "integration",
    "fixture": "已建成的 PR + 假 gh forge 的三种 CI 情形 + 可控时钟；另有过期父提交、重新打开、缺平台、可合并性未算出与被拒、同一上游失败五组（forge 字段形状取自带版本的只读录制）",
    "steps": [
      "推进时钟直到稳定（无检查）",
      "推进时钟直到稳定（pending→success）",
      "推进时钟直到稳定（一个 failure）",
      "导出轮询时刻、issues 与 forge 记录",
      "五组各推进到稳定并导出父提交、任务简报与写任务数"
    ],
    "pass_criteria": [
      "无检查时不等待 CI",
      "轮询间隔 30、60、120…且不超过 600 s，成功后仍等待合并",
      "失败时一条 high Issue 绑定 PR 头候选且唤醒 Commander、交付停止",
      "没有 gh pr merge",
      "旧父提交上的 success 不计入，记录期望与实际父提交",
      "缺平台、没有检查与失败分开显示",
      "可合并性未算出与被拒分开，被拒时只提出拆分建议",
      "同一上游失败只有一个修复任务与一个阻塞项",
      "已有匹配修复时写任务为 0，没有匹配时为 1，过期查询先刷新"
    ],
    "observables": [
      "轮询时刻",
      "issues 导出",
      "监督触发器",
      "forge argv 记录",
      "判定结果"
    ]
  },
  {
    "id": "TEST-065-04",
    "requirement_id": "REQ-065",
    "acceptance_id": "AC-065-04",
    "check_id": "integration",
    "fixture": "已通过发布验证的 PR 头候选 C + 用户工作树在 feature=H1、本地 main 与 origin/main=M0 + 记录 argv 的 git 垫片 + 可控时钟 + 假 gh forge（rebase、merge、squash 三种合并，短暂与持续的 mergeCommit 不符，合并后加标签 v-new）+ 产品 host（FakeAgent 验证者记录核验 checkout 是否存在）",
    "steps": [
      "导出用户工作树状态、全部引用与 .git/FETCH_HEAD",
      "假 forge 合并 PR（R、M、S、T、U1、U2 各一次独立运行），按需推进时钟",
      "等待 host 取得并核对 F、冻结新候选并验证",
      "U1、U2 在问题出现后作答",
      "导出 git 垫片的 argv、candidates、对象、evidence、acceptance_results、releases、事件、问题、引用与用户工作树状态"
    ],
    "pass_criteria": [
      "取得的 argv 带 --no-tags --no-write-fetch-head --refmap= 且只写 refs/hoh/delivery/<run_id>/base",
      "新候选 commit=F、tree 为 F 的 tree、source=merged、checkout 在项目树之外",
      "source_path 是存在且摘要相符的导出对象，environment 摘要等于项目的环境描述",
      "验证者开始时核验 checkout 已删除，绑定 release 时导出对象与冻结输入仍在且摘要相符，没有未注销的登记",
      "新证据都属于 C'，C 的证据不计入",
      "C' 通过前 Run 未 COMPLETED",
      "releases 与 delivery.completed 绑定 C' 与 F",
      "rebase 情形 tree 相同仍重新验证",
      "用户 HEAD、工作树、refs/heads/、refs/remotes/、refs/tags/ 与 FETCH_HEAD 不变，refs/hoh/delivery/ 结束后移除",
      "短暂不一致：间隔 30 s 再核对一次、不提问",
      "持续不一致：两次核对后以 delivery_merge_unverified 提问，列出不符项与三个选项，未冻结候选",
      "再次取得并核对后冻结并验证；改为本地交付后 releases 绑定 C 且 mode=local",
      "C' 在新的 V' 下验证，required 记录只在 rel(C',V') 中",
      "复制记录、只引用旧 CI、丢失 build 结果三种反例都不能发布",
      "releases、manifest 与 run.result 同一事务关联",
      "candidate.frozen 保留原有 spec 与 diff 来源"
    ],
    "observables": [
      "git argv 记录",
      "引用、FETCH_HEAD 与工作树状态前后",
      "候选、对象与证据导出",
      "releases 行",
      "events 与 questions 导出",
      "Run 状态时间线",
      "判定结果"
    ]
  },
  {
    "id": "TEST-065-05",
    "requirement_id": "REQ-065",
    "acceptance_id": "AC-065-05",
    "check_id": "integration",
    "fixture": "已建成的 PR + bare 仓库 + 假 gh forge（main 前移、改目标为 release、改回 main 并制造冲突）+ 产品 host",
    "steps": [
      "main 前移不冲突的提交",
      "PR 目标改为 release",
      "目标改回 main 并制造冲突",
      "每步后导出本地与 bare 仓库的历史、候选、问题与 forge 记录"
    ],
    "pass_criteria": [
      "M1 的父依次为 H1 与新 main 头，推送无 force，bare 历史含 H1，新候选并重新验证",
      "base_branch 记为 release 且产生新候选",
      "冲突后 merge --abort、HEAD 不变、工作树干净、无推送",
      "Run BLOCKED(NEED_DECISION) 且问题列出冲突路径",
      "全程无 force push 与 rebase",
      "合入后先做全目标编译或静态检查，失败时不启动完整检查",
      "新增整树门禁时先更新清单并写明理由",
      "完整检查在合并结果上重跑"
    ],
    "observables": [
      "git log --graph 导出",
      "bare 仓库引用",
      "forge argv 记录",
      "questions 与事件导出",
      "判定结果"
    ]
  }
]
```

#### REQ-066 安装使用文档（3 条 AC；实现：M6-T03）

`contracts/requirements.json` 中 REQ-066 的整个对象换为下文（旧：outline，只有 summary 与一条 AC-066-01；r2 补上安装器对 hoh/manifest.json 的安装、外壳提供之后的核对、M5-T08 设施的复用与重装比较的边界，RF-003、-010）：

```json
{
  "id": "REQ-066",
  "category": "RELEASE",
  "priority": "P1",
  "milestone": "M6",
  "title": "安装使用文档",
  "required_release": true,
  "release_class": "required",
  "release_targets": [
    "v1"
  ],
  "spec_maturity": "detailed",
  "summary": "二进制、内置资源、Web资产版本一致；安装配置命令经实跑",
  "behavior": [
    "发布包（build 检查产出的 hoh-release.tar.gz）含 hoh/bin/hoh、hoh/resources、hoh/web（含 web/manifest.json）、install.sh、LICENSE、THIRD_PARTY_NOTICES.md 与 hoh/manifest.json；hoh/manifest.json 记录 hoh 版本、构建 commit、resource_bundle_version、二进制与 web/manifest.json 的 sha256，由同一次构建写出（ADR-023 决定 8 的 commit 规则）。安装器把它与 web/ 一起装进版本目录（今天 scripts/install.sh 不复制它），doctor 从已安装的位置读它；它与套件自检的 BUNDLE-MANIFEST 是两件事。",
    "版本一致：hoh --version 的版本与 commit、内置资源的 resource_bundle_version、web/manifest.json 的版本与 commit 必须相同；host 第一次提供外壳之前核对 web/manifest.json 与其中每个文件的 sha256，不一致或缺失时外壳返回 503 WEB_ASSETS_UNAVAILABLE（REQ-058）；已经提供过之后资产被替换、损坏或删除的，下一次请求即按同一规则拒绝，不再提供旧的核对结果；hoh doctor 增加 web_assets 一项（ok、missing、mismatch 或 corrupt）并报告 resource_bundle_version；页面页脚显示版本与 commit。",
    "发布包的 THIRD_PARTY_NOTICES.md 列出打包进 web/ 的每个 npm 包（名称、版本、许可证，取自 web/package-lock.json）；许可证不在允许清单（与 deny.toml 的允许清单相同）中时构建失败。",
    "文档实跑：docs/12 中安装、配置、Web 访问、诊断与卸载各节的每个 shell 代码块，都由文档执行器在全新 VM 中按原文执行，经非交互、非登录的 ssh 会话（与用户经 SSH 使用无桌面 VM 的方式相同，docs/24 第 5 节的 XDG_RUNTIME_DIR 教训），退出码与文档写明的一致；不能在没有 Agent 凭证的环境中执行的块必须带机器可读的不实跑标注与理由，执行器逐个列出；没有既未执行又未标注的块。",
    "支持的平台：Ubuntu 24.04 与 26.04 x86_64（CONTRACT 第 15 条）各在一台全新的官方云镜像 VM 中实跑，记录镜像名、版本与 sha256（与官方 SHA256SUMS 一致）；文档不声明其他平台。镜像、VM 生命周期、VM 内的浏览器、PTY 与 service 驱动、版本锁定与清理都用 M5-T08 交付的设施，不另建一套；KVM 不可用即失败，不以 TCG 或容器代替。",
    "卸载保留数据：install.sh --uninstall 不动项目的 .hoh/、~/.config/hoh/ 与 drop-in（ADR-023）；重新安装同一个包后，原 Run 的 state、revision 与事件数不变且可以读出。比较以卸载前停机时的事件水位为界：该 Run 的持久数据与 drop-in 逐项相同，重新启动的 host 自己写的生命周期事件与临时 socket 单独列出，不计入差异。"
  ],
  "failure_modes": [
    "文档中的命令失败或退出码与文档不符：执行器指出文件、行号与命令，检查失败；不以“示例”为由跳过。",
    "web/ 与二进制来自不同 commit（混装两个版本）：外壳 503 WEB_ASSETS_UNAVAILABLE{mismatch}，doctor 报告 mismatch，hoh web 以 1 退出；TUI 与 hoh -p 不受影响。",
    "VM 镜像取不到或摘要不符：检查失败，说明镜像与摘要，不记为 PASS。",
    "安装或文档命令需要 sudo：检查失败（安装不需要 root，docs/11）。",
    "发布包或安装目录缺少 hoh/manifest.json，或它的摘要与实际文件不符：doctor 报告，安装验收失败，不以其余版本一致代替。"
  ],
  "doc_refs": [
    "CONTRACT.md",
    "docs/10-acceptance.md",
    "docs/11-deployment.md",
    "docs/12-user-guide.md",
    "docs/21-spec-governance.md",
    "docs/22-tooling.md",
    "docs/23-pre-m1-audit.md",
    "docs/adr/ADR-023.md",
    "deny.toml"
  ],
  "acceptance": [
    {
      "id": "AC-066-01",
      "given": "本候选构建的发布包；Ubuntu 24.04 与 26.04 的官方云镜像（sha256 与官方 SHA256SUMS 一致）各起一台全新 VM（qemu/KVM；cloud-init 只建一个非 root 用户与 ssh 密钥，不预装 hoh、Node、Rust 或任何 Agent）",
      "when": "把发布包复制进 VM，文档执行器经非交互、非登录的 ssh 依次执行 docs/12 安装、配置、Web 访问、诊断与卸载各节的全部 shell 代码块",
      "then": "两台 VM 中每个未标注的块都以文档写明的退出码完成（含 install.sh、hoh --version、hoh doctor --output json、hoh web 打印地址、install.sh --uninstall），全程没有调用 sudo；hoh --version 的 commit 等于候选 commit；标注不实跑的块逐个列出理由；没有既未执行又未标注的块；记录两镜像的名称、版本与 sha256；两台 VM 与镜像由 M5-T08 的设施建立和清理，资源按登记的身份删除；缺 KVM、镜像或驱动为前提缺失，不通过",
      "test_id": "TEST-066-01"
    },
    {
      "id": "AC-066-02",
      "given": "本候选的发布包在临时 HOME 中安装（私有 systemd --user 管理器）；另有一个由不同 commit 构建的包的 web/ 目录",
      "when": "读取 hoh/manifest.json、hoh --version、hoh doctor --output json 的 resource_bundle_version 与 web/manifest.json，并在页面页脚读出版本；之后把已安装版本目录中的 web/ 换成另一 commit 的 web/，请求 GET / 并运行 hoh web 与 hoh doctor --output json；再把原 web/ 换回后改掉一个文件的一个字节，重复一次；另在外壳已成功提供过一次之后，各做一次换入另一 commit 的 web/、改一个字节与删除 web/manifest.json",
      "then": "四处的版本与 commit 相同，manifest 中每个文件的 sha256 与实际文件一致；THIRD_PARTY_NOTICES.md 列出 web/ 中打包的全部 npm 包及其许可证；换入另一 commit 的 web/ 后 GET / 为 503 WEB_ASSETS_UNAVAILABLE 且 details.reason=mismatch，hoh web 以 1 退出且 stdout 为空，doctor 的 web_assets 为 mismatch；改一个字节后三处都为 corrupt；两种情况下 /v1/runs 与 hoh -p 都照常；hoh/manifest.json 在发布包与安装目录中都存在且摘要与实际文件相符；页面页脚可见的版本与 commit 等于冻结环境中登记的本候选的构建身份，不以四处彼此相等代替；已经提供过之后的三种改动在下一次请求时依次为 mismatch、corrupt、missing，/v1 仍照常",
      "test_id": "TEST-066-02"
    },
    {
      "id": "AC-066-03",
      "given": "AC-066-01 的 26.04 VM 在卸载之前：夹具 git 项目中以 hoh -p 'x' --detach 创建的 Run（没有规格，为 BLOCKED），记下它的 run_id、state、revision 与事件数；卸载之前先停止 host 并记下事件水位",
      "when": "执行 install.sh --uninstall，列出 ~/.local/bin、安装版本目录、unit、项目 .hoh/ 与 ~/.config/hoh/；重新安装同一个包后经 hoh attach <run_id> --output json 读出该 Run",
      "then": "卸载退出 0，二进制、版本目录与 unit 都不在；项目 .hoh/ 的全部文件与 ~/.config/hoh/ 都在；重新安装后读出同一 run_id、state 与 revision，事件数不变；全程没有调用 sudo；以该水位为界，这个 Run 的持久行与 drop-in 逐项相同，Run 仍为 BLOCKED 且 no_spec 问题仍未作答；重新启动的 host 新写的生命周期事件逐条列出，不属于该 Run",
      "test_id": "TEST-066-03"
    }
  ],
  "decisions": [
    "文档实跑以 docs/12 的代码块为单位，未执行的块须带不实跑标注与理由（CR-031）。",
    "两个支持平台都在全新官方云镜像 VM 中实跑；VM 的启动与镜像缓存由 deployment 检查的脚本完成，镜像放在项目盘而不是 /tmp（docs/19，CR-031，C11、C12）。",
    "Web 资产不一致的码为新增的 WEB_ASSETS_UNAVAILABLE（503，details.reason 为 missing、mismatch、corrupt；CR-031，C13）。"
  ]
}
```

`contracts/acceptance-scenarios.json` 中 REQ-066 的场景（旧：只有 TEST-066-01，fixture 为“待该里程碑 spec 任务细化”）换为：

```json
[
  {
    "id": "TEST-066-01",
    "requirement_id": "REQ-066",
    "acceptance_id": "AC-066-01",
    "check_id": "deployment",
    "fixture": "本候选的发布包 + Ubuntu 24.04 与 26.04 官方云镜像（摘要与 SHA256SUMS 一致，缓存在项目盘）+ qemu/KVM + cloud-init（非 root 用户与密钥）+ 文档执行器 + sudo 记录垫片；VM 设施为 M5-T08 所交付",
    "steps": [
      "校验镜像摘要并启动两台 VM",
      "复制发布包",
      "经非交互 ssh 执行 docs/12 相关各节的全部代码块",
      "收集每块的退出码与输出",
      "列出标注不实跑的块"
    ],
    "pass_criteria": [
      "未标注块全部以文档写明的退出码完成",
      "没有 sudo 调用",
      "hoh --version 的 commit 等于候选",
      "不实跑块都有理由",
      "没有未执行也未标注的块",
      "记录镜像名、版本与摘要",
      "VM 由 M5-T08 的设施建立并按登记清理，前提缺失不通过"
    ],
    "observables": [
      "文档执行器报告",
      "每块的 stdout/stderr 与退出码",
      "镜像摘要",
      "sudo 垫片日志",
      "判定结果"
    ]
  },
  {
    "id": "TEST-066-02",
    "requirement_id": "REQ-066",
    "acceptance_id": "AC-066-02",
    "check_id": "deployment",
    "fixture": "本候选的发布包在临时 HOME 中安装（私有 systemd --user 管理器）+ 另一 commit 构建的 web/ 目录 + Playwright（Chromium）",
    "steps": [
      "读取四处版本与 commit",
      "核对 manifest 摘要与第三方声明",
      "换入另一 commit 的 web/ 后请求外壳、运行 hoh web 与 doctor",
      "换回后改一字节并重复",
      "请求 /v1/runs 并运行 hoh -p",
      "外壳成功提供一次之后换入、改字节、删除 manifest 各一次"
    ],
    "pass_criteria": [
      "四处版本与 commit 相同、摘要一致",
      "第三方声明覆盖全部打包的 npm 包",
      "mismatch 时 503 且 reason=mismatch、hoh web 退出 1 且无输出、doctor 为 mismatch",
      "改字节后三处为 corrupt",
      "/v1 与 hoh -p 照常",
      "hoh/manifest.json 随包安装且摘要相符",
      "页脚的版本与 commit 等于登记的构建身份",
      "提供之后的三种改动依次为 mismatch、corrupt、missing，/v1 照常"
    ],
    "observables": [
      "manifest 与 --version 输出",
      "doctor JSON",
      "HTTP 状态与错误体",
      "THIRD_PARTY_NOTICES.md",
      "判定结果"
    ]
  },
  {
    "id": "TEST-066-03",
    "requirement_id": "REQ-066",
    "acceptance_id": "AC-066-03",
    "check_id": "deployment",
    "fixture": "AC-066-01 的 26.04 VM（卸载前）+ 夹具 git 项目中以 hoh -p --detach 创建的 BLOCKED Run + sudo 记录垫片",
    "steps": [
      "记录 run_id、state、revision 与事件数",
      "执行 install.sh --uninstall",
      "列出安装物与数据目录",
      "重新安装同一个包",
      "以 hoh attach --output json 读出该 Run"
    ],
    "pass_criteria": [
      "卸载退出 0 且安装物不在",
      ".hoh/ 与 ~/.config/hoh/ 都在",
      "重新安装后 run_id、state、revision 与事件数不变",
      "没有 sudo 调用",
      "以停机水位为界，持久行与 drop-in 相同，no_spec 问题未作答",
      "host 的新生命周期事件单独列出"
    ],
    "observables": [
      "目录列表前后",
      "attach 的 JSON 与退出码",
      "sudo 垫片日志",
      "判定结果"
    ]
  }
]
```

### 7. M6 实现任务的拆分（`contracts/development-tasks.json`）

r2 的拆分（RF-002，C30）以 CR-030 r2 的“M5 与 M6 任务对象”引言中允许 M6-T01 重排的规则为依据：AC-056-06 与 REQ-065 同任务，AC-057-05 归能用 web-e2e 与 M5-T08 设施的任务。M6-T02、M6-T03 保留 id，r1 新增的 M6-T05、M6-T06 保留，再新增 M6-T07、M6-T08；M6-T01（spec）不变，M6-T04（verify）整个替换。每个实现任务至多 2 项需求、8 条 AC，以 `acceptance` 写明它拥有的 AC：

| 任务（按依赖顺序） | 需求（本任务的 AC 数） | AC | 检查（AC 用到的） | depends_on |
|---|---|---|---|---|
| M6-T02 | REQ-057（1）、REQ-058（2） | 3 | web-e2e（本任务交付，`tasks[].checks`） | M6-T01 |
| M6-T07（新） | REQ-058（3）、REQ-060（2） | 5 | web-e2e；AC-060-04 为 tui-pty | M6-T02 |
| M6-T05 | REQ-059（5）、REQ-060（3） | 8 | web-e2e | M6-T02、M6-T07 |
| M6-T08（新） | REQ-061（3） | 3 | web-e2e | M6-T02、M6-T07、M6-T05 |
| M6-T06 | REQ-065（5）、REQ-056（1） | 6 | integration、recovery | M6-T01 |
| M6-T03 | REQ-066（3）、REQ-061（1） | 4 | deployment | M6-T02、M6-T05、M6-T06、M6-T07、M6-T08 |
| 合计 | 8 项 | 29 |  |  |

29 条中 27 条是本 CR 的，2 条（AC-056-06、AC-057-05）的文字属于 CR-030 r2，本 CR 只改归属。**对应关系**：CR-030 r2 把 AC-056-06 写在 M6-T03 名下，应用本 CR 之后的 owner 是 M6-T06；M5-T04 报告中 NOT_RUN 行所写的 M6-T03 是当时的名称，收取时按“CR-030 r2 M6-T03 → M6-T06”读，不改写已完成的 M5 记录。AC-057-05 仍归 M6-T02。

替换后的 M6 任务（M6-T01 之后的全部条目，按此顺序；M6-T02、M6-T03、M6-T04 取代 CR-030 r2 应用后的同 id 对象，M6-T05..T08 为新增）：

```json
[
  {
    "id": "M6-T02",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Web 外壳与 hoh web 入口（同一 Engine、七个页面、OpenAPI 生成的客户端）与双 OS 全新 VM 的安装、升级、回滚浏览器流程；web-e2e 检查",
    "depends_on": [
      "M6-T01"
    ],
    "requirements": [
      "REQ-057",
      "REQ-058"
    ],
    "acceptance": [
      "AC-057-05",
      "AC-058-01",
      "AC-058-02"
    ],
    "checks": [
      "web-e2e"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。交付 web-e2e 检查：scripts/product/web-e2e.sh 取代 tests/check-plan.json 中的占位 argv（not-implemented.sh web-e2e M6-T02），在 run_check 下运行 web/ 的单元测试与 Playwright 场景，把每个 TEST id 的结果写入 test-results.jsonl，没有测试通过或缺少本任务的任一 TEST id 时以 3 失败（与 deployment.sh 的 NO_TESTS 规则相同）；Playwright 与浏览器的版本锁定，缓存放在项目盘而不是 /tmp（docs/19）；被测 host 在去掉外层检查环境变量（HOH_EVIDENCE_DIR 等）的环境中运行（docs/24 第 5 节）。scripts/product/build.sh 把缺少 web/ 改为构建失败（docs/23 的移交），bundle.sh 把 web/dist（含 web/manifest.json）打进 hoh/web。host 的外壳路由（openapi 的 / 与 /assets/{asset}，CR-031）、按 web/manifest.json 记录的 Content-Type 提供资产（构建遇到表外扩展名即失败）、WEB_ASSETS_UNAVAILABLE 的产生与 web/manifest.json 的核对。web/ 的 API 客户端由 contracts/openapi.json 生成并提交，web-e2e 中有一项核对重新生成逐字节相同。host 的绑定、规范 authority、Host/Origin 校验与 hoh web 打印的地址都取 [web] host（缺省 127.0.0.1；localhost 固定绑定 127.0.0.1，::1 的 authority 加方括号，CR-031 C20、C22），另以 hoh-app 的 integration 测试覆盖 127.0.0.1、::1、localhost 三种取值与其他 authority 的 403。TCP 与 socket 上的每个 FORBIDDEN（403）带 details.reason：bad_authority（Host、Origin、请求目标的 authority、多个 Origin、socket 上的 Origin 或 authority）或 bad_token（token 缺失或错误），两者都不符为 bad_authority；contracts/openapi.json 的 components.responses.Forbidden 说明它（CR-031 C25、C29；批准来源的 403 SPEC_APPROVAL_NOT_USER 保留自己的 reason，由 submitCommand 声明），hoh-app 的 integration 测试逐个覆盖这些拒绝的 reason。 r2：按 [web] host 绑定与规范 authority 由本任务实现（上面的 integration 测试即其判定），AC-061-04 的浏览器验收归 M6-T08。（CR-030 r2）AC-057-05：在 M5-T08 交付的双 OS 全新 VM 设施上，以 web-e2e 验证 HoH 自身 Web GUI 的安装、升级、回滚后真实浏览器流程；vA、vB 是两个可区分的冻结包，每个阶段按清单中的预期身份分别核对 Web 与 CLI；候选包 vB 在两个 OS 上既做全新安装也做升级，两处各提交一次独立的用户操作并核对宿主恰好接受这一次与它的结果状态。该场景需要的全部前提都在本任务或更早交付：两个带 Web 的包、最小的安装与访问步骤、host 的资产查找、升级时的重启；不得依赖 M6-T03。页面的命令提交路径、SSE 订阅与基本操作（模式、输入、暂停、恢复、取消、答复与批准）由本任务交付，AC-057-05 的用户操作用其中之一；团队与 Prompt 的编辑归 M6-T07，重连与冲突的完整处理归 M6-T05。vA 是本任务已审查提交序列中第一个带完整 Web 的冻结构建，vB 由候选构建；两者的版本号、构建身份与 sha256 在观察之前固定，构建记录可复现（CR-031 第 7 节“vA 与任务简报”），vA 不取自没有 Web 的旧发布。host 实现 openapi 已声明而未注册的 listSpecs 与 getCapabilities，并增加只读的 getSettings（有效配置、来源与 Prompt 各层；C28）；RunSnapshot 的 status、activity 与 listSpecs、getCapabilities 的响应按当时已验收的 M4 产出写出类型，以本任务自己的已批准 CR 重锁；web-e2e 逐项比较 openapi 与实际注册的方法、路径、操作名，删掉任一处理函数即失败。七页的可见值按 CR-031 第 9 节的手写期望表断言，期望表在启动被测 host 之前写好并随夹具提交。同一提交序列中替换 docs/04 第 5 行与 docs/12 第 19 行的过渡说明（hoh web 尚未实现），并使 docs/11 第 25、39 行与规范 authority 和批准来源的规则一致。web-e2e 合入之前实测它在 CI 中增加的步骤时长与整个检查的总时长（绑定提交、runner 与余量），放置方式的任何改变须经审查且覆盖相同（docs/24 6.2）；长分支在每个切片边界跑目标平台矩阵（docs/24 6.7）。过长的项目根（socket 路径超过 107 字节）有可操作的报错并有测试。"
  },
  {
    "id": "M6-T07",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Web 与 TUI 的设置和 Prompt 编辑：同一类型化命令、差异与预览、冲突、checkpoint 与交接的显示",
    "depends_on": [
      "M6-T02"
    ],
    "requirements": [
      "REQ-058",
      "REQ-060"
    ],
    "acceptance": [
      "AC-058-03",
      "AC-058-04",
      "AC-058-05",
      "AC-060-04",
      "AC-060-05"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。Web Settings 的团队编辑与 TUI 的 /team、/model 产生同一种 ConfigureTeam 命令；提交前显示差异，取消不产生命令，冲突保留草稿；待生效、交接与失败按 REQ-019 显示。Prompt 编辑按 CR-031 C28：新的类型化命令 RevisePrompt 经既有的 POST /v1/commands 与同一 CommandService，不增加第二个写接口；只写 project 层；基准修订与基准摘要不符为 409 STALE_REVISION；先写内容对象、再提交命令事务、最后以 ADR-034 的旁注与原子改名更新覆盖文件，kill -9 落在任意两步之间时启动 reconcile 使文件与已提交的修订一致，并有测试；TUI 的设置页改用同一命令，原有的本地“恢复默认”不再绕过它。改用之后在同一候选上重跑 TEST-047-02，重新验证 AC-047-02（恢复默认后 project 层覆盖文件被删除，下一 Attempt 用 builtin，安装资源的 sha256 不变）；commands.kind 的 CHECK（contracts/sql/001_initial.sql）不含 RevisePrompt，须以前向迁移加入，并附旧库升级与备份恢复的证明。预览是只读操作，由装箱所用的同一函数得出。协议（Command.kind 与 payload）、openapi 的预览操作、Rust 枚举与 SQL 的 commands.kind 由本任务自己的 CR 更改：TDD 之前写出并经独立审查、批准后重锁；SQL 只加新的前向迁移，编号取当时 main 的下一个，不改写已应用的迁移，按 M5-T05 的规则验证旧库升级与备份恢复；跑完整的 cargo test --workspace --locked。Prompt 修订的事件登记进 kinds.rs 并给出层级（AC-013-04）。AC-060-04 在 tui-pty 中以真实 PTY 执行，另一客户端用 web/ 生成的 API 客户端，真实浏览器的一半由 TEST-058-03 覆盖，两份证据来自同一候选；web-e2e 与 tui-pty 的检查脚本登记本任务的 TEST id，缺任一个即失败。命令面的粘贴、多行与未知斜杠命令不会安排修改。本任务改并发写与恢复，按 docs/19 由两名互补的审查者审查。"
  },
  {
    "id": "M6-T05",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "事件重连与多客户端：事件存储、断线续接、游标失效的快照重同步、慢客户端、过期写与幂等重试",
    "depends_on": [
      "M6-T02",
      "M6-T07"
    ],
    "requirements": [
      "REQ-059",
      "REQ-060"
    ],
    "acceptance": [
      "AC-059-01",
      "AC-059-02",
      "AC-059-03",
      "AC-059-04",
      "AC-059-05",
      "AC-060-01",
      "AC-060-02",
      "AC-060-03"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。host 端 SSE 对超过已提交水位的游标返回 409 CONFLICT 与 details{reason: cursor_ahead, watermark}（REQ-059 行为 5），另有 hoh-app 的 integration 测试覆盖它与 after/Last-Event-ID 矛盾的既有 409；debug 接缝（关闭 SSE 连接）只在 debug 构建中存在，release_seams.sh 核对 release 中没有（r2：凡注入故障的实现只在测试目标中，由测试进程内的 host 承载，真实浏览器从外部连接；release_seams.sh 的清单加入本任务的每个接缝并有带接缝的对照）。页面的重新授权（REQ-059 行为 7，C21）：同源 BroadcastChannel 交接与 project_id 核对，token 不进入任何存储，以真实的 host 重启换 token 测试（AC-059-05），不使用固定的测试 token。web/ 的 e2e 构建（vite build --mode e2e，输出目录与 web/dist 不同）提供消费暂停接缝，web-e2e 中有一项核对发布用的 web/dist 不含该接缝的标识（C24）。本任务改连接生命周期与并发写，按 docs/19 由两名互补的审查者审查。 r2：本任务在 getRun 的 projection 中加入 project_id（来自 host 自己的项目身份，不来自请求），新旧两个标签页都据它核对；缺少、404 或不同一律不采用。cursor_ahead 在写出任何 SSE 字节之前判定，等于 H 的游标被接受，after 与 Last-Event-ID 矛盾的既有 409 优先。启动按 CR-062 的有界历史：尾页、向前翻页、H0 之后的 SSE；单条事件大于队列字节上限时显示占位并按需读取，有单独的测试。AC-059-03 (d) 用 M5-T05 真实的备份与恢复；(a) 停机复制数据库的确定性子例保留，两者不互相代替。REQ-060 的冲突场景以 M6-T07 交付的真实编辑器进行。AC-060-03 中标为 OPEN 的批准子句按 OQ-M6-1 的所有者决定执行，未决定时本任务不得记为完成。"
  },
  {
    "id": "M6-T08",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "键盘可达、小视口与规范地址的浏览器验收（覆盖编辑、批准与重连）",
    "depends_on": [
      "M6-T02",
      "M6-T07",
      "M6-T05"
    ],
    "requirements": [
      "REQ-061"
    ],
    "acceptance": [
      "AC-061-01",
      "AC-061-02",
      "AC-061-04"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。键盘全流程、axe-core（锁定版本）与焦点检查覆盖七个页面以及 M6-T07 的团队与 Prompt 编辑、冲突、待生效交接，M6-T05 的重连、重新授权与缺口提示；新数据到达、筛选、翻页、缩放与重新加载之后，选中的项仍在可见区域内或显示正确的空状态。三种 [web] host 取值在真实浏览器中的验收在本任务；绑定与 Host/Origin 校验已由 M6-T02 实现，本任务不另写一份。AC-061-01 中标为 OPEN 的批准子句按 OQ-M6-1 的所有者决定执行，未决定时本任务不得记为完成。可达性缺陷就地修复；涉及其他任务已交付的行为时先加失败测试再改。web-e2e 的 TEST 清单加入本任务的三个场景。"
  },
  {
    "id": "M6-T06",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "Git 集成与交付：工作分支、本地交付、PR 与 CI、合并后重新绑定最终 SHA、目标分支前移",
    "depends_on": [
      "M6-T01"
    ],
    "requirements": [
      "REQ-056",
      "REQ-065"
    ],
    "acceptance": [
      "AC-065-01",
      "AC-065-02",
      "AC-065-03",
      "AC-065-04",
      "AC-065-05",
      "AC-056-06"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。配置键 [git] delivery、remote、base 的加载器支持（解析、合法值、缺省、快照）与 config/hoh.example.toml 中的缺省值在同一提交加入，并在该提交上重跑 TEST-018-01（CR26D-103 的规则）；假 gh 的 JSON 字段形状来自对本仓库已合并 PR 的只读 gh 录制（gh pr view、gh pr list 的 --json 输出），录制所用的 gh 版本与命令写在夹具旁，录制不创建、不修改任何远端对象；hoh doctor 增加 git 与 gh 的版本与 gh auth status 的结论（不输出凭证）；交付 Attempt 的 effect 接入启动 reconcile（REQ-041）；debug 构建的交付屏障接缝（外部调用之前、外部调用成功而 OBSERVED 未提交、最终交付候选的 B1、B2）与清扫接缝（tick 之外触发一次清扫、可停在读出保留集合之后）只在 debug 构建中存在，release_seams.sh 核对。TDD 之前写 ADR 定下最终交付候选的取得、核对与再核对、核验 checkout 的位置与登记、冻结与清理（REQ-065 行为 6，C23、C26），核验 checkout 在运行目录清扫器中的保留（登记先于创建提交并取得进程内持有、清扫器的保留集合加入未注销的登记、持有在列出目录之后核对、删除 V 之后才注销与释放、重启与 Attempt 结束时的处理，C27；现有清扫测试 `host/verifying.rs` 的 in_flight_tests 不改即通过），以及交付 Attempt 的形状与 delivery.* 事件名（C19）。冻结驱动增加对象库根的显式参数（现有调用方传 state.parent()，现有冻结与检查测试不改即通过），候选的 source_path 始终是导出的对象路径（ADR-027 决定 4）；核验 checkout 与 refs/hoh/delivery/<run_id>/ 只按登记的确切路径或引用名删除。HoH 不合并 PR、从不 force push。本任务有外部效果与恢复，按 docs/19 由两名互补的审查者审查。 （CR-030 r2）AC-056-06：合并后对最终 SHA 重新冻结并重新发布验证，PR 头的证据不用于合并后的提交。该 AC 在 CR-030 r2 中归 M6-T03，本 CR 随 REQ-065 移到本任务（对应关系：CR-030 r2 M6-T03 → M6-T06，M5-T04 的 NOT_RUN 行所指的 owner 按此读）。r2：每条交付路径都按 CR-031 第 2a 节的 U1–U12 取得放行：最终提交 F 以新的候选 C' 与新的 release_validation_id V' 完整验证，scope 分开、全局否决、低空间与待收取的规则不变，release 行与放行在同一事务中写入。REQ-065 的九条 Git 教训（L01–L09）按 TEST-065-03、-04、-05 与 TEST-056-06 的子例验证。run.work_branch、delivery.completed 与每个 delivery.* 种类登记进 kinds.rs 并给出层级，重跑 TEST-013-04；candidate.frozen 保留原有的提交、tree、规格与 diff 字段，只增加分支、来源与 checkout。会延长 integration 的测试合入之前实测 CI 时长（docs/24 6.2），integration 的 fixture_verify、release_build、backfill、measure 各阶段的预算不变（CR-042）。注入故障的实现只在测试目标中（REQ-036），release_seams.sh 的清单加入本任务的每个接缝并有带接缝的对照。"
  },
  {
    "id": "M6-T03",
    "milestone": "M6",
    "kind": "implement",
    "owner_role": "developer",
    "writer": true,
    "title": "安装、版本一致与文档实跑；全新 VM（Ubuntu 24.04/26.04）与无桌面的远程访问",
    "depends_on": [
      "M6-T02",
      "M6-T05",
      "M6-T06",
      "M6-T07",
      "M6-T08"
    ],
    "requirements": [
      "REQ-061",
      "REQ-066"
    ],
    "acceptance": [
      "AC-066-01",
      "AC-066-02",
      "AC-066-03",
      "AC-061-03"
    ],
    "done_when": "本任务 acceptance 所列的AC在冻结候选上有PASS证据（degradable需求可为带诊断与上游引用的DEGRADED）。deployment 检查（scripts/product/deployment.sh，归属仍为 M2-T14）增加本任务的全新 VM 场景，镜像的取得与校验、cloud-init、VM 生命周期、VM 内的浏览器、PTY 与 service 驱动、版本记录与清理都用 M5-T08 交付的设施，缺口补进该设施，不另建（r2；A5-3）；KVM 不可用时检查失败（不以 TCG 或容器降级冒充）；四个 TEST 的结果写入 deployment 的 test-results.jsonl。deployment 检查的总时长须在 tests/check-plan.json 的 3600 s 内，与 TEST-005-06、TEST-047-03 和 M5 的 deployment 场景共用这一预算，其中工作不超过 3000 s、收尾 600 s；本任务先测成本，超出时交 CTO 重规划，不自动延长、不删场景、不改用 TCG 或容器（CR-031 C31）。（CR-028 D10）准备隔离 Ubuntu 24.04 x86_64 实例与版本记录，为 M7-T04 最终同候选 tui-pty 的两平台四路径提供设施；不以 M4 的 26.04 证据替代。（CR-030 r2）全新 VM 与 24.04 实例复用 M5-T08 的设施，不另建。docs/12 的安装、配置、Web 访问（含相同端口的 ssh -L）、Git 交付与卸载章节按实际行为改写，不能实跑的块带不实跑标注；THIRD_PARTY_NOTICES.md 由 web/package-lock.json 生成，许可证用 deny.toml 的允许清单核对；hoh doctor 增加 web_assets 与 resource_bundle_version。 r2：安装器把 hoh/manifest.json 一并安装，包、安装目录、host 与 hoh doctor 读同一份；缺失、混合与字节损坏在第一次提供资产之前和成功提供之后都被发现。docs/11 写明 socket 路径的 107 字节上限与处理办法。AC-061-03 中标为 OPEN 的批准子句按 OQ-M6-1 的所有者决定执行，未决定时本任务不得记为完成。"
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
      "M6-T03",
      "M6-T05",
      "M6-T06",
      "M6-T07",
      "M6-T08"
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
    "done_when": "同一冻结候选上由独立会话完成QA与Review（不同于开发会话），对本阶段每条AC给出PASS/FAIL/BLOCKED/NOT_RUN及原始证据；critical/high问题为零或已开修复任务。 （CR-030 r2）REQ-056 与 REQ-057 在本任务只核 AC-056-06 与 AC-057-05。 r2（CR-031）：共核对 29 行：REQ-058、059、060、061、065、066 的 27 条与上述两条；按第 8 节的归属表逐行给出，并核对各任务的切片证据来自同一候选。"
  }
]
```

拆分的理由：

- M6-T02 先行：它交付 web-e2e 检查（占位 argv 已写明 M6-T02，validate_bundle 要求占位名与归属一致，所以 web-e2e 的归属与 id 都不动）、`web/` 工程、外壳与 `hoh web`。build 缺少 web/ 即失败（docs/23 的移交）也在这里。r2：AC-057-05 需要的两个带 Web 的包、最小的安装与访问步骤、资产查找与升级重启全部在这里，所以不存在 M6-T02 → M6-T03 → M6-T02 的环。
- M6-T07 在重连之前：REQ-060 的冲突与重连要针对真正能编辑的页面测试，否则只能以伪造的过期写代替；它有自己的受锁改动（命令种类与迁移），单独成为一个可审查的切片。
- M6-T05 依赖 M6-T02 与 M6-T07：重连与多客户端是页面的行为；它同时改 host 的 SSE（cursor_ahead）与 getRun 的 project_id，是连接生命周期与并发写的改动，按 docs/19 用两名互补审查者。
- M6-T08 在三者之后：键盘全流程与可达性要覆盖编辑、批准与重连的全部控件，放在 M6-T02 时这些控件还不存在。
- M6-T06 只依赖 M6-T01：Git 交付不需要 Web；它有外部效果与恢复，同样两名审查者。AC-056-06 与 AC-065-04 判定同一件事的两面（最终提交的放行与重新绑定），放在一起避免两套最终候选。
- M6-T03 最后：文档实跑要覆盖 Web 访问与 Git 交付的配置，版本一致与远程访问要已完成的页面；它同时承担 CR-028 D10 的 24.04 准备，所以保留 M6-T03 这个 id。

**vA 与任务简报（r2，应改 1、2）。**

- vA 的产出者是 M6-T02。它是该任务已审查的提交序列中第一个带完整 Web 的冻结构建，用独立的预发布版本号（与 vB 不同，写进包的 manifest），并留下构建记录：提交、tree、Cargo.lock 与 web/package-lock.json 的 sha256、构建命令与工具版本、包与二进制的 sha256、保存位置。观察 AC-057-05 之前两个包的身份写进场景的清单；vB 由候选 C 按同一记录重新构建，核对与候选相符。镜像与依赖的钉定、冷启动与收尾的耗时估算在排 VM 矩阵之前记下。
- 每个实现任务的简报都附一张逐 TEST 的表，列为：期望的输入与手写期望值的来源、夹具版本（sha256）、可见元素的选择器（选择器只认行，不含期望值）、原始输出的路径、反例。至少写入下列反例：两类 403（FORBIDDEN 的两种 reason 与 SPEC_APPROVAL_NOT_USER）、缺少的路由、跨项目而端口或 Run ID 相同、费用只知道一部分、摘要被截断（CR-065）、账本头在放行前已前移。

### 8. 每条 AC 的依赖闭包（CR3R-02）

下表按每条 AC 实际用到的能力列出提供者（该 AC 所属任务本身或其祖先）。r2：M4 的任务对象已在 main 的 DAG 中（T05 至 T08、T10 至 T12 尚未完成），M5 的任务取自 CR-030 r2 的 DAG（M6-T01 依赖 M5-T04，M5-T04 依赖其全部实现任务）；脚本在“main 加 CR-030 r2”的副本中核对表里点名的每个任务都是所属任务本身或其祖先，并以“删去一个祖先”的反例证明脚本会失败（见“验证方式”）。任务名出现在图中不等于它已完成；M6-T01 领取时按实际应用的 M5 重核。所需检查的交付者（validate_bundle 的归属规则）都在本任务或其祖先中。

| 任务 | AC | 检查 | 实际用到的能力与提供者（本任务或其祖先） |
|---|---|---|---|
| M6-T02 | AC-057-05 | web-e2e | 带 Web 的 vA、vB、最小安装与访问步骤、资产查找、升级重启（本任务）；双 OS 全新 VM 与 VM 内浏览器驱动（M5-T08）；安装、systemd --user unit 与 deployment 脚本（M2-T14）；host 的发现与拉起（M2-T12、M2-T06）；用户操作的受理与 FakeAgent 世界（M2-T13） |
| M6-T02 | AC-058-01 | web-e2e | hoh web 入口、外壳路由、资产的 Content-Type 与 token 处理、listSpecs 与 getCapabilities 的路由（本任务）；host 的发现与拉起、Host/Origin/token、SSE（M2-T12、M2-T06、M2-T14）；PauseRun（M2-T06）；团队配置的模型名（M2-T07）；hoh -p --detach 与 FakeAgent 世界（M2-T13） |
| M6-T02 | AC-058-02 | web-e2e | 七个页面、listSpecs、getCapabilities、getSettings（本任务）；getRun 的 progress、ui、status、activity 投影与 TUI 状态栏四组（M4-T06、M4-T02）；/v1/timeline、BlockDescriptor 与归属（M4-T03、M4-T09）；八类块（M4-T05）；evidence、artifact 与 text_kind（M4-T03）；tasks 路由与规格索引（M3-T07、M3-T02）；acceptance 与 issues（M2-T18）；team、待生效变更、交接与能力探测失败（M2-T07、M2-T17、M2-T15）；Prompt 各层与修订（M3-T03）；费用与预算投影（M2-T19）；发布验证的范围（M5-T07） |
| M6-T07 | AC-058-03 | web-e2e | Web 与 TUI 的团队编辑与提交，含职责覆盖、两级 fallback 与自定义职位（本任务）；生成的客户端、路由核对与基本操作（M6-T02）；SetMode、SendInput 与 TUI 的模式切换和输入（M3-T09、M4-T02、M4-T07）；PauseRun、ResumeRun（M2-T06、M2-T13）；ConfigureTeam 与 checkpoint（M2-T07、M2-T17） |
| M6-T07 | AC-058-04 | web-e2e | 待生效与交接的显示（本任务）；团队 revision 与绑定（M2-T07）；checkpoint 交接与 role_epoch（M2-T17）；能力探测与失败（M2-T15）；实际解析的模型与 activity 投影（M4-T02、M4-T06、M4-T09）；Team 与 Overview 页（M6-T02） |
| M6-T07 | AC-058-05 | web-e2e | RevisePrompt、编辑器与预览（本任务）；四层 Prompt、覆盖文件与漂移（M3-T03）；装箱（M2-T09）；命令服务与幂等（M2-T12）；迁移的升级与备份恢复（M5-T05）；只读的各层视图（M6-T02） |
| M6-T07 | AC-060-04 | tui-pty | 两端同一命令与差异（本任务）；TUI 的设置与团队页、PTY 与 tui-pty 检查（M4-T08、M4-T02、M1-T08）；输入与粘贴（M4-T07、M3-T09）；ConfigureTeam、fallback 与能力匹配（M2-T07、M2-T15）；交接（M2-T17）；生成的客户端（M6-T02） |
| M6-T07 | AC-060-05 | web-e2e | RevisePrompt 的基准比较与提交（本任务）；覆盖文件与修订（M3-T03）；实际派发的输入与摘要（M2-T09、M3-T03）；TUI 设置页（M4-T08）；命令服务与 kill -9 恢复（M2-T12、M2-T05）；页面（M6-T02） |
| M6-T05 | AC-059-01 | web-e2e | 页面的事件存储（本任务）；web-e2e 检查与 web/ 工程（M6-T02） |
| M6-T05 | AC-059-02 | web-e2e | 断线续接与有界启动（本任务）；页面与外壳（M6-T02）；SSE 的 replay/live（M2-T12）；有界历史与分页（M4-T03、M4-T10）；FakeAgent 世界（M2-T13） |
| M6-T05 | AC-059-03 | web-e2e | 快照重同步、host 的 cursor_ahead 与重新授权（本任务）；分页游标的 generation 与 410（M4-T03）；getRun 的 watermark（M2-T12）；启动 reconcile 的恢复事件（M2-T05）；真实的备份与恢复（M5-T05）；PauseRun、ResumeRun（M2-T06、M2-T13）；页面与 hoh web（M6-T02） |
| M6-T05 | AC-059-04 | web-e2e | 队列上界、溢出续接、超大单条事件与 e2e 构建的消费暂停接缝（本任务）；SSE 按页读取（M2-T12、M4-T03）；SendInput（M3-T09）；页面与 web-e2e 检查（M6-T02） |
| M6-T05 | AC-059-05 | web-e2e | 重新授权、只认 bad_token 的触发、同源交接、getRun 的 project_id 与它的核对（本任务）；hoh web 与外壳、403 的 details.reason（M6-T02）；host 每次启动换 token、host.json 与 SSE 续接（M2-T12）；占用缺省端口的隔离环境（M5-T08）；FakeAgent 世界（M2-T13） |
| M6-T05 | AC-060-01 | web-e2e | 冲突显示与控制命令的重提（本任务）；SetMode 与 STALE_REVISION（M3-T09、M2-T12）；TUI 的 /plan 与 409 处理（M3-T09、M4-T02）；PauseRun（M2-T06）；页面（M6-T02） |
| M6-T05 | AC-060-02 | web-e2e | 同 key 重试与 409 之后的新 key（本任务）；幂等重放、KEY_REUSE 与 HostHooks（M2-T12）；SendInput 与 input_queue（M3-T09）；输入四态的查询（M4-T03、M4-T07）；写者来源的判定（M5-T06）；页面（M6-T02） |
| M6-T05 | AC-060-03 | web-e2e | 冲突显示（本任务）；Settings 的真实编辑器（M6-T07）；ConfigureTeam 与团队 revision（M2-T07）；ApproveSpec 与 SPEC_CONFLICT（M3-T02）；spec_approval 问题与批准来源（M3-T04）；Specs 页面（M6-T02） |
| M6-T08 | AC-061-01 | web-e2e | 键盘流程、焦点与 axe-core（本任务）；页面（M6-T02）；团队与 Prompt 编辑（M6-T07）；重连与缺口提示（M6-T05）；ApproveSpec 与来源判定（M3-T02、M3-T04）；SetMode、SendInput（M3-T09）；PauseRun、ResumeRun（M2-T06、M2-T13）；ConfigureTeam（M2-T07）；AnswerQuestion 与 CancelRun（M2-T13、M2-T06）；证据与 artifact（M4-T03） |
| M6-T08 | AC-061-02 | web-e2e | 响应式布局与菜单的验收（本任务）；页面（M6-T02）；编辑器（M6-T07）；重连后的时间线（M6-T05）；时间线分页（M4-T03）；SetMode、SendInput（M3-T09） |
| M6-T08 | AC-061-04 | web-e2e | 三种配置的浏览器验收（本任务）；规范地址、按 [web] host 绑定与 Host/Origin 校验、403 的 details.reason、hoh web 打印的地址、Overview（M6-T02）；[web] 配置的加载与快照（M2-T07）；host 的拉起、端口与 host.json（M2-T12） |
| M6-T06 | AC-065-01 | integration | 工作分支、候选的 source 与本地交付（本任务）；BUILD Run 跑到 COMPLETED（M3-T04、M2-T13）；冻结与未跟踪文件的拒绝（M2-T10、M2-T16）；恢复引用与提交的区分（M5-T06）；发布验证与 releases 行（M5-T07） |
| M6-T06 | AC-065-02 | recovery | push 与建 PR 的 effect、交付屏障与清扫接缝及其核对、核验 checkout 的登记与清扫保留（本任务）；运行目录清扫器与在途持有（M2-T16）；effect ledger、UNKNOWN_EFFECT、kill -9 reconcile 与 recovery 检查（M2-T05）；WAITING_EXTERNAL（M2-T19）；发布验证（M5-T07） |
| M6-T06 | AC-065-03 | integration | CI 轮询、来源核对、修复去重与 Issue（本任务）；Issue 与 Commander 唤醒（M2-T18、M2-T08）；任务依赖与单写者（M2-T03）；可控时钟与等待（M2-T19）；复发与有界审查（M5-T02） |
| M6-T06 | AC-065-04 | integration | 合并观察、F 的取得与再核对、核验 checkout、冻结驱动的对象库根参数、最终交付候选与改为本地交付（本任务）；冻结（M2-T10、M2-T16）；运行目录与验证、汇合（M2-T16、M2-T18）；可控时钟与等待（M2-T19）；NEED_DECISION 的问题与作答（M2-T13）；发布验证与 V 的身份（M5-T07） |
| M6-T06 | AC-065-05 | integration | merge 更新、早期编译检查与冲突提问（本任务）；写者租约（M2-T03）；NEED_DECISION 的问题（M2-T13）；冻结与重新验证（M2-T16）；发布验证（M5-T07） |
| M6-T06 | AC-056-06 | integration | 最终 SHA 的取得、重新冻结与重新验证（本任务，REQ-065）；发布义务、scope 与按提交绑定的判定（M5-T07）；冻结与候选身份（M2-T10、M2-T18） |
| M6-T03 | AC-066-01 | deployment | 文档执行器（本任务）；全新 VM 设施（M5-T08）；install.sh 与 deployment 检查（M2-T14）；hoh web（M6-T02）；设置与 Prompt 的命令（M6-T07）；hoh doctor（M1-T07）；文档中的 Git 交付配置（M6-T06） |
| M6-T03 | AC-066-02 | deployment | manifest、web_assets 与第三方声明（本任务）；外壳与 WEB_ASSETS_UNAVAILABLE（M6-T02）；安装（M2-T14）；全新 VM 设施（M5-T08）；hoh doctor（M1-T07） |
| M6-T03 | AC-066-03 | deployment | 卸载与重装的比较（本任务）；全新 VM 设施（M5-T08）；卸载保留数据与 unit（M2-T14）；hoh -p --detach 与 no_spec（M2-T13）；attach（M2-T06） |
| M6-T03 | AC-061-03 | deployment | ssh 转发（本任务）；全新 VM 与 VM 内的浏览器和 PTY（M5-T08）；hoh web、外壳与规范 authority（M6-T02）；键盘路径（M6-T08）；重连与收敛（M6-T05）；host 的拉起（M2-T12）；SetMode（M3-T09）；ApproveSpec、AnswerQuestion 与 REPLY 三个入口的来源判定（M3-T04、M2-T13）；安装（M2-T14） |

### 9. 独立期望值与显示断言（r2，RF-006）

先例是 DC-CTXUSE 第 2、3 部分（占用与用量分开、历史不冒充当前、独立验收）与 IAUD 独立审计：API、TUI 与数据库一致时三者可能同样错误，所以每一层都要先与独立的期望值比较。

**共同规则。** 启动 HoH 之前，由人手根据公开的生产者输入、已知的夹具改动、源文件与外部时钟写出带版本的期望表，行键为项目、Run、规格、候选、职位、epoch、Attempt、会话与状态转移。期望值不由产品代码、产品的派生函数或 API 响应得出。product 测试用受控的公开输入驱动真实适配器的生产路径、真实 host、已安装的浏览器构建与可见界面。保留六类原始输出：控制输入、期望表、生产者记录、HTTP 与 SSE、同一 H 的 PTY（有对应处）、可见的 DOM 文字与可访问名称，并逐格给出判定。测量的是排版之后的控件。只要某页的页头、详情或预览显示了某项事实，就按下面的规则断言；不要求每一页都有费用或 token 控件。每页至少有这些反例：正确的行显示错误的值；正确的值显示在错误的职位或隐藏节点上；过期的重复项；API 与页面同错；漏掉一格。

**七页的期望。**

| 页面 | 手写的期望与观察的显示 |
|---|---|
| Overview | 另用 AC-014-01 形状的夹具：验收 2/3、blocked 2、open 2、reopened 1；新候选 0/3；没有批准的规格 0/0；DEGRADED 单列。阶段与当前任务、生效与待生效模式取手写表。原有的 4 PASS、1 FAIL 夹具保留。索引重建期间显示“重建中”，不显示为没有数据 |
| Specs | 手写的修订 2、3 条 REQ、7 条 AC、已知的检查对应、一个待批变更与独立算出摘要的索引；比较可见的树、当前与待批的修订、批准问题。索引过期或不可读时不得显示为已批准 |
| Team | 两个职位、两个 epoch，区分配置的模型 X、实际解析的 Y、待生效的 Z 与缺失；配置值在 Settings，实际值在当前 Attempt。职位对应的占用、用量、费用、活动与最近时间，含未聚焦的职位 |
| Timeline | 三个层级、身份交错的公开事件；可见的 block_id、标签、时间、次序、缺口、“分析”、压缩与历史用量；钉住历史、滚出、逐出、翻回、重连。最后应用的 seq 与状态的 H 分开显示 |
| Quality | 按登记的观察、测试、diff 与证据身份计数；七条 AC 为 4 PASS、1 FAIL、2 没有观察，没有一条多算；候选、范围与检查时间；下载摘要等于夹具字节的摘要。含过期、孤立、损坏、缺失、低空间与只属发布的结果，适用范围之外不得显示为通过 |
| History | 两个时间窗由外部时钟隔开的 Run，模型与用量不同；最新在前；显示开始或耗时之处与窗口相符；旧详情在切换与重连后仍是历史，选回当前时只恢复身份相符的最新一项 |
| Settings | 与独立保存的夹具比较：选择、fallback 次序、上限与单位、生效与待生效模型、Prompt 预览与修订摘要；用量、容量、预算上限、预留、已知费用、估计与未知分开；TUI 的对应编辑器在真实 PTY 上按字段所在行核对 |

**数值与历史的对照。**

1. 占用不是用量。公开向量（CR-064 分支 `79c046534` 的 `public_stream/tests.rs`）中占用 39,714、上限 258,400，手算 floor(39714 × 100 / 258400) = **15%**；累计输入 397,490 绝不作分子，显示 153% 即失败，即使 API 与 TUI 一致。另测 25/100、任一侧缺失、上限为 0，以及明确支持的超过上限的真实值（不悄悄截到 100%）。Claude 的样例：输入 100 加缓存写入 200 加缓存读取 700，占用为 1000，与累计用量分开。Pi 没有上限时百分比为 unknown。
2. 用量与费用（ADR-037 的 TOKACCT 规则）。同一会话、次序清楚、刻度可比的累计基线 1000 与下一读数 1400，该 Attempt 的消耗显示 400。全部被拒且每个都有独立的拒绝证据、又没有用量的序列可以是测得的 0；缺少证据的不可以。刻度改变、前任重叠、改写、用量缺失、提供方拒绝、缺少价格各有一例。一个绑定已知 1.25 USD 而另一个未知时，显示“已知部分”1.25 与缺少者的身份和原因；都未知则为 unknown；不编造合计，不从订阅推算费用。
3. 历史。同一职位、同一会话先后有 A1、A2，之后新 epoch 的 A3；再注入 A1 迟到的用量、工具完成、公开摘要、终态与费用：它们仍可在 A1 的历史中读到，不覆盖 A2、A3 的模型、状态、时间、分析与预算。含一个在 256 条以上其他事件之后仍没有自己事件的最新 Attempt；真实的压缩完成后占用先缺失、再出现新值；重启、断线、回放与逐出。当前 Attempt 离开 RUNNING 之后提交的自己的最后样本，不同于已被取代的 Attempt 的迟到事实。
4. 活动与时间。真实的工具开始与结束、服务重试、调度等待、压缩、空闲、只知存活与监看中的 Commander；以外部 UTC 读数夹住一次真实的转移，核对正确职位显示的最近活动在显示精度内落入其间，其后到达的旧事件不推进它。耗时以 Run 的创建与观察夹住，包含等待批准与暂停。Git 分支按 getRun 应答时独立读出的当前分支核对，它是环境事实，同一 H 上可以变化。屏幕上另一个职位处放一个等于期望值的诱饵。
5. 摘要截断（CR-065，已批准，尚未在 main 上）：清理后的 UTF-8 超过 N 时取不超过 N−3 字节的最长整字符前缀再加“…”。N=512：600 个 ASCII 为 509 加“…”，300 个三字节字符为 169 个加“…”，恰 512 字节不变（含原本就以省略号结尾者），513 字节带标记；未知种类的名称 N=128 同理。完整的公开文字仍可取得。

**以 M4 的验收为准。** main `841d1cdb2` 上 Codex 的上下文百分比仍以累计输入为分子，P1（占用）与 P2（历史绑定，CR-064）没有合并或验收。M6 的页面不为未合并的生产者背书：M6-T02 领取时以届时已验收的 M4 产出重核上面的输入与字段，有差异时先解决差异再冻结测试，不以改期望值的办法让两端一致。

### 10. 遗留清单与独立审计的去向（r2）

每项只写 M6 的消费者与要验证的内容；原来的归属不变，已关闭的项只作回归。

| 来源 | M6 的消费者与内容 |
|---|---|
| BKL01 listSpecs 没有路由 | M6-T02，TEST-058-02：两页之间的修订次序、已批准摘要、变更请求的基准与状态、树与 AC→检查，对照手写的 Git 夹具；空、无效游标、并发修订、源缺失；读取不产生命令，authority 或 token 被拒时没有数据 |
| BKL02 getCapabilities 没有路由 | M6-T02 实现并逐项核对路由；M6-T07 把能力与可用性、配置的职位分开显示；不含凭证 |
| BKL03 kit 的 BUNDLE-MANIFEST 漂移 | 与已安装产品的 manifest 不是一回事；M6-T03 只绑定后者，前者由 M7 核对 |
| BKL04 斜杠命令与粘贴 | M6-T07，TEST-060-04：精确的选择、多行与控制字符、取消、草稿可见、/settings 与 /statusline 的区别；粘贴与未知命令不安排修改 |
| BKL05 Prompt 中的开发路径（已关闭） | M6-T07 核对已安装的预览与 Skill 索引，M6-T03 核对没有开发仓库时的使用，M6-T02 隔离 host 与子进程的环境而不改真实的来源判定 |
| BKL06 socket 路径 107 字节上限 | M6-T03 写进文档与 doctor 的说明，M6-T02 测过长的项目根 |
| BKL07 选中项滚出屏幕 | M6-T05、M6-T08：尾页加载、选择、筛选、翻页、缩放、重新加载之后，选中项在可见区域或显示正确的空状态 |
| BKL08 并发拉起与失效端点 | M6-T02、M6-T05：并发打开、503 GONE 之后的旧端点、重新发现失败、重启与就绪延迟，始终一个 host；只有健康检查不能证明身份；有可见的错误与总期限，没有无限重启 |
| BKL09 就绪阻塞的解除 | 仍归 M4；M6-T02 只做回归，区分合法解除与无关的待批 |
| BKL10 上限缺失、用量为空、提供方错误 | M6-T02、M6-T05、M6-T07：保留 unknown 与原因，不从错误推断用量，不把别的绑定的值记到当前模型 |
| IAUD 001、002 | M6-T02、M6-T05：占用独立核对、超过 256 条事件的当前 Attempt、分析在 STARTING 与 RUNNING 时的重置；前提是 P1、P2 合并并验收 |
| IAUD 003 | M6-T02、M6-T07：未聚焦职位的活动与迟到的 current=false 干扰项 |
| IAUD 004、011 | M6-T02、M6-T05、M6-T08：折叠摘要的手工计数、逐出、展开、省略数、缓存上限、读取进度、空与缺口，各自变异 |
| IAUD 005 | M6-T02、M6-T05：上文的 CR-065 截断；第一页之后的读取进度 |
| IAUD 006、007 | M6-T02、M6-T05：最近活动与 Run 耗时用外部时钟 |
| IAUD 008、009 | M6-T02：应答时的当前分支与手工对应的阶段 |
| IAUD 010、012 | M6-T02、M6-T05、M6-T07：P2 之后重核最近活动的身份；页头或正确的职位行，另有诱饵 |
| IAUD 013、014 | M6-T02 保留上游的独立对照；裁定没有新的阻断断言 |

## 对未应用规格的假设（M6-T01 领取时逐条重核）

M6 在 M4、M5 之后实现。本稿写于 CR-028 已批准未应用、CR-030 与本稿并行起草之时。下列每条若在领取时不成立，先修订本 CR 并重新审查，再应用。

r2 重核：CR-028 已应用；看板上 M4-T01、T02、T03、T09 已完成，T05 至 T08、T10 至 T12 与 T04 仍为 pending（已有切片合入 main，P1、P2 与 M4 的最终验收未完成），CR-030 已由 r2（APPROVED，`prep/M5-T01-spec-r2`）取代第 1 稿但仍未应用，CR-026 已应用且 M3 已完成。前两列是 r1 的原文，最后一列是 r2 的处置；M6-T01 领取时按那时的 main 再核一遍。

**M4（CR-028，已批准于 `dde5109f`，未应用）**

| ID | 假设 | 用到它的地方 | r2 处置（main `841d1cdb2` 与 CR-030 r2 `55f7aad8`） |
|---|---|---|---|
| A4-1 | getRun 的快照与 watermark H 在同一读事务；`projection.progress`（n/m、degraded、open、reopened）与 `projection.ui`（待生效模式、阶段/任务等）由 M4-T06、M4-T02 交付，TUI 状态栏的四组（mode、阶段/任务、n/m、blocked/open/reopened）取同一投影 | REQ-058 行为 4，AC-058-02 | 沿用并扩展：M4-T06 交付 progress，M4-T12 核对小屏；getRun 的 projection 有 ui、progress、status、activity 四个并列字段，读自同一事务；索引重建时为 200 加 index_status，不得显示为没有数据 |
| A4-2 | `/v1/timeline`、`TimelinePage`、`BlockDescriptor` 与稳定的 `block_id` 由 M4-T03（查询）与 M4-T09（归属）交付；evidence 路由与 artifact 的 Range、ETag 由 M4-T03 交付 | AC-058-02、AC-061-02、AC-059-03 | 沿用并扩展：归属 M4-T09，查询 M4-T03，块动作 M4-T05；另守 CR-060 的登记来源与 CR-063 的 text_kind |
| A4-3 | 分页游标绑定派生索引的 generation，重建提交后旧游标为 410 `CURSOR_EXPIRED` 且顶层 `snapshot_watermark`；有 debug 接缝触发同一重建函数；超过已提交水位的分页游标按无效（400/404）处理 | AC-059-03 (b)；C3 的一致性 | 沿用，分开写：换 generation 后旧页为 410 并带顶层 snapshot_watermark；未来或无效的页游标在项目路由为 400 QUERY_INVALID、在 Run 路由为 404；重建中为 503 DB_BUSY/index_rebuilding。只重启不产生 410 |
| A4-4 | v1 不删除权威事件，SSE 的 410 在产品中不可达，只以 stub 覆盖客户端处理；SSE 的 409（after 与 Last-Event-ID 矛盾）保留 | REQ-059 行为 4、5；AC-059-03 (c) | 沿用；高游标的拒绝在 main 上确实没有，由 M6-T05 实现：在写出任何 SSE 字节之前比较，等于 H 接受，矛盾 409 优先 |
| A4-5 | 客户端缓存上限 1000 个块描述、4 MiB 正文、2 个在途页；503 `STORAGE_LOW_SPACE`、`DB_BUSY` 的 details | REQ-059 行为 6 的量级；REQ-060 失败模式 4 | 沿用并扩展：1000 个描述、4 MiB、两个在途页是全部读取者共用的上限，与 C15 的队列界限分开；CR-062 的有界历史与超大单条事件另有规则 |
| A4-6 | CR-028 的应用清单在 M6-T03 的 done_when 追加“准备隔离 24.04 实例与版本记录”；本 CR 的 M6-T03 已照录这一句（“以 M4-T01 实际写入的文字为准”），应用时以那时的文字替换 | 第 7 节 M6-T03 | 已替换：第 7 节 M6-T03 照录 main 的实际句子与 CR-030 r2 的追加句 |
| A4-7 | CR-028 的迁移编号预定为 003；本 CR 不加迁移 | 第 2 节第 5 条，C19 | 已过时：main 已有 001 到 006，CR-064 另占 007。C28 的新命令种类需要一个前向迁移，编号取应用时 main 的下一个，不预留 |
| A4-8 | CR-028 改 openapi 的路径与本 CR 新增的 `/`、`/assets/{asset}` 不重名 | 第 5 节 | 成立：main 的 openapi 没有这两条路径 |
| A4-9 | M4 的 TUI 对 SetMode 的 409 不自动重发、不改显示的模式（CR-028 的 AC-010-02） | AC-060-01 中 TUI 一方失败的情形 | 成立，只对 SetMode：SendInput 得到 409 后以新 key 提交是另一条既有规则（AC-010-02），REQ-060 行为 3 已分开写 |
| A4-10 | CR-028 的 UI 读模型绑定 `project_id`（CR-028 决定部分：“UI 读模型绑定 project_id/run_id/…/watermark”），页面经 getRun 可读到它（今天 getRun 的 `projection` 是开放对象，没有 project_id）；若 CR-028 应用后 getRun 读不到 project_id，M6-T01 应用前在本 CR 中改为由 M6-T05 在 getRun 的 projection 中加入它并重新审查 | REQ-059 行为 7、AC-059-05 (b) | 不成立：getRun 的响应与 schema 都没有 project_id。按本行的后备办法改为由 M6-T05 在 projection 中加入（第 5、7、8 节）；缺少时不采用新 token |
| A4-11 | CR-028 不改 `components.responses.Forbidden`，并保持“403 的 token/Host/Origin 语义不变”（CR-028 §2）；它的 AC-012-03（TUI 以旧 token 得到 403 后整个连接按过期处理、保留草稿）只依赖状态码，不依赖 403 没有 `details`，所以 C25 增加 `details.reason` 不改变它的判定；若 CR-028 应用时改了 Forbidden，M6-T01 在那时的对象上只替换 description | 第 5 节；C25；AC-058-01、AC-059-05、AC-061-03、-04 | 部分成立：Forbidden 的说明未改，AC-012-03 不变；但批准来源的 403 是另一类，C25 收窄见 C29 |

**M5（CR-030 第 1 稿，`prep/M5-T01-spec` 的 `6c0fc5b6`，设计审查中、未批准）**

| ID | 假设 | 用到它的地方 | r2 处置（main `841d1cdb2` 与 CR-030 r2 `55f7aad8`） |
|---|---|---|---|
| A5-1 | REQ-056 的发布验证（对最终候选的全范围验证，由 Runtime 触发，使 Run→COMPLETED 可以满足）按候选进行，可以在任意新冻结的候选上再做一次，包括从核验 checkout 冻结的最终交付候选；`releases` 行绑定通过它的候选。CR-030 第 1 稿把 REQ-056 交给新任务 M5-T07，以持久的 release_validation_id 绑定 run/spec/candidate；闭包表据此写 M5-T07（待 CR-030）。若批准的 CR-030 再改归属或不允许对新候选再做一次，M6-T01 应用前修订本 CR | REQ-065 行为 3、6；AC-065-01、-02、-04 | 已由 CR-030 r2 取代：M5-T07 的完整发布证据契约见第 2a 节；对最终提交再做一次验证是允许且必需的 |
| A5-2 | REQ-044（可恢复版本：保存失败分支，回到已验证基线，不 reset 用户未提交的改动；CR-030 第 1 稿规定建立指向失败候选的失败分支与新的恢复提交，归 M5-T06）若规定 HoH 创建或切换分支，本 CR 的“HoH 不切换工作分支、HEAD 离开工作分支即提问”须与之对齐：由 REQ-044 规定的切换不算“被用户切走” | REQ-065 行为 1，C10 | 已解决：M5-T06 的恢复引用与授权的 CAS 前移不算用户切走；真正不同的 HEAD 仍按 C10 停下 |
| A5-3 | REQ-057（运行时 UX 与部署验证：PTY/浏览器/安装/升级/回滚的实际流程）若有用到浏览器（web-e2e）的 AC，它的实现任务只能在 M6-T02 之后；若 CR-030 把这类 AC 交给 M6 的任务，M6-T01 应用时把它并入合适的 M6 任务并保持每任务至多 2 项需求、8 条 AC；若 CR-030 先建了全新 VM 的测试设施，M6-T03 复用它而不另建（CR-030 第 1 稿：REQ-057 归 M5-T08，其 AC 用两种全新 VM 验证 HoH 对目标工程的部署与浏览器流程，不验证 HoH 自己的 Web；M6-T03 应用时核对能否复用其 VM 设施） | 第 7 节 | 条件已触发：目标项目的浏览器流程归 M5-T08，HoH 自身的归 M6-T02（AC-057-05）；VM 设施复用 M5-T08 |
| A5-4 | REQ-063（备份与迁移）的恢复会让数据库回到较早的 seq；AC-059-03 (a) 不依赖它（测试自己在停机时复制数据库文件），只要求页面对这种游标按快照重同步 | AC-059-03 | 沿用并补充：停机复制数据库的确定性子例保留，另加一例用 M5-T05 真实的备份与恢复 |
| A5-5 | CR-030 若新增 ErrorCode，与 `WEB_ASSETS_UNAVAILABLE` 不重名；若新增 SQL 迁移，本 CR 不受影响 | 第 3 节 | 没有重名；应用时再核对迁移头、命令形状与新增的码 |
| A5-6 | CR-030 若给 M6 的任务追加 done_when（如 CR-028 对 M6-T03 那样），应用时并入 | 第 7 节 | 条件已触发且不止 done_when：CR-030 r2 改了 M6-T02、T03、T04 的需求、AC 与检查范围，已在第 7 节合并 |
| A5-7 | CR-026 应用时的更正把“同类问题连续两轮即先写设计修正”“轮数上限”“运行中 STEER 绑定代码提交或候选”交给 M5-T01；本 CR 不处理它们。Web 的 SendInput 沿用 M5 定下的绑定方式，不另定 | REQ-060；docs/24 的复核 | 按 CR-030 r2 绑定：输入的目标候选与生效的后继都显示，旧 epoch 保留为历史；收敛规则归 M5 |

**M3（CR-026，已应用，实现进行中）**

| ID | 假设 | 用到它的地方 | r2 处置（main `841d1cdb2` 与 CR-030 r2 `55f7aad8`） |
|---|---|---|---|
| A3-1 | 批准的来源判定对 TCP 连接“由本机连接表找到对端进程”（REQ-008 行为 1）：浏览器进程与经 SSH 转发时 VM 中该用户的 sshd 会话进程都不带 Attempt 标记、不在 Attempt 的 cgroup 中，判为 user | AC-061-01、AC-061-03 | 对转发不成立，对本机有条件成立：对端是 sshd 会话进程时来源为 origin_unknown，不是 user；有效的 token 与成功的 SSH 登录都不构成批准权。见 OPEN — owner decision OQ-M6-1 |
| A3-2 | ApproveSpec 的摘要不符为 409 `SPEC_CONFLICT`，details 含 expected 与 actual（REQ-034） | AC-060-03 | 对本例成立：S2 等于待批摘要、重新生成的树为 S3、来源是用户、revision 未过期时才得到 409；来源先判 |
| A3-3 | SetMode、SendInput、`run.mode_change_pending` 与输入四态由 M3-T09 交付 | AC-058-03、AC-060-01、-02 | 沿用，并加上 M4-T02 的模式与输入语义、M4-T03 的分页与 M5-T06 的写者来源；四种输入状态各自核对 |

## docs/24 的复核（CLAUDE.md：细化任务写 CR 前先读 docs/24）

（r1 当时的结论，r2 已取代：）docs/24 明确点给 M6 的只有第 5 节“已推送分支只追加提交 → REQ-065”一条；其余与 M6 相关的条目逐条处理如下。CR-026 应用时的更正把两项部分覆盖的条目（2.3 的设计修正与轮数上限、2.7 的 STEER 绑定）交给 M5-T01，不在本 CR 中处理（A5-7）。

| docs/24 条目 | 结论 | 依据 |
|---|---|---|
| 第 5 节：主会话在已推送的 PR 分支上 rebase 后强制推送（REQ-065） | 吸收 | REQ-065 行为 4、7 与决定：从不 force push、不 rebase 已推送的分支，目标分支前移用 merge；AC-065-02 断言所有 push 不带 `--force`/`--force-with-lease`，AC-065-05 断言远端历史含原分支头、全程无 force 与 rebase |
| 第 5 节：非登录 shell 缺 `XDG_RUNTIME_DIR`（REQ-006） | 吸收进文档实跑 | REQ-066 行为 4：文档命令经非交互、非登录的 ssh 会话在全新 VM 中执行，与用户经 SSH 使用无桌面 VM 的方式相同；缺少的环境要么由产品处理，要么由文档写出并被实跑（AC-066-01） |
| 第 5 节：`/tmp` 是共享配额的 tmpfs（REQ-064） | 吸收进任务的 done_when | VM 镜像、VM 磁盘、Playwright 的浏览器与缓存都放在项目盘（M6-T02、M6-T03 的 done_when）；产品行为属 REQ-064（M4） |
| 第 5 节：嵌套的运行继承外层检查的 `HOH_EVIDENCE_DIR`（REQ-025、REQ-053） | 吸收进任务的 done_when | web-e2e 与 deployment 中被测的 host 在去掉外层检查变量的环境中运行（M6-T02 的 done_when） |
| 第 5 节：打包脚本猜测产物路径（REQ-069） | 部分覆盖，其余留 M7 | REQ-066 行为 1、2 与 AC-066-02：发布包中二进制、资源与 Web 资产的版本与 commit 两两核对，web/ 与二进制不一致时拒绝提供；“由构建工具说出产物路径”属交付真实性（REQ-069，M7-T01） |
| 第 5 节：改受锁契约后只跑了 bundle 与指名测试（REQ-033、REQ-052） | 吸收进应用步骤 | 本 CR 增加一个 ErrorCode：应用提交同时改 Rust 枚举并跑完整的 `cargo test --workspace --locked`（见“基线”行与“应用时的步骤”）；副本中已演示不改 Rust 枚举时 protocol_roundtrip 变红（见“验证方式”） |
| 2.5 消息交叉与未确认的指令（REQ-022；M4 的 Team 视图显示未确认的指令） | 沿用 M4 | Web 的 Team 页取与 TUI 相同的投影（AC-058-02 逐字段对照）；未确认指令的显示由 CR-028 定义 |
| 2.6 只清理自己登记的资源 | 吸收进测试设施 | VM、bare 仓库、sshd 与浏览器进程都按确切路径与 pid 登记、结束时只清理自己登记的；产品中最终交付候选的核验 checkout 与 `refs/hoh/delivery/<run_id>/` 引用也按登记的确切路径或引用名移除，核验 checkout 从创建之前到冻结结束由登记与进程内持有保护、不被运行目录清扫器删除（C27），遗留的核验 checkout 在重启后按登记路径删除（REQ-065 行为 6）（M6-T03 的 done_when“结束即删”的对象是本次 `mktemp -d` 的目录） |
| 1.1–1.3、2.1–2.4、2.7、3.1–3.3、4.1–4.2 | 不在 M6 | 分别属于 M2–M5 已定或 M5、M7 的细化（各条“落地时机”）；Web 只显示 Runtime 已有的事实，不改变这些机制 |

**r2 的补充（RF-009）。** docs/24 此后增加了与 REQ-065 直接相关的九条，CR-030 r2 的吸收表把它们交给 M6。逐条落到 AC 的子例或 done_when；“rebase”一词在原条目中说的是取得最新基线，HoH 的做法仍是 C7、C8：在写者租约下 merge，从不 force push，由外部有权者合并 PR。

| 教训 | docs/24 | 去向 |
|---|---|---|
| L01 派发修复前先查是否已修 | 2.24 | REQ-065 行为 9；TEST-065-03：相同指纹的修复已在目标分支或排队时不派写任务；没有匹配与查询过期各一例 |
| L02 同一上游原因只有一个修复负责人 | 2.25 | REQ-065 行为 9；TEST-065-03、-05 |
| L03 整树门禁合入后刷新各分支的清单 | 6.1 | REQ-065 行为 7；TEST-065-05，不静默放宽 |
| L04 重测试合入前实测 CI 耗时 | 6.2 | M6-T02、M6-T06 的 done_when |
| L05 长分支按切片边界跑目标平台矩阵 | 6.7 | TEST-065-03（缺少要求的平台不算通过）；M6-T02 的 done_when |
| L06 CI 的父提交可能已过期 | 6.10 | REQ-065 行为 5 与失败模式；TEST-065-03、TEST-056-06 |
| L07 各自通过的分支合起来未经测试 | 第 5 节 | REQ-065 行为 6、7；TEST-065-04、-05；C18 不变 |
| L08 文字上无冲突的合并仍可能编译失败 | 第 5 节 | REQ-065 行为 7；TEST-065-05：先做全目标编译检查，失败即停，不算满足任何检查 |
| L09 forge 拒绝变基合并 | 第 5 节 | REQ-065 行为 10；TEST-065-03：读实际字段，“约 100 个提交”只是历史事故 |

其余新增条目不改变需求的归属，作为实现与验收的约束由任务简报带上：

| 主题（docs/24） | 受约束的任务与要点 |
|---|---|
| 等待、检查点与中断的长作业（1.x、2.x、6.3–6.5） | M6-T02、T03、T06：工作、等待与收尾分别有上限；中断留下身份；不建第二个调度器 |
| 只清理自己登记的资源 | 全部：确切路径、PID 加启动时间；VM、浏览器、sshd、Git、checkout 与子进程按依赖次序关闭；“看不到”不等于“已退出” |
| 审查反例与断言 | 全部：每条审查反例与每处改动的断言都有独立的失败测试；要求非零的预期覆盖；同类问题重复时先写设计修正 |
| 简报与环境说明 | M6-T07：环境说明不进入产品文案；不把所有失败归因于锁漂移 |
| 一个事实一个推导 | M6-T02、T05、T07：页面不另算状态；不在受理之前显示成功 |
| 登记的读取路径与两种规模的工作量 | M6-T02、T05：不为 Settings 或 Specs 增加未测量的读取；输出行数上限不等于工作上限 |
| 检查驱动 | 全部：命令之外的启动事实、冷缓存的独立作业、阶段预算 |
| 公开数据的分类与截断 | M6-T02、T05：只显示已提交的公开内容；不重组隐藏内容；分块与终止各有测试 |
| 非 Rust 驱动与外部输入 | M6-T02、T03、T07：真正的解析器或失败即停的子集；钉定输入的字节 |
| 磁盘与隔离 | M6-T02、T03、T06：镜像、导出、缓存与变异副本计入预算；不共享构建目录 |
| 插桩与发布构建 | M6-T03、T06：发布构建单独产生并比较二进制摘要；先前的 FAIL 与 UNKNOWN 都保留，FAIL 之后的 PASS 是 FLAKY |
| PTY 与信号 | M6-T02、T03、T07：观察真实的 PTY 从端；记录继承的信号处置；中断浏览器与 SSH 包装时演示收尾 |

**main 上其他 CR 的约束（CR-033 至 CR-065）。** 编号 050 与 055 在 main 上没有对应文件，不引用；CR-064、CR-065 已批准而不在 main 上。下表只列约束 M6 的条目，其余（CR-037、041、045、047、052、053、056、058）的既有规则照旧适用：不放宽、不新增例外，改到它们所列的受信文件时用两名互补的审查者。

| CR | 对 M6 的约束 |
|---|---|
| CR-033、035、036、043、051 | Specs 与决定的显示：缺少的场景为 MISSING，与 NOT_RUN 分开；源暂不可读为可重试的 503，不并入 SPEC_CONFLICT；依据缺失保持 unknown；待答问题只数一次 |
| CR-034 | 嵌入 Markdown 的例外不扩大到 Web 资产（C2 不变） |
| CR-038、039 | 命令以 127 结束是失败，不是没有启动；外层检查可能继承被忽略的 SIGINT |
| CR-040、049 | 只显示映射过的公开通道；不支持的通道给出诊断，不编造事件 |
| CR-042 | integration 的预建夹具与各阶段预算不变 |
| CR-044、046 | 按 generation 与 H 绑定的有界读取；重建期间的 200 与 503 分别处理 |
| CR-048 | 终端最后一列的例外只用于成对的 PTY，不用于浏览器 |
| CR-054 | 未决定的 Codex 最终文字不得在流式、回放、搜索、复制或历史中出现 |
| CR-057 | 不以条件编译把必需的测试排除在收集之外 |
| CR-059 | 输出解析的收紧规则适用于浏览器测试失败时的嵌套输出 |
| CR-060 | diff 取登记的冻结累计补丁，test 与 evidence 分开；合并后的 F 同样保留来源与工件 |
| CR-061 | 真实的 live 生产者记录只在消费 live 证据处要求；web-e2e 是 product |
| CR-062 | 尾页、已提交的分页、同一 H 的输入与单独的 SSE；逐出后的恢复 |
| CR-063 | 只有 text_kind=text 时读取正文，其余只给元数据与下载 |
| CR-064、065 | P2 的最新绑定与摘要截断：合并后按第 9 节重核 |

## CTO 的问题与决定（C1–C31，另有所有者决定 OQ-M6-1）

**决定状态从哪里来（CR31D-52）**：每个 C 项的状态只取自 CTO 决定记录 `/home/ai/dev/hoh/.hoh-dev/evidence/spec-drafts-cto-decisions.md`（主仓库中被 git 忽略；第 4 稿核对时 13 行，sha256 `9d34f0ca2e47d05fca38a47d2031ef9ead97230f4cd0bc23482c7a962c7cc140`，记录的日期为 2026-11-22），按下面的规则得出，写在下表的“状态”列并注明记录的行号；本 CR 的其他地方（文首、“是否属于 CR-003 D1”）不另写状态，只引用本表：

- 记录中有所有者批准该项的行（`OWNER APPROVED C<n>`）→ “所有者批准（记录第 k 行）”；
- 否则，记录中有一行同时含 `CR-031` 与 `adopted`，并以范围（`C<a>-C<b>` 或 `C<a>–C<b>`，含两端）或单项（`C<n>`）点名该项 → “CTO 采纳（记录第 k 行）”，k 为第一处这样的行（第 4 稿起单项与范围同样计入，CR31D-101：第 3 稿只认范围，漏读第 12 行逐项写出的 C25、C26）；所有者批准优先于本条，所以同一行中顺带提到的 C1 仍是所有者批准；
- 否则 → “待 CTO 决定”。

已采纳的项，后来的稿不改它的条文：要改，就新增一个 C 项（待 CTO 决定），并在原项的“提议”末尾注明被哪一项细化或取代。“验证方式”中的状态核对脚本按上述规则从记录重新计算每项的状态，与表中的值逐项比较，任一不符即失败。

按记录：C1 由所有者批准；C2–C20、C21–C24 与第 3 稿新增的 C25（403 的 details.reason，CR31D-53）、C26（最终交付候选的核验 checkout 与对象库，CR31D-50）由 CTO 采纳；第 4 稿新增的 C27（核验 checkout 在运行目录清扫器中的保留，CR31D-100）由 CTO 采纳（记录第 14 行）。C25 细化 C21 的触发条件，C26 取代 C23 中核验 checkout 的位置、建立方式与 source_path 的说法，C27 细化 C26 中“先登记再创建、冻结后删除”的保护；C21、C23、C26 的其余内容不变。C25–C27 都不改 CONTRACT 的架构或交互决定、不缩小范围、不降低门槛，也不改变 C1 的所有者决定（token 仍只在片段与页面内存中）。没有需要所有者决定的未决问题。（最后一句是 r1 的结论，r2 已取代：现有一项，见表后的 OQ-M6-1。）

r2 重核决定记录：现为 17 行，sha256 `f73fd84f520e5a5ae65a8cc12e50d373e388ed74161965279f324780685a0fe5`；C1–C27 所引的第 6、8、11、12、14 行仍在原行，状态不变。记录中没有 C28–C31 的行，所以按上面的规则它们都是“待 CTO 决定”；CTO 在 r2 裁定中对 C28–C31 的取向已给出，随 r2 的批准写入记录。C28 只取代 C5 的编辑禁令，C29 收窄 C25，C30 取代第 7 节 r1 的任务划分，C31 细化 C12；四项都不改 C1。

| ID | 状态（取自决定记录） | 问题 | 提议 | 理由 |
|---|---|---|---|---|
| C1 | 所有者批准（记录第 8 行） | Web 外壳是否要 token | 外壳（`/`、`/assets/`）不要 token、仍校验 Host/Origin 并带 CSP 与 no-referrer；每个 `/v1` 请求都要 token；token 不进入 host 日志或 Referer；docs/03 的“每个请求”改为“每个 API 请求” | openapi 的 localToken 把 token 放在 URL 片段，片段不发给服务器，外壳必须先于 token 加载；外壳不含项目数据、不调用命令，API 的认证不变 |
| C2 | CTO 采纳（记录第 6 行） | Web 资产嵌入二进制还是放在版本目录 | 版本目录中的 `web/`，由 `web/manifest.json` 与二进制的版本、commit、文件摘要核对 | workspace 不允许构建脚本（docs/22），`include_bytes!` 会让 cargo 构建依赖 npm 产物；docs/11 的布局已是“资源按版本目录” |
| C3 | CTO 采纳（记录第 6 行） | SSE 游标超过已提交水位时的响应 | 409 `CONFLICT` 加 `details{reason: cursor_ahead, watermark}`，不用 410 | 与 CR-028 对超过水位的分页游标按无效处理一致，也不必改 CR-028 中“SSE 410 在 v1 不可达”的 AC-010-03；客户端对两者都做快照重同步 |
| C4 | CTO 采纳（记录第 6 行） | 测哪些浏览器 | Chromium 跑全部 web-e2e 场景，Firefox 跑 AC-058-01 与 AC-061-01；docs/12 只声明这两种 | 覆盖两个主流引擎的入口与键盘可达性，成本可控；不宣称未测的浏览器（与 CONTRACT 第 15 条同一原则） |
| C5 | CTO 采纳（记录第 6 行） | Web 能否编辑 Prompt | 只读显示各层与修订；编辑仍按 REQ-047 的文件覆盖（r2：其中“只读”的编辑禁令由 C28 取代；各层与修订的显示不变） | 新增写命令要改受锁的命令种类（protocol 的 Command.kind 与 001 的 commands.kind CHECK）；REQ-058 的 summary 只要求“可查看” |
| C6 | CTO 采纳（记录第 6 行） | 缺省的交付模式 | `[git] delivery = "local"`；PR 交付须显式配置 | push 与建 PR 是对外动作；与所有者 O1–O6 的保守取向一致 |
| C7 | CTO 采纳（记录第 6 行） | 谁合并 PR | 用户或仓库规则；HoH 不合并、不改目标分支 | 合并对外且不可逆；REQ-065 只要求合并后重新绑定 |
| C8 | CTO 采纳（记录第 6 行） | 目标分支前移时怎样更新工作分支 | merge（不 rebase、不 force push），未推送的分支也用 merge | 所有者“已推送分支只追加提交”（docs/24 第 5 节）；一条规则比按是否推送过分两条更可判定 |
| C9 | CTO 采纳（记录第 6 行） | PR 路径用什么测 | 本地 bare 仓库作 remote、假 gh（字段形状取自对本仓库已合并 PR 的只读 gh 录制），记 product；不新增 live 检查 | 真实 GitHub 的写操作对外、要仓库与凭证；新增检查会改 release-policy 的 14 项。残余风险：gh 输出格式变化，由录制版本与 doctor 报告的 gh 版本对照，docs/12 写明 |
| C10 | CTO 采纳（记录第 6 行） | 工作分支 | 在当前分支上工作；HEAD 游离或 PR 交付而当前分支就是目标分支时新建 `hoh/run-<run_id 前 12 位>`；之后 HoH 不切换分支，HEAD 离开即提问 | 不改变写者在用户工作树中工作的既有前提（REQ-028），也不在多个 Run 之间偷偷切换分支 |
| C11 | CTO 采纳（记录第 6 行） | 远程访问在哪里测 | 全新 Ubuntu 26.04 云镜像 VM（qemu/KVM）中运行 host，宿主经 `ssh -L P:127.0.0.1:P` 访问 | Host 精确校验要求两端端口相同，同机做不到；本机禁止无特权用户命名空间（背景中的实测）；同一 VM 也承担 REQ-066 与 CR-028 的 24.04 准备 |
| C12 | CTO 采纳（记录第 6 行） | deployment 检查的时长 | 两台 VM 加原有的 TEST-005-06 在现有的 3600 s 内；M6-T03 先测成本，超出时由 CTO 决定是否调整 `tests/check-plan.json` 的 timeout（不减少内容）（r2：由 C31 细化：预算与 TEST-047-03、M5 的场景共用，超出时重规划，不自动延长） | 调整 timeout 不放宽任何判定，但改变检查计划，须先有测量 |
| C13 | CTO 采纳（记录第 6 行） | Web 资产不一致的错误码 | 新 ErrorCode `WEB_ASSETS_UNAVAILABLE`（503，details.reason 三值） | ReasonCode 的新码须经 CR；一个码加 details 比三个码简单 |
| C14 | CTO 采纳（记录第 6 行） | 可达性怎样判定 | axe-core（锁定版本）的 WCAG 2.1 A/AA 规则零违规，加键盘全流程、焦点可见与四种视口无横向滚动 | 可机器判定；不以截图观感判定（REQ-057 的同一原则） |
| C15 | CTO 采纳（记录第 6 行） | 慢客户端的界限 | 页面队列至多 2000 条或 4 MiB，溢出即续接；host RSS 增量至多 64 MiB；B 页的显示时延至多 2 s、命令 202 至多 1 s；每个子例 30 s 内追上 | 与 CR-028 的客户端缓存同一量级；时延断言宽于 REQ-068 的 500 ms，避免与 M7 的性能检查重复；溢出的触发方式见 C24 |
| C16 | CTO 采纳（记录第 6 行） | CI 的来源与轮询 | gh 报告的 PR 检查；没有检查不等待；失败写 high Issue 并停止交付；轮询 30 s 起加倍至 600 s（常量） | CI 可选；常量避免再加配置键 |
| C17 | CTO 采纳（记录第 6 行） | Web 遇到过期写是否自动重提 | 依据所见内容的决定不重提；Pause/Resume/Cancel 按 ADR-031 决定 9 重读重提 | “冲突明确、不悄悄覆盖”（docs/03）；控制命令与 CLI 一致 |
| C18 | CTO 采纳（记录第 6 行） | 合并后的最终提交怎样验证 | 在最终提交上冻结新候选并完整跑发布验证，不复用 PR 头候选的证据，即使 tree 相同 | docs/07 §6“不得仅按文件路径相同就重用旧证据”、§7“不能用 PR 头旧证据证明 merge commit” |
| C19 | CTO 采纳（记录第 6 行） | 交付 Attempt 的载体 | Runtime 建立的 `kind='work'` Task 与 `agent` 为空的 Attempt，外部操作记为它的 effect；若实现证明需要新的 `tasks.kind`，另写 CR 加迁移 | 001 与 002 已允许这一形状；不在细化 CR 中预设迁移 |
| C20 | CTO 采纳（记录第 6 行） | `[web] host` 与实际绑定不一致（范围外发现：加载器接受 `::1`、`localhost` 等 loopback，host 却恒绑 `127.0.0.1` 且不读该键，`crates/hoh-app/src/host/mod.rs` 的 bind 与 `http.rs` 的 `check_request`） | M6-T02 让 host 的绑定、Host/Origin 校验与 `hoh web` 打印的地址都取 `[web] host`（缺省 127.0.0.1），不缩小加载器接受的取值 | 不缩小 REQ-018 已接受的配置；让默认 loopback 的行为与配置一致、可判定（REQ-061 行为 4） |
| C21 | CTO 采纳（记录第 11 行） | host 重启换 token 后页面怎样重新授权（CR31D-01） | 此前有效的 token 被 403 即进入“需要重新授权”，保留投影与草稿；用户运行 `hoh web` 并在新标签页打开；新页面以同源 `BroadcastChannel("hoh-auth")` 交出 `{project_id, token}`，旧页面核对消息与 getRun 的 project_id 后采用并续接；端口变了则旧页面不同源，只提供“复制草稿”；以真实的 host 重启换 token 测试（AC-059-05）。（第 3 稿：触发条件由 C25 细化为只认 `details.reason=bad_token` 的 403）（r2：只认传输层 FORBIDDEN 的 bad_token，见 C29；host 只在配置端口为缺省值 8787 且被占用时才自行换端口） | 不改 host 每次启动换 token 的现状，也不持久化 token（C1 的“token 只在内存中”不变）；浏览器读不到 host.json，只有用户再次运行 `hoh web` 才能得到新 token；同源通道不经过 host，token 不进日志；project_id 核对防止同一端口上换成另一项目的 host。未采用：把 token 持久化以便跨重启复用（扩大泄露窗口、改 M2 已验收的行为）；`/healthz` 返回 token 或可换取 token 的凭据（不带认证的端点交出凭据） |
| C22 | CTO 采纳（记录第 11 行） | 配置地址、监听地址、规范 authority 怎样统一（CR31D-07） | IPv4 loopback 字面量按原样绑定，authority 为 `<v>:<port>`；`::1` 只绑定 IPv6，authority 为 `[::1]:<port>`；`localhost` 固定绑定 127.0.0.1，authority 为 `localhost:<port>`；Host 逐字节等于规范 authority，其他一律 403；AC-061-04 测三种取值 | 不缩小 REQ-018 已接受的取值；localhost 不经解析器，绑定可判定；DNS 重绑定的名字不可能等于配置的规范 authority，所以仍被拒；一个 authority 使打印的地址、Host 与 Origin 校验一致 |
| C23 | CTO 采纳（记录第 11 行） | 合并后的最终提交从哪里冻结（CR31D-02） | 区分工作分支候选（用户工作树、分支头）与最终交付候选（F）；F 先经 `gh pr view` 的 mergeCommit 与取得的目标分支的祖先关系核对，再在 `.hoh/` 下的只读核验 checkout（`git worktree add --detach`）上按 REQ-052 的规则冻结，之后完整重新验证并按登记路径清理；取得只写 `refs/hoh/`；用户的 HEAD、分支与工作树不变；核对不符以 `delivery_merge_unverified` 提问。（第 3 稿：其中核验 checkout 的位置与建立方式（`.hoh/` 下、`git worktree add`）以及“source_path 为该 checkout”被 C26 取代，CR31D-50） | 合并后用户工作树的 HEAD 可能仍是 H1，现有冻结从调用 checkout 的 HEAD 冻结；切换用户工作树会改用户的分支并与写者冲突；`candidates.source_path` 已能记录不同的源路径，候选清单与表不需改动 |
| C24 | CTO 采纳（记录第 11 行） | 慢客户端的溢出怎样确定地触发（CR31D-05） | web/ 的 e2e 构建（`vite build --mode e2e`）提供只暂停“应用”的接缝，条数与字节两种界限各一个子例；接收、排队、溢出关闭与续接用与发布构建相同的代码；发布用的 `web/dist` 不含接缝（web-e2e 核对）；真实双客户端的时延与 RSS 另作子例，不要求溢出 | CPU 降速不能保证生产快于消费，正确的快实现会被判失败；与 host 的 debug 接缝同一原则：接缝只在测试构建中 |
| C25 | CTO 采纳（记录第 12 行） | 页面怎样区分 host 重启换 token 与地址被拒（CR31D-53） | 每个 403 带稳定的 `details.reason`：`bad_token`（token 缺失或错误）或 `bad_authority`（Host、Origin、请求目标的 authority、多个 Origin、socket 上的 Origin 或 authority），两者都不符为 `bad_authority`；code 仍为 `FORBIDDEN`；写进 openapi 的 `components.responses.Forbidden` 说明；页面只在此前有效的 token 得到 `bad_token` 时重新授权，`bad_authority` 只提示规范地址或相同端口转发，不丢弃 token；AC-059-05 断言 reason 并以 stub 子例覆盖 bad_authority 不触发重新授权，AC-061-04 与 AC-058-01 断言 host 给出的 reason（r2：由 C29 收窄为 code=FORBIDDEN 的 403） | 今天三类拒绝都是同一个 FORBIDDEN、没有 details（`http.rs` 的 `check_request`），把任意 403 当成重启会停用仍然有效的 token，也会把相同端口转发的错误误报为重启；给已有的 403 响应补一个机器可读的字段属于 CR-003 D1 第 1 条（补齐缺失的字段），不加 ErrorCode、不改 Error 的 schema（`details` 本就是开放对象）、不改认证规则。先判 authority 与今天的检查顺序一致，且不泄露 token 是否正确。未采用：新的 ErrorCode（要改受锁的 ReasonCode，且与 FORBIDDEN 的通用码重复）；按 message 文字区分（不是契约） |
| C26 | CTO 采纳（记录第 12 行） | 最终交付候选的核验 checkout 放在哪里、对象写到哪里、何时删除（CR31D-50） | 核验 checkout V 与验证者的运行目录同根、在项目树之外（`<运行目录的根>/<project_id>/delivery-<run_id>-<F 前 12 位>/`），先登记确切路径再以 `git clone --shared --no-checkout` 与 `git checkout --detach F` 建立；V 的 `.hoh/` 被忽略，`environment.json` 为项目环境描述的逐字节副本；以 V 为 checkout、V 的 `.hoh/` 为状态目录、项目为对象库的根冻结（冻结驱动增加对象库根的显式参数，现有调用方不变），`source_path` 仍是导出的对象路径；V 记在 candidate.frozen 载荷的 `checkout` 中；冻结返回后立即删除 V，验证照常在运行目录中进行，`refs/hoh/delivery/<run_id>/` 在 release 绑定或 Run 结束后删除；取得用 `git fetch --no-tags --no-write-fetch-head --refmap=`。（第 4 稿：V 在运行目录清扫器中的保留由 C27 细化，CR31D-100） | ADR-027 决定 4 与 `candidates.rs` 规定 `source_path` 是导出的对象路径，检查驱动以 `project.join(source_path)` 读它（`check.rs` 的 `run_with`），第 2 稿把 checkout 写进去会使检查读不到导出；冻结驱动只接受状态目录之内的非跟踪 environment，并把对象写到状态目录的父目录：以项目的 `.hoh/` 为状态目录时 V 中的 `.hoh/environment.json` 被拒，以 V 的 `.hoh/` 为状态目录而不分开对象库时对象随 V 一起被删除，所以必须把对象库的根与状态目录分开。V 采用运行目录已有的建立方式（`verify/rundir.rs`）：不写项目的仓库，对象目录只有 alternates（实测）；V 只为冻结存在，冻结后即删，验证不依赖它；`--refmap=` 与 `--no-write-fetch-head` 是实测发现的另两处写入（以 remote 名取得会顺带移动 `refs/remotes/`）。未采用：在项目的 `.hoh/` 下 `git worktree add`（写项目仓库的 worktree 管理数据，且项目的 `.hoh/` 是它的父目录）；把 V 的路径加进候选清单（`candidate.schema.json` 的 `additionalProperties: false`，要改受锁 schema）或 `candidates` 表（要迁移） |
| C27 | CTO 采纳（记录第 14 行） | 核验 checkout V 怎样不被运行目录清扫器提前删除（CR31D-100） | V 的确切路径登记（交付 Attempt 的资源）在 `git clone` 之前提交，同时在 `rundir::remove` 查询的同一在途登记（今天只装检查的 checkout，`verify/check.rs` 的 `hold_checkout`）中取得 V 的进程内持有；清扫器（`host/verifying.rs` 的 `remove_unused`）的保留集合除存活 Attempt 的运行目录外，加入存活的交付 Attempt 登记而未注销的每个 V；持有照旧由 `rundir::remove` 在列出目录之后、删除每一项之前核对；冻结返回、V 上的全部文件操作结束、并由交付按确切路径删除 V 之后，才注销登记、释放持有；重启后（持有已不存在）清扫器按登记保留 V，交付的恢复按登记删除再从取得重做；交付 Attempt 结束时由它的结束处理按登记删除；登记用已有的载体（由 M6-T06 的 ADR 定，例如交付 Attempt 的 effect 记录），不加迁移，若实现证明需要新表，按 C19 的同一规则另写 CR；AC-065-02 以交付屏障 B1、B2 与在 tick 之外触发、可停住的清扫接缝确定地测跨 tick 的交错、正常清理与重启（(f)、(g)），AC-065-04 断言清理后导出与冻结输入仍在 | `remove_unused` 只保留由存活 attempt_id 经 `rundir::dir_of` 算出的目录、其余逐项交给 `rundir::remove`，runner 每个 tick 调用它（`host/runner.rs`），`rundir::remove` 只跳过在途检查持有的路径；V 不是任何 Attempt 的 `dir_of`，不接入就会在建立与冻结之间被删除，冻结失败。两者都需要：只有持久登记时，tick 先读出保留集合、V 之后才建成的交错中 V 仍被删除（保留集合在列出目录之前读出）；只有进程内持有时，重启后交付的恢复不知道要删除的确切路径（docs/24 第 2.6 节：只按登记的确切路径删除）。未采用：把 V 放在交付 Attempt 的 `rundir::dir_of` 目录（改动已采纳的 C26 的路径，并让交付的目录与验证 Attempt 的运行目录共用一个命名空间）；在 V 建成之前暂停清扫（让清扫依赖交付的进度，host 启动与每个 tick 的清理都要另加条件） |
| C28 | 待 CTO 决定 | Web 与 TUI 怎样编辑团队与 Prompt（只取代 C5 的编辑禁令）（r2 裁定 CR031RF-005） | 团队编辑用既有的 ConfigureTeam。Prompt 编辑增加一个类型化命令 `RevisePrompt`，经同一 `POST /v1/commands` 与同一 CommandService：payload 封闭，含 role、operation（save 或 restore）、layer（只有 project）、base_revision、base_sha256 与 content（只在 save 时）。基准不符为 409 STALE_REVISION，带当前修订、摘要；成功恰写一行 prompt_revisions。次序为先写内容对象，再提交命令事务，最后按 ADR-034 更新覆盖文件；崩溃后由 reconcile 使文件与已提交的修订一致。只影响之后派发的 Attempt。TUI 原来直接改文件的“恢复默认”改走同一命令。读取：M6-T02 增加只读的 getSettings（有效配置、来源、各层），M6-T07 增加只读的合成预览；都不写命令、事件或文件。协议、Rust、SQL 前向迁移与 openapi 的确切文本由 M6-T07（getSettings 由 M6-T02）的自有 CR 写出，经审查、批准后重锁，不改写已应用的 SQL | REQ-047 与 docs/03 的“关键流程”已要求用户能编辑、预览并处理冲突，REQ-058 的验收归属包括设置，不增加产品范围。没有并入 ConfigureTeam：它的 payload 是封闭的 {bindings, scheduler, apply_at}，语义是 checkpoint 生效，而 Prompt 修订按 Attempt 的摘要生效；塞进 bindings 会隐藏改动。没有第二个写接口。不开放 builtin（安装资源只读）与 global、run 层（前者影响其他项目，后者由 Run 的输入决定）的编辑 |
| C29 | 待 CTO 决定 | C25 的“每个 403”与批准来源的 403 冲突（r2 裁定 CR031RF-007） | C25 只对传输层的 `FORBIDDEN` 成立（bad_authority、bad_token）。`SPEC_APPROVAL_NOT_USER` 保留自己的 code 与 reason（marker、ancestor_marker、attempt_cgroup、origin_unknown），由 submitCommand 声明；页面显示“需要本机用户批准”，不丢弃 token、不进入重新授权 | main 上两者已是不同的 code；按 r1 的文字，批准被拒会被误当成 token 失效，或要求批准来源的拒绝也带传输层的 reason。认证规则不变 |
| C30 | 待 CTO 决定 | 加入 AC-056-06、AC-057-05 与四条新 AC 之后怎样划分任务（r2 裁定 CR031RF-002） | 第 7 节的六个实现任务：新增 M6-T07（设置与多客户端编辑）与 M6-T08（无障碍）；AC-056-06 随 REQ-065 归 M6-T06，AC-057-05 归 M6-T02；对应关系“CR-030 r2 M6-T03 → M6-T06”写在收取之处 | docs/08 的每任务至多 2 项需求、8 条 AC；CR-030 r2 明文允许重排。未采用：保留 AC-056-06 在 M6-T03 而对调 Git 与安装两个任务，移动的引用更多 |
| C31 | 待 CTO 决定 | deployment 的预算超出时怎么办（细化 C12）（r2 裁定 CR031RF-003） | 3600 s 由 TEST-005-06、TEST-047-03、M5 的场景与 M6 的四个 TEST 共用，工作至多 3000 s、收尾 600 s，web-e2e 单独实测；M6-T03 先测成本，超出即交 CTO 重规划（拆分顺序、并行或缓存），不自动延长 timeout、不删场景、不改用 TCG 或容器 | C12 允许 CTO 调整 timeout，写作时检查里还没有 TEST-047-03 与 M5 的场景；先重规划可避免以延长掩盖重复的设施 |

**所有者决定（r2 新增，不在 CR-003 D1 之内）。**

| ID | 状态 | 问题 | r1 的子句（保留，未执行） | lead 建议的写法（PROPOSED, pending owner） | 影响 |
|---|---|---|---|---|---|
| OQ-M6-1 | OPEN，等待所有者 | M6 有三条 AC 要在浏览器中批准，而 REQ-008 只认来源为 user 的批准。可用的两种浏览器来源都不是 user：(a) 经 SSH 端口转发的浏览器（AC-061-03），对端是 sshd 会话进程，为 origin_unknown；(b) 检查自己拉起的本机浏览器（AC-061-01、AC-060-03），在 Runtime 的 Attempt 执行的冻结检查中为 marker、ancestor_marker 或 attempt_cgroup。REQ-008 不变时，是否同意这两种来源都只用来证明页面、批准以外的写入与批准被拒，三条 AC 的批准子句改由同一 host 上可单独归属的真实用户路径（浏览器与键盘，不由检查发起）证明？ | AC-061-03：经转发的页面批准规格，批准的来源为 user。AC-061-01：只用键盘在 Specs 批准修订，ApproveSpec 被接受。AC-060-03：页面 A 以 S2 批准，得到 409 SPEC_CONFLICT（来源须先被判为 user） | AC-061-03，来源 (a)：经同一端口的转发，真实浏览器证明 Overview 与一次模式写入；转发来的批准被拒，原因恰为 origin_unknown，没有新修订、没有受理、不触发重新授权；随后同一提案在同一 host 上经可单独归属的真实用户路径（VM 内的浏览器与键盘）批准，转发的浏览器显示收敛。AC-061-01 与 AC-060-03，来源 (b)：检查的浏览器的批准只作为拒绝对照，原因等于它的来源，没有新修订；批准（AC-061-01）与 409 SPEC_CONFLICT（AC-060-03）由一个人在 host 所在机器的键盘前、用自己打开的浏览器取得，记为 runbook 步骤并附 host 侧来源为 user 的证据，没有人执行时为 NOT_RUN。每种拒绝来源、三个批准入口与重放各有对照；去掉标记、改挂父进程、伪造来源或由检查自己发起的“成功”都不可接受 | AC-061-03、AC-061-01、AC-060-03 中标记的批准子句与对应的 TEST-061-03、TEST-061-01、TEST-060-03；A3-1；所有者表的 O1 行；M6-T05、M6-T08 与 M6-T03 的完成 |

main 的 REQ-008 行为 1 与 ADR-038 把转发来的批准判为非用户，本 CR 不改它。**建议的写法在所有者决定之前不满足 r1 的子句**：两种文字并列，实现任务不得自行选一种并记为完成。若所有者选择让转发的批准或检查的浏览器的批准本身成功，需要另一份经审查的用户归属契约，不在本 CR 中。不依赖它的工作照常进行：浏览、模式写入、来源拒绝与 M6 的其他 AC。

来源 (b) 的依据（fix 1，R-100）：Runtime 执行检查时给命令设 `HOH_ATTEMPT_ID`（`host/runner.rs`，名称见 `host/processes.rs` 的 `ATTEMPT_ENV`），检查拉起的浏览器继承它；`host/origin.rs` 的 `observe` 依次判为 marker（浏览器自身的环境带标记）、ancestor_marker（只有祖先带标记）或 attempt_cgroup（CR-030 r2 起，检查的 scope 也算 Attempt 的 cgroup）。同一检查在没有标记的 shell 或 CI 中执行时，host 可能判为 user，但那仍是由检查发起的批准，不算用户批准。main 只在拒绝的响应中给出来源，被接受的命令与事件不记来源，所以 runbook 步骤的 host 侧证据是：ApproveSpec 被接受并恰写入一个修订（AC-060-03 中为越过来源判定之后的 409 SPEC_CONFLICT），连同批准时对端进程的身份、祖先链与 cgroup 的记录。

## 不变的部分

r2：以下仍成立，差别是每项原有的 AC 都保留，另增四条；release-policy、门禁工具与检查的归属不变；`contracts/sql/` 在本 CR 中不变，C28 的命令种类由 M6-T07 的自有 CR 加前向迁移。

- 6 项需求的 id、category、priority、milestone、title、summary、required_release、release_class（required）与 release_targets（v1）都不变；没有删除任何需求或 AC。
- 每项原有的 AC-xxx-01 保留 id，改写为可判定的内容。原 AC 的 then 照抄 summary；summary 的每一项仍由该需求自己的 AC 判定，没有被缩小：

| 需求 | summary 的各项 → 判定它的 AC |
|---|---|
| REQ-058 | 同一 Engine → 058-01、058-03；不启动第二任务循环 → 058-01；可查看规格/团队/时间线/证据 → 058-02（原 given 的“浏览器与 TUI 同状态”→ 058-02 的 TUI 状态栏对照）；r2：设置的待生效与编辑 → 058-04、058-05（docs/03 的验收归属） |
| REQ-059 | 序号去重 → 059-01、059-02；replay/live 交接无遗漏 → 059-02（慢客户端 059-04）；过期 cursor 走 snapshot resync → 059-03 |
| REQ-060 | expected_revision 校验 → 060-01、060-03；冲突明确 → 060-01、060-03；只有一写者、可读多个客户端 → 060-01（并发重试的幂等 060-02）；r2：两端真实编辑的冲突 → 060-04、060-05 |
| REQ-061 | 核心功能可用（键盘、小视口）→ 061-01、061-02；默认 loopback → 061-03、061-04；没有桌面环境也可访问 → 061-03 |
| REQ-065 | 分支候选 → 065-01、065-02；PR/CI 可选 → 065-01（无 PR）、065-02、065-03；merge 后重新绑定最终 SHA → 065-04；无 remote 本地 release 可验收 → 065-01；原 when 的 rebase、change-base → 065-04（rebase 合并）、065-05（目标前移与改目标） |
| REQ-066 | 二进制、内置资源、Web 资产版本一致 → 066-02；安装配置命令经实跑 → 066-01；原 when 的“全新 VM 安装和卸载保留数据” → 066-01、066-03 |

- 六个 TEST-xxx-01 的 check 都不变（058、059、060、061 为 web-e2e，065 为 integration，066 为 deployment）；新增的 TEST 用 web-e2e、integration、recovery、deployment（r2：TEST-060-04 用 tui-pty），都在 v1 档的必跑检查中。
- 不改：CONTRACT、`docs/10-acceptance.md`、`contracts/release-policy.json`、`tools/release_gate.py` 与其余门禁工具、`tests/check-plan.json`（web-e2e 的 argv 由 M6-T02 交付时替换，这是 CR-003 的既定移交）、`contracts/sql/` 下的全部迁移、`contracts/candidate.schema.json`、`candidates` 表与 `source_path` 的含义（ADR-027 决定 4）、各 schema 中除 ErrorCode 之外的部分（r2：Command.kind 由 M6-T07 的自有 CR 增加）、openapi 的 Error schema 与 securitySchemes、`config/hoh.example.toml`、Run 的状态迁移表（AC-036-01）、各检查的归属（web-e2e 仍归 M6-T02，deployment 仍归 M2-T14）。没有门禁阈值、检查或证据规则被放宽。
- 非 M6 的需求只有 REQ-018 增加一条决定（`[git]` 键），它的行为与 AC 不变。r2：REQ-056 与 REQ-057 的文字不动，只改 AC-056-06 的归属；REQ-008、018、019、047 的文字不动。
- 开发流程的 low 清理包（docs/19）在 M6-T04 之前照常进行，不是 development-tasks 中的任务。

## 是否属于 CR-003 D1

1. 把 6 项 outline 细化为 detailed，补齐一个原因码（`WEB_ASSETS_UNAVAILABLE`）与 openapi 中 Web 外壳的两条路径，给已有的 403 响应补齐机器可读的 `details.reason`（只改 `components.responses.Forbidden` 的说明，code、Error 的 schema 与认证规则不变，C25），REQ-018 的键表增加 `[git]`（第 1 条）。
2. 不删需求或 AC；required、release_class、release_targets 不变（第 2 条）。
3. 不放宽任何门禁、检查或证据规则；PR 头候选的证据不能用于最终提交（加严）；文档命令须实跑或逐个标注理由（加严）（第 3 条）。
4. 不改 CONTRACT 的架构与交互决定：Web 是同一 host 的客户端（第 2、6、13 条），命令面不变（第 3 条），默认 loopback 与 SSH 转发照 docs/11；交付由 Runtime 执行、Commander 不写（CR-024）。C1 改写了 docs/03 中所有者写下的一句交互/安全约定（“每个请求”→“每个 API 请求”），已按 docs/21 交所有者，所有者于 2026-11-22 批准；本 CR 的其余部分（含第 2–4 稿新增的 C21–C27；C26 给冻结驱动增加的对象库根参数与 C27 给运行目录清扫器增加的保留规则是 M6-T06 的实现细节，不改 REQ-052 的冻结规则、ADR-027 决定 4 与 ADR-028 决定 6 的运行目录规则）都在 D1 之内（第 4 条）。

故本 CR 拟由 CTO 依 D1 在独立设计审查 PASS 之后批准；C1 部分已有所有者的批准。

r2 的增量：新增四条 AC、收窄 C25、重排任务、承接发布证据与期望值规则，都属于第 1 条（细化、修正规格之间的不一致、补齐字段）；没有删除或放宽（第 2、3 条）。C28 使 CR 与 REQ-047、docs/03 已有的要求一致，命令面仍是同一 host 的同一入口（第 4 条）；新的命令种类与只读操作另由 M6-T02、M6-T07 的 CR 落地，那时各自再按 docs/21 判断。**OQ-M6-1 改变 AC 的字面验收条件，不在 D1 之内，只能由所有者决定**；r2 的批准不包含它。若审查者认为 C28 超出 D1，按 docs/21“拿不准时按需要用户批准处理”。

## 审查记录

### r2 的审查

一轮独立的非 Claude 差异审查（Pi，2026-12-17，对象 `9b04077c6`）PASS：medium CR031R2-R-100，low R-101、R-102；作者的十处不确定逐条有判断。fix 1（Claude 会话）修正这三条，lead 核对 fix 1 的差异并在仓库外的副本上重演应用（CR-030 r2 再 CR-031 r2、relock revision 45、validate_bundle PASS 301/66/84、闭包 29 行 172 处 0 处不符）后，由 CTO 依 CR-003 D1 批准，OQ-M6-1 除外。审查记录 `reports/reviews/M6-T01-CR-031-r2.md`。以下三轮是 r1 的历史记录，不能作为 r2 的审查依据。

### 第 1 轮（设计审查，第 1 稿）

- 审查者：Codex（codex-cli 0.171.0，reviewer 角色，独立会话），attempt `ad5d1c51-ca3b-403d-bb00-4cbc2c92f064`，会话 `01a1ff66-a5ec-7513-a941-ae275877f90a`；2026-11-21T18:37:55Z–18:48:30Z，退出码 0。
- 对象：冻结提交 `05b2ef6c`（tree `432b4182`，基线 `8d9ae599`），只改了本文件。
- 记录：主仓库 `.hoh-dev/evidence/m6spec-review-codex-r1.out`（桥的摘要，其 `report` 字段为 null）；`hoh-report` 取自同一 attempt 的 `.hoh-dev/attempts/ad5d1c51-ca3b-403d-bb00-4cbc2c92f064/stdout.jsonl` 中最后的 agent 消息。
- 结论：FAIL，3 high（CR31D-01..03）、6 medium（CR31D-04..09）、0 low。审查者在副本中复现了第 1 稿的机械验证（validate_bundle PASS、闭包 0 处不符），发现都是结构校验查不出的语义问题。

| ID | 级别 | 发现（摘要） | 处置（第 2 稿） |
|---|---|---|---|
| CR31D-01 | high | host 每次启动换 token，页面只能从首次的 URL 片段取得 token，AC-059-03 要求的重启后自动重连会先得到 403，到不了 409 重同步 | 已修：新增重新授权协议（C21；第 1 节、REQ-059 行为 7 与失败模式、REQ-058 行为 2 与失败模式）：此前有效的 token 被 403 即进入“需要重新授权”并保留草稿，用户再运行 `hoh web` 并在新标签页打开，新页面经同源 BroadcastChannel 交出 token，旧页面按 project_id 核对后采用并续接；换了端口时提供复制草稿。新增 AC-059-05（同址、换项目、换地址三种，真实的 host 重启换 token，不用固定 token），归 M6-T05；AC-059-03 (a) 加入重新授权步骤 |
| CR31D-02 | high | 候选必须是工作分支头与“合并后冻结 F”矛盾；merge、squash、rebase 后工作树 HEAD 可能仍是 H1，现有冻结从 checkout 的 HEAD 冻结 | 已修：区分工作分支候选与最终交付候选（C23；第 2 节第 6 条、REQ-065 行为 2、6 与失败模式）：fetch 到 `refs/hoh/delivery/<run_id>/base`，以 gh 的 mergeCommit 与祖先关系核对 F，在 `.hoh/` 下的只读核验 checkout 上冻结，完整重新验证后按登记路径清理，用户的 HEAD、分支与工作树不变；AC-065-04 对三种合并都断言这些并加核对不符的反例；M6-T06 的 done_when 要求 TDD 前写 ADR |
| CR31D-03 | high | AC-065-01 的正例带普通未跟踪文件 notes.txt 却要求 COMPLETED，与 REQ-052 的冻结拒绝矛盾 | 已修：正例 G1 改为干净仓库，用户文件 notes.local 由 `.git/info/exclude` 忽略；新增反例 G3（未忽略的 notes.txt）：冻结被拒并列出该文件、无候选与 release、Run 不 COMPLETED、文件不进入提交；REQ-052 不变；REQ-065 增加对应失败模式 |
| CR31D-04 | medium | 重启时 reconcile 会写恢复事件，AC-059-03 把错误体、快照与续接水位都固定为 120 不成立 | 已修：AC-059-03 (a) 以静止夹具（Run 在 seq=120 时暂停）保证 120≤H<L，H 取 409 之后立即读出的数据库最大 seq，分别断言错误体的 watermark=H、快照 H'≥H 与续接；明写不关闭恢复事件 |
| CR31D-05 | medium | CPU 降速 20 倍与 5000 条事件不保证溢出，正确的快实现会被判失败；等待追上没有期限 | 已修：AC-059-04 改为以 e2e 构建的消费暂停接缝确定地触发条数（2100 条）与字节（300×16 KiB）两种界限，断言续接而非快照，每个子例 30 s 期限；双客户端时延与 RSS 另作子例，不要求溢出（C24；M6-T05 的 done_when 要求发布构建不含接缝） |
| CR31D-06 | medium | `/assets/{asset}` 只声明 application/octet-stream，模块脚本在 nosniff 下不会执行 | 已修：openapi 片段按 manifest 记录的类型列出 text/javascript、text/css、image/svg+xml、image/png、font/woff2，构建遇到其他扩展名即失败；REQ-058 行为 2、5；AC-058-01 断言资产的 Content-Type 与 manifest 一致、页面已渲染且控制台无 MIME/CSP 错误 |
| CR31D-07 | medium | 成功地址恒为 127.0.0.1、localhost 一律拒绝，与 C20“绑定、地址与 Host/Origin 都取 [web] host”矛盾 | 已修：规范地址规则（C22；第 1 节、REQ-061 行为 4、REQ-058 行为 1 与失败模式）：IPv4、`[::1]`、`localhost`（固定绑定 127.0.0.1）三种 authority；新增 AC-061-04（三种配置的成功例与其他 authority 的 403），归 M6-T02；AC-058-01 的拒绝例改用 `rebind.test` |
| CR31D-08 | medium | AC-065-02 的 kill 点只写“STARTED 之后”，测试可在外部调用之前杀掉 host，覆盖不到“远端已生效、本地未登记”的对账路径 | 已修：AC-065-02 以 debug 构建的交付屏障接缝分五种：push/create 的外部调用之前、远端已生效而 OBSERVED 未提交（断言采用已有远端对象、不重复 push 或 create），以及 forge 查询失败时 UNKNOWN/UNKNOWN_EFFECT、重启后 create 0 次的反例；git 垫片记录 push；M6-T06 的 done_when 列出接缝与 release_seams 核对 |
| CR31D-09 | medium | 本节仍称 C1–C20 待 CTO 决定、没有所有者问题，与已有的 CTO 决定记录不符 | 已修：“CTO 的问题与决定”记录 C1 已由所有者于 2026-11-22 批准（静态外壳不带 token、仍校验 Host/Origin、每个 /v1 请求要 token、token 不进日志或 Referer、docs/03:51 改为“每个 API 请求”），C2–C20 已由 CTO 采纳，C21–C24 为第 2 稿新增、待 CTO 决定；同步了文首的批准人、“是否属于 CR-003 D1”第 4 条与应用步骤（docs/03 第 51 行的改写） |

本轮之外的更新：CR-030 第 1 稿（`6c0fc5b6`）已提交，按它更新了 A5-1（发布验证归 M5-T07，闭包表标“待 CR-030”）、A5-2、A5-3；增加 A4-10（getRun 可读到 project_id）。

第 2 轮应审查第 2 稿相对 `05b2ef6c` 的差异：上述修正、新增的 AC-059-05 与 AC-061-04、C21–C24，以及这些修正是否引入新的矛盾。

### 第 2 轮（设计审查，第 2 稿的修正差异）

- 审查者：Grok（grok 1.0.89，模型 grok-4.7，reviewer 角色，独立会话），attempt `cd922f21-5a44-4b5a-a9fb-404b768734e8`，会话 `01a1ff8a-18c3-7e52-9ef6-fa0f76f0ee04`；2026-11-21T19:16:41Z–19:31:26Z，退出码 0。
- 对象：冻结提交 `39386bf0` 的只读审查副本，差异 `05b2ef6c..39386bf0`（只改了本文件）。
- 记录：主仓库 `.hoh-dev/evidence/m6spec-review-grok-r2.out`（桥的摘要，其 `report` 字段为 null）；`hoh-report` 取自同一 attempt 的 `.hoh-dev/attempts/cd922f21-5a44-4b5a-a9fb-404b768734e8/attempt.json` 的 `assistant_text_tail` 与 `stdout.jsonl` 的最后结果。
- 结论：FAIL，1 high（CR31D-50）、4 medium（CR31D-51..54）、0 low、无 critical。审查者核对了第 1 轮 CR31D-01、-03..-09 的修正已落地，CR31D-02 的修正不完整（即 CR31D-50）；本文的 JSON 块都可解析；没有重跑 validate_bundle。

| ID | 级别 | 发现（摘要） | 处置（第 3 稿） |
|---|---|---|---|
| CR31D-50 | high | 行为 6、AC-065-04 与 C23 把核验 checkout 写进 `candidates.source_path`，而 ADR-027 决定 4 规定它是导出的对象路径，`check.rs` 以 `project.join(source_path)` 读导出；核验目录在项目 `.hoh/` 下时冻结驱动拒绝 `..` 路径的 environment，把状态目录放进核验目录则对象随清理被删除 | 已修（CR31D-02 的同一类第二次：先读 `freeze.rs`、`environment.rs`、`candidates.rs`、`check.rs` 与 `rundir.rs` 写出设计修正 C26，并以 git 实测核对 clone 与取得的行为，再改条文；第 1 节“新事件”、第 2 节第 6 条、REQ-065 行为 2、6、失败模式与决定、AC-065-04、TEST-065-04、M6-T06 的 done_when、闭包表）：`source_path` 仍是导出的对象路径；核验 checkout 与验证者的运行目录同根、在项目树之外，以 `git clone --shared` 建立（对象目录只有 alternates，实测），其 `.hoh/` 作冻结的状态目录、`environment.json` 为项目环境描述的逐字节副本；冻结驱动增加对象库根的显式参数，对象写进项目的 `.hoh/objects/`；checkout 路径记在 candidate.frozen 载荷的 `checkout`；冻结返回后立即删除 checkout，验证照常在运行目录中进行；AC-065-04 断言 source_path 指向存在且摘要相符的导出对象、environment 摘要、验证者开始时 checkout 已删除、绑定 release 时导出仍在 |
| CR31D-51 | medium | `git fetch <remote> +refs/heads/<目标>:refs/hoh/...` 会自动跟随写入远端的新标签，AC 只断言 refs/heads 与 refs/remotes | 已修：argv 加 `--no-tags`；AC-065-04 断言 `refs/tags/` 不变（夹具在合并后加标签 v-new）。修正时在副本中实测（见“验证方式”）又发现两处同类写入：以 remote 名取得时 git 按 `remote.<name>.fetch` 顺带移动 `refs/remotes/<remote>/<目标>`（第 2 稿“不改 refs/remotes/”的说法不成立），并写 `.git/FETCH_HEAD`；argv 再加 `--refmap=` 与 `--no-write-fetch-head`，AC 同时断言 `refs/remotes/` 与 FETCH_HEAD 不变并核对 git 垫片记录的 argv |
| CR31D-52 | medium | C21–C24 仍写“待 CTO 决定”，而 CTO 决定记录第 11 行已写明采纳，与第 1 轮 CR31D-09 同一类 | 已修，并按“同类问题第二次先改设计”改了写法：“CTO 的问题与决定”的表增加“状态（取自决定记录）”列，每项的状态按写明的规则从记录得出并注明行号（C1 所有者批准，第 8 行；C2–C20 采纳，第 6 行；C21–C24 采纳，第 11 行；C25、C26 待定），文首与其他节不再另写状态；已采纳的项不改条文，改动写成新的 C 项并在原项注明；“验证方式”增加状态核对脚本，从记录重新计算并与表逐项比较 |
| CR31D-53 | medium | 重新授权的触发是“此前有效的 token 被 403”，而 `http.rs` 对 Host、Origin 与错误 token 返回同一个 FORBIDDEN、没有 details，页面无法区分换 token 与地址被拒 | 已修（C25；第 1 节、第 5 节的 `components.responses.Forbidden`、REQ-058 失败模式与 AC-058-01、REQ-061 行为 4、失败模式、AC-061-03、-04 与决定、REQ-059 行为 7、失败模式、AC-059-05 与决定、M6-T02 的 done_when、闭包表）：每个 403 带 `details.reason`（`bad_token` 或 `bad_authority`，两者都不符为 `bad_authority`），作为 CR-003 D1 第 1 条对 openapi 已有 403 的细化写进 Forbidden 的说明；重新授权只认 `bad_token`；AC-059-05 断言重启后第一个 403 的 reason 为 `bad_token`，并以标明 stub 的子例 (d) 断言 `bad_authority` 不触发重新授权、原 token 继续可用 |
| CR31D-54 | medium | delivery_merge_unverified 只列不符项，没有选项；fetch 先于 gh pr view，短暂不一致也会走进提问，之后没有重试或退出 | 已修：第一次不符时等待 30 s 后重做一次取得与核对，仍不符才提问；问题列出每个不符项（字段、forge 的值、本地核对的值）与三个选项：再次取得并核对、改为本地交付（以已通过发布验证的 PR 头候选完成本地交付）、取消；AC-065-04 增加短暂不一致（T：不提问）与持续不一致的两种作答（U1 再次取得后冻结，U2 改为本地交付后绑定 PR 头候选） |

第 3 轮应审查第 3 稿相对 `39386bf0` 的差异：上述修正、新增的 C25、C26 与状态核对规则，以及这些修正是否引入新的矛盾。

### 第 3 轮（设计审查，第 3 稿的修正差异）

- 审查者：Codex（codex-cli 0.171.0，reviewer 角色，独立会话），attempt `7c106e52-1229-4de8-a263-4536ea7d1956`，会话 `01a1ffaa-8f87-75d2-bed2-41ef4d22971a`；2026-11-21T19:52:10Z–20:03:26Z，退出码 0。
- 对象：冻结提交 `ce5260a9`（tree `bb5287e9`）的只读审查副本，差异 `39386bf0..ce5260a9`（只改了本文件）。
- 记录：主仓库 `.hoh-dev/evidence/m6spec-review-codex-r3.out`（桥的摘要，其 `report` 字段为 null）；`hoh-report` 取自同一 attempt 的 `attempt.json` 的 `assistant_text_tail` 与 `stdout.jsonl` 中最后的 agent 消息。
- 结论：PASS，0 critical、0 high、2 medium（CR31D-100、-101）、0 low。审查者核对第 2 轮 CR31D-50..54 均已解决（CR31D-50 在设计层解决，清扫的协调另列 CR31D-100），16 个 JSON 片段可解析，23 条 AC 都有 TEST、product 检查与唯一实施任务，任务拆分与门槛不变，C1 不变；以独立的本地 git 探针确认取得的 argv 不改受保护的引用、FETCH_HEAD、HEAD、index 与文件，删除 V 后新的验证 checkout 仍能取得 F；Rust 冻结、产品场景、cargo、live 与发布门禁为 NOT_RUN。
- 收敛：按审查收敛规则（所有者 2026-11-21），本轮没有 critical/high、两条 medium 都已修，本轮通过；第 4 稿的修正由 CTO 核对，不再另开审查轮次。

| ID | 级别 | 发现（摘要） | 处置（第 4 稿） |
|---|---|---|---|
| CR31D-100 | medium | C26 把 V 放在运行目录清扫器遍历的 `<运行目录的根>/<project_id>/` 下，只说先登记为交付 Attempt 的资源，没有说登记怎样保护 V：`host/verifying.rs` 的 `remove_unused` 只保留由存活 attempt_id 经 `rundir::dir_of` 推导的目录，`host/runner.rs` 每个 tick 调用它，`rundir::remove` 只跳过在途检查持有的路径；冻结与 tick 并发时 V 可能被提前删除 | 已修（新增 C27，细化已采纳的 C26，C26 的条文只在“提议”末尾注明；第 2 节第 6 条 (c)、(e) 与重启一句、REQ-065 行为 6 (c)、(e)、失败模式与决定、AC-065-02、-04、TEST-065-02、-04、M6-T06 的 done_when、闭包表、docs/24 复核的 2.6 行）：登记在 clone 之前提交并同时取得 `rundir::remove` 查询的进程内持有；清扫器的保留集合加入存活的交付 Attempt 登记而未注销的 V，持有在列出目录之后、删除之前核对；冻结返回、V 上的文件操作结束并按确切路径删除 V 之后才注销与释放；重启后按登记保留、由交付的恢复删除再重做，Attempt 结束时由结束处理删除。AC-065-02 增加 (f)：在 tick 之外触发、停在读出保留集合之后的清扫（合并之前触发）与交付屏障 B1（V 已建成、冻结之前）使“tick 先读保留集合、V 后建成”的交错确定发生，并在 B1、B2（冻结返回、删除 V 之前）各触发两次清扫（每次删除一个哨兵目录，证明清扫确实执行），断言 V 存在且完好、冻结成功、清理后 V 不存在而导出与冻结输入都在且摘要相符、没有未注销的登记；(g)：在 B1 kill -9 重启，断言从取得重做、clone 成功、C' 恰一行、清理结论同 (f)。AC-065-04 的正常清理断言扩到冻结输入与登记已注销 |
| CR31D-101 | medium | 状态推导规则与核对脚本只识别 `C<a>-C<b>` 范围，漏读决定记录第 12 行逐项写出的 C25、C26；以实际 CR 与最新记录运行第 3 稿的脚本，退出码 0，pending=[25, 26]、problems=[]，认可了过期的表 | 已修：规则改为单项（`C<n>`）与范围（`-` 或 `–`）都计入，所有者批准优先；表中 C25、C26 改为“CTO 采纳（记录第 12 行）”，记录的行数与 sha256 更新为第 4 稿核对时的值；脚本按新规则重写，表外状态的检查也扩到单项。先复现：第 3 稿的脚本对第 3 稿与最新记录退出码 0（漏判）；新脚本对第 3 稿（最新记录配旧的待定表）退出码 1、报 C25、C26 不符，对第 4 稿退出码 0；C22 的变异检查仍报错（见“验证方式”）。第 3 稿的诊断输出原样保留在 `.hoh-dev/evidence/m6-spec-d3/` |

## 验证方式

### r2 的自检

以下是规格片段的机械自检，**不是验收**；r2 的 27 条 AC 与两条移交的 AC 都没有实现，全部场景为 NOT_RUN。脚本与输出在本工作树被 git 忽略的 `.hoh-dev/self-tests/m6t01/cr031r2/`（脚本在 `edit/`），副本目录由 `mktemp -d -p /home/ai/dev cr031r2-XXXXXX` 建立，用完按确切路径删除。

1. 副本取 `59c00d69b`（main `841d1cdb2` 加 r1 原文），放入 CR-030 r2（`55f7aad8`）与本稿；`apply_r2.py` 先应用 CR-030 r2 的全部片段，再应用本稿第 3–7 节的片段：六个需求对象与场景、REQ-018 的决定、一个 ErrorCode、openapi 的两条路径、`/v1/events` 的说明、`Forbidden`、submitCommand 的 403、`projection.project_id` 与七个 M6 任务对象。应用前核对不重名、`Forbidden` 的 content 不变、原 403 确为对它的引用。含 OPEN 标记的文字只为核对结构而写入副本，不表示可以应用（应用步骤第 0 步）。
2. `gen_spec_views.py` 之后、重锁之前的 `validate_bundle.py`：FAIL，只有“受锁的 acceptance-scenarios.json 已变”一项预期错误；计数为 70 项需求、66 项 detailed、301 条 AC、84 个任务。把副本中的状态改为 APPROVED 后 `baseline.py relock` 退出 0（revision 45，31 个文件），再次 `validate_bundle.py` 为 PASS，errors 为空。
3. `closure_r2.py`：29 行，172 处任务引用，0 处不符；每条 AC 恰有一个 implement owner，检查的交付者是 owner 或其祖先，每任务至多 2 项需求、8 条 AC，每项 M6 需求 2–5 条 AC 且 AC 与 TEST 一一对应，M6-T04 的祖先含全部六个实现任务。两个反例都使它以 1 退出：在 AC-065-03 的提供者中加入非祖先 M6-T05；从图中删去 M6-T03 对 M6-T08 的依赖。
4. r1 的 `status_cr031.py`（未改）对本稿与现在的决定记录：31 项，C1 为所有者批准，C2–C27 为 CTO 采纳，C28–C31 待决定，0 处不符。
5. 工作树上的 `bash scripts/check.sh --bundle` 在每次提交之前各运行一次，退出码与日志路径写在交付报告中，不写进本文。

没有运行：副本上的完整 bundle、`cargo test`（本次只改文档）、任何产品、浏览器、VM 或 live 检查；第 9 节的数值只做了手算，没有在产品上测量。

### r1 的记录（历史）

以下是第 4 稿提交前在旧基线（revision 22，`8d9ae599`）上的运行，只说明当时的片段；其中的计数、闭包引用数、bundle 测试数与状态核对对 r2 没有证明力。

第 3–7 节的片段由应用脚本从本文的 JSON 块直接取出（每节的 ```json 块与 `/v1/events` 的 ```text 块），在仓库之外的副本上机械验证，不改工作树中的受锁文件。副本中的 CR 与本文只差“状态”一行（副本中为 APPROVED 以便 relock）以及片段之外的说明文字（本节）；片段部分逐字相同（提交前以脚本比较两者的全部 ```json 与 ```text 块，相同，`16-snippets-equal.out`）。第 4 稿沿用第 3 稿的应用、闭包核对与 git 实测脚本（逐字复制），按 CR31D-101 重写了状态核对脚本；四个脚本与全部输出都保存在主仓库被 git 忽略的 `.hoh-dev/evidence/m6-spec-d4/`（脚本在其 `scripts/` 下），第 3 稿的脚本与输出原样留在 `.hoh-dev/evidence/m6-spec-d3/`；副本目录 `mktemp -d /home/ai/dev/m6spec-XXXXXX` 用完即按确切路径删除。

1. 建立副本目录；`git archive` 取 `prep/M6-T01-spec` 的 `ce5260a9`（基线 revision 22 的 main `8d9ae599` 加第 1–3 稿）解到其中，`git init` 后提交为基础，再放入第 4 稿的 CR 并把“状态”改为 APPROVED。
2. 应用脚本（`python3 -I scripts/apply_cr031.py <副本>`）按第 3–7 节整体替换六个需求对象与它们的场景（场景放在旧场景的位置）、给 REQ-018 的 decisions 末尾追加一条、给 ErrorCode 的 enum 末尾追加 `WEB_ASSETS_UNAVAILABLE`、给 openapi 增加两条路径（先核对不重名）、在 `/v1/events` 的说明末尾追加一句并替换 `components.responses.Forbidden`（先核对它的 content 不变）、替换 M6-T02 与 M6-T03 并把 M6-T05、M6-T06 插在 M6-T03 之前、把 M6-T04 的依赖从 `["M6-T02", "M6-T03"]` 改为四个实现任务；`config/hoh.example.toml` 不动。
3. 在副本中运行 `python3 tools/validate_bundle.py`（预期只有受锁文件变化与生成视图过期）、`python3 tools/gen_spec_views.py`、`python3 tools/baseline.py relock --cr docs/cr/CR-031-m6-detailed-spec.md`（不需 `--add`：没有新契约）、`python3 tools/validate_bundle.py`，再以工作树的 `source .hoh-dev/env.sh` 的环境（副本中没有 `.hoh-dev/`）与 `PYTHONDONTWRITEBYTECODE=1` 运行 `bash scripts/check.sh --bundle`。
4. 闭包核对脚本（`python3 -I scripts/closure_cr031.py <副本>`，用副本中 `tools/validate_bundle.py` 的 `ancestors` 与 `owned_acceptance`）核对第 8 节表中点名的每个提供者都是该 AC 所属任务本身或其祖先（只有表中标“待 CR-028”“待 CR-030”的 M4-T06、M4-T09、M5-T07 例外，它们在副本中不存在）、每条 AC 恰归一个 M6 实现任务、表中的检查与场景的 check_id 一致、表的行恰为 23 条 AC；`--mutate` 在 AC-065-03 的提供者中加入非祖先 M6-T05，确认脚本能报错。
5. 状态核对脚本（`python3 -I scripts/status_cr031.py <CR> <CTO 决定记录>`）按“CTO 的问题与决定”写明的规则（第 4 稿：单项与范围都计入）从决定记录重新计算每个 C 项的状态，与表的“状态”列逐项比较，并确认“审查记录”之前、该节之外没有为单项或范围写状态。CR31D-101 的红/绿：先以第 3 稿的脚本对第 3 稿与最新记录复现漏判，再以新脚本分别核对第 3 稿（最新记录配旧的待定表，应失败）与第 4 稿（应通过）；另以两份第 4 稿的变异副本确认脚本能报错：C22 改标为“待 CTO 决定”，以及在“不变的部分”中写一句 `C27 待 CTO 决定。`。
6. git 实测（第 3 稿的 `scripts/git_probe.sh`）第 4 稿没有重跑：C27 不改取得、clone 与检出的 argv，第 3 稿的结果仍适用（`.hoh-dev/evidence/m6-spec-d3/git-probe.out`）。

结果（第 4 稿提交前的运行，2026-11-21 UTC；输出文件名为 `.hoh-dev/evidence/m6-spec-d4/` 下的文件）：

- 复现 CR31D-101：第 3 稿的状态脚本对第 3 稿与最新记录（13 行，sha256 `9d34f0ca…40`，`13-record-sha256.out`；第 13 行是 CR-032 的裁定，提到 CR-031 的 C12 但没有 `adopted`，按规则不计入）退出码 0，pending=[25, 26]、problems=[]（漏判，`00-status-d3-script-on-d3.out`）；新脚本对同一输入退出码 1，报 C25、C26 的表值“待 CTO 决定”与记录给出的“CTO 采纳（记录第 12 行）”不符（`01-status-new-script-on-d3-stale.out`）
- 应用脚本：退出码 0（applied，`02-apply.out`）
- 应用片段后、生成视图与 relock 之前的 `python3 tools/validate_bundle.py`：退出码 1，status=FAIL，只有三项预期的错误（受锁的 contracts/acceptance-scenarios.json 已变、docs/02 与 docs/18 过期），没有归属或格式错误（`03-validate-before.out`）
- `python3 tools/gen_spec_views.py`：退出码 0（`04-gen-views.out`）
- `python3 tools/baseline.py relock --cr docs/cr/CR-031-m6-detailed-spec.md`：退出码 0（Baseline HOH-BASELINE-1.1 revision 23 verified (27 files)，`05-relock.out`）
- `python3 tools/validate_bundle.py`：退出码 0；status=PASS，errors=[]；counts：requirements=70、detailed_requirements=49（原 43）、acceptance=231（原 214）、development_tasks=67（原 65）（`06-validate-after.out`）
- 副本中改动的文件：contracts/acceptance-scenarios.json、contracts/baseline-lock.json、contracts/development-tasks.json、contracts/openapi.json、contracts/protocol.schema.json、contracts/requirements.json、docs/02-functional-spec.md、docs/18-traceability.md、docs/cr/CR-031-m6-detailed-spec.md（`07-changed-files.out`）
- 闭包核对：退出码 0；23 行、23 条 AC、123 处提供者引用（含“本任务”；第 3 稿 122，AC-065-02 一行增加运行目录清扫器与在途持有的提供者 M2-T16），5 处为“待 CR-028/CR-030”，0 处不符；M6-T02=2 项需求/6 条 AC、M6-T05=2/8、M6-T06=1/5、M6-T03=2/4，23 条 AC 都恰有一个所属任务（`08-closure.out`）；变异检查：退出码 1，报 1 处不符（not ancestor M6-T06 AC-065-03 M6-T05，`09-closure-mutation.out`）
- 状态核对（第 4 稿）：退出码 0；27 项，所有者批准 C1，CTO 采纳 C2–C26，待 CTO 决定 C27，0 处不符（`10-status.out`）；C22 变异：退出码 1，报 C22 不符（`11-status-mutation-c22.out`）；表外单项状态的变异：退出码 1，报 `status outside the table: 'C27 待 CTO 决定'`（`12-status-mutation-outside.out`）
- `bash scripts/check.sh --bundle`（同一副本）：退出码 0；Ran 570 tests in 149.515s；OK (skipped=2)：`test_ledger_outline_requirements_not_ready`（“M3 already detailed”）与 `test_repository_packages_verified`（“Pi packages not installed here”），两项在 main 上同样跳过，不计为产品 PASS（`14-check-bundle.out`）
- 工作树（相对 `ce5260a9` 只改本文件，加入本行之前）上的 `bash scripts/check.sh --bundle`：退出码 0；Ran 570 tests in 133.818s；OK (skipped=2)，跳过项同上（`15-worktree-check-bundle.out`）
- Rust 演示（第 1 稿第 5 步）在第 2–4 稿中没有重跑（NOT_RUN）：第 3 节的 ErrorCode 改动与第 1 稿逐字相同，第 1 稿的结果仍适用（只改 schema 时 `cargo test -p hoh-core --locked --test protocol_roundtrip` 失败于 `rust_enums_list_exactly_the_schema_values`，加入 `WebAssetsUnavailable` 后 8 passed，`cargo check --workspace --all-targets --locked` 退出码 0）；完整的 `cargo test --workspace --locked` 是应用时的步骤（“应用时的步骤”第 3 条），也没有运行。C27 涉及的清扫器代码只经阅读核对（`host/verifying.rs` 的 `remove_unused`、`host/runner.rs` 的每 tick 调用、`verify/rundir.rs` 的 `remove`、`verify/check.rs` 的 `hold_checkout`），没有运行

本 CR 的 23 条 AC 都是待实现的规格，产品的红/绿与全部 web-e2e、deployment、integration、recovery 场景（含 AC-065-02 新增的 (f)、(g)）都 **NOT_RUN**；以上只是规格片段与状态记录的机械自检，不是验收。设计审查第 1、2 轮为 FAIL，第 3 轮为 PASS（两条 medium 由第 4 稿修正，CTO 核对，见“审查记录”）。

## 应用时的步骤（M6-T01 领取时，M5-T04 之后）

r2（RF-010）：应用的对象是“已应用 CR-030 r2 的 main”，不是 r1 写作时的基线；下面的步骤以 r2 的文字为准，r1 的应用脚本不能直接使用。

0. **先收口 OQ-M6-1。** 所有者决定之后，把 REQ-060、REQ-061 中并列的两种文字收成一种（AC-060-03、AC-061-01、AC-061-03 与对应的 TEST-060-03、TEST-061-01、TEST-061-03、REQ-061 的引言、M6-T03、M6-T05 与 M6-T08 的 done_when），经差异审查后再应用；未决定时不得把含 OPEN 标记的对象写进受锁契约，也不得自行取 PROPOSED 的写法。
1. 按当时的 main 重核本 CR：“对未应用规格的假设”逐条核对（CR-028、CR-030 已应用后的 requirements、openapi、protocol、development-tasks），第 8 节的闭包表按实际应用的 M5 任务重新机械核对（r2 已换成实际任务），连同“删去一个祖先”的反例；核对 M4 已验收的 activity、status 形状（P1、P2、CR-064、CR-065）与第 9 节；有变化的先写进本 CR 的更正、经审查后再应用。
2. 按 docs/21 的“基线变更的机械步骤”在工作树中应用第 3–7 节的片段（都是完整对象：六个需求对象与它们的场景整体替换，REQ-018 的 decisions 末尾追加一条，ErrorCode 的 enum 末尾追加一个值，openapi 增加两条路径、在 `/v1/events` 的说明末尾追加一句并替换 `components.responses.Forbidden`，M6 的任务按第 7 节替换与插入；r2：submitCommand 的 403 与 projection.project_id 按第 5 节补充；M6-T02、T03、T04 取代的是 CR-030 r2 应用后的同 id 对象，REQ-056、REQ-057 的文字与场景不动；合并而不是覆盖此后增加的错误码、设置 CAS、UI 预算与场景），在同一提交中把 `WEB_ASSETS_UNAVAILABLE` 加进 `crates/hoh-core/src/protocol.rs` 的 `ErrorCode`，并把 docs/03 第 51 行（r2：现为第 53 行，按文字定位）的“每个请求都要携带……token”改为“每个 API 请求”（C1，所有者已批准），写明外壳不含项目数据。
3. `python3 tools/gen_spec_views.py`；`python3 tools/baseline.py relock --cr docs/cr/CR-031-m6-detailed-spec.md`；`python3 tools/validate_bundle.py`；`bash scripts/check.sh --bundle`；`cargo test --workspace --locked`（docs/24 第 5 节）；提交。
4. r2：本 CR 应用后，M6-T02 与 M6-T07 各自写出自己的契约 CR（getSettings 与 status、activity 的类型；RevisePrompt、预览与迁移），在各自的 TDD 之前审查、批准并重锁；M6-T05 的 project_id 与 cursor_ahead 已在本 CR 的第 5 节。安装、打包与文档的改动（manifest.json、web/ 缺失即失败、docs/04、docs/11、docs/12 的过渡说明）在第 7 节各任务的 done_when 中。

## 交给 M7 的事项（r2）

M7-T01 领取时，把实际合并后的提供者图、deployment 的成本账与各项举证的前置条件交给它（应改 3）；这是交接说明，不是 M6 的义务，也不提前开始 M7 的工作。

# CR-063 · listEvidence 返回证据对象登记的文本分类

ID：CR-063
状态：APPROVED
批准人：lead（CTO）依 CR-003 D1 于 2026-12-16 在记录提交批准并重锁（基线第 43 版 → 第 44 版）。本 CR 为附加细化：`listEvidence` 的工件增加可选 `text_kind`，不改 REQ、AC、检查计划或门禁。本 CR 与实现经两段互补审查（Pi 半 A：SQL、登记与 host，TEXTKIND-R-100..149；agy 半 B：CR-063、客户端与测试，TEXTKIND-R-150..199）：第 1 轮两半均 PASS，无 critical、high、medium。记录见 `reports/reviews/M4-T05-TEXTKIND.md`
日期：2026-12-15
类别：CR-003 D1 细化
基线：起草于 `task/M4-T05-textkind`，起点 `8943a20868a2249e5726d0499989a05c8cc4369d`（第 43 版）；审查通过后分支 rebase 到 main `575456ee3`（range-diff 全为“=”，见审查记录），在记录提交重锁为第 44 版。
依据：REQ-012、[CR-060 决定 1、2](CR-060-frozen-diff-and-test-sources.md)、T05-TEXTKIND-ROUTES。

## 问题与范围

CR-060 规定证据块显示本次执行的 `execution.json`，对象只有在登记分类为 `text` 时才按文本读取。检查产生的记录是无 NUL 的 UTF-8 文本，MIME 为 `application/octet-stream`。但 `GET /v1/runs/{run_id}/evidence` 的工件只有 `artifact_id/sha256/path/bytes/mime`，客户端 `resolve_evidence` 仍按 MIME 选视图。这样既读不到上述记录正文，也可能向二进制或未分类对象发出正文请求。

## 决定

1. `listEvidence` 在非空的 `items[].artifact` 内增加可选字段 `text_kind`。host 在证据页的读事务内与字节、搜索路由取同一登记事实，按工件绑定的 SHA-256 取 `ui_object_metadata.text_kind`，返回 `"text"`、`"binary"`，无登记返回 `null`。无工件仍返回 `artifact: null`。保留 MIME、候选绑定、水位、游标和错误语义，查询遵守 CR-044 的登记与计量约束。
2. 客户端只为 `text` 读取正文。其他值、`null` 和旧响应缺字段均只显示元数据与下载动作，禁止按 MIME、路径或默认值推断，也不探读对象。两种视图都显示候选、证据、状态及本对象的 `artifact`、`sha256`、`bytes`，下载视图另有 `media`、`action download`。

在已登记的 `EvidenceWindow` 中按 `m.object_sha256 = a.sha256` 左连接 `ui_object_metadata m`。主键保证每个工件至多匹配一行，原有窗口上限 512、行序和计量不变。登记计划在原有断言上增加该主键的索引、等值键和 `SEARCH` 断言。此语句属于证据分页，不在 `getRun` 的两个枚举和独立快照中。修改 `query_sql/readers.rs` 涉及 ADR-044 §0 的可信基，须经两名互补审查者复核。

## 断言与验收依据

- AC-012-03 / TEST-012-03 的 S5a 有三处将记录对象按 MIME 预期为 `action download`。依 CR-060 决定 1、2，登记为文本的对象应显示记录正文。索引重建后重试那一处改为检查记录的 JSON 文本和绑定身份，保留无 `status error`。同名文件用例打开 C1、打开 C2 两处均改为检查各自的记录文本和工件身份。仍逐项检查同名、不同对象、候选、证据、历史/当前状态、各自的 SHA-256，C1 中仍排除 C2 的候选、证据及摘要。原错误、重试、返回、草稿、锚点和只读断言保留。
- AC-012-02 / TEST-012-02 要求二进制 B 的 PTY 只有元数据与下载动作，原始控制标记字节为零。保留原 Range、搜索、422 和 PTY 断言，增测把含 NUL、无效 UTF-8 和 ESC/OSC 标记的 B 绑定到证据记录，核对下载视图、零标记及零正文请求。客户端用 MIME 与登记分类相反、缺字段和空分类的响应验证两种视图及实际请求，host 核对每项的摘要、分类和空值。S5b 的证据响应夹具透传记录已有的分类，绑定断言不变。

在原有 32×120 PTY 里，展开的 12 行正文可能把身份开头挤出列表视口。证据 ID 和状态同列一行，让八类块交互用例的 `evidence.recorded` 行仍可用鼠标指向。原尺寸、滚轮位置与断言不变。上述三处先在列表核对 SHA-256、记录的 `schema_version` 和与证据 ID 相符的 `record_id`，再在同一块的全屏视图一起核对完整身份和记录正文。进入全屏及返回时均比较草稿、光标和两个锚点。

## 受锁文件与不变内容

只在 `contracts/openapi.json` 的 `listEvidence` 描述增加一句，并同步 `docs/05-data-api.md`。`Page` 信封仍封闭，`items` 的元素原为开放对象，所有 schema 不变。字节和搜索路由、头部、事件、数据库、既有 CR 不变。保留 REQ-012 的八类块和全部动作，不改任何需求、AC、TEST、映射、发布范围、检查计划、发布政策、阈值、门禁、证据规则或 CONTRACT 决定。

## 验证与批准

以原实现跑红，再跑同一组测试、相关回归、变异和静态检查。运行 `python3 tools/gen_spec_views.py`。本分支保留 DRAFT 和原锁，bundle 应只报告 OpenAPI 基线摘要不符。仅在临时副本模拟批准、生成视图、重锁、核验并跑完整 bundle，随后删除副本。该实验和开发自测均不构成批准或验收。独立审查后由 lead 在审查记录提交中办理批准和重锁。

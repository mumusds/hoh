# CR-060 · 冻结差异与检查输出块的来源

ID：CR-060
状态：APPROVED
批准人：lead（CTO）依 CR-003 D1 于 2026-12-11 在记录提交批准并重锁。实现与本 CR 经两名互补审查者（agy S5B0-R-100..199、Claude S5B0-R-200..299）第 1 轮判定 PASS，修复轮（Codex）由 lead 核查；本 CR 不放宽任何检查（见“不放宽”）。记录见 `reports/reviews/M4-T05-S5b0.md`
日期：2026-12-10
类别：CR-003 D1 细化
基线：`task/M4-T05-s5b0` 从 `05dac9f62c834204f7e52fa294fd3cd2138187e3` 开始。
依据：DC-T05-KINDS revision 4 + revision 4a，设计审查第 4 轮通过；实现与本 CR 仍须独立审查。

## 问题与范围

REQ-012 要求八类块，现有 `evidence.recorded` 没有候选身份和 evidence 类别，工件事件缺少已经登记的文本分类，冻结候选也没有可读取的代码补丁。REQ-064 的已枚举 GC 根没有 `candidate.frozen.artifacts[]`。本 CR 细化这些生产事实及其消费语义；S5b-0 实现生产者，S5b 接入客户端及原定八类交互验收。

## 决定

1. test 块只来自 evidence 类别为 `check` 的一次执行，身份为 `entity:test:<evidence_id>`。类别只采用 intake 对命令首词与 `ATTEMPT_MARKER` 的既有判定，`evidence.recorded` 加法携带 `kind` 和 `candidate_id`。不得根据 check_id、空 observations 或空输出推断：attempt 级否决即使命名 independent-review/independent-qa，也不产生 test 块。折叠摘要采用 observations 的状态数和 TEST id；正文为 stdout.log，只有它为零字节且 stderr.log 非空才改用 stderr.log，标题明示文件，不拼接。引用涵盖 evidence、候选、TEST 及全部实际登记工件（3+N），evidence 块仍独立显示 execution.json。历史事件缺字段时，打开时按 evidence_id 从 evidence 查询读取真实绑定；读取失败明确 unknown，不猜候选或类别。
2. 工件的 `text_kind` 只描述对象自身全部字节，采用现有 UTF-8 且无 NUL 的分类。事件可选字段缺失时客户端采用非文本元数据/下载视图；二进制源文件的 Git 编码补丁通常是文本对象。注册、ArtifactRow JSON 往返和恢复保留该事实，不按 MIME 或文件扩展名猜测。effect 完整比较保留全部身份字段：artifact_id 照旧由 sha256/path 派生，不新增只改变原始 artifact_id 的拒绝；sha256、path、bytes、mime、kind、name 任一侧变化仍拒绝，双方的 text_kind 也比较。缺少的一方先从该 sha256 已登记的 ui_object_metadata.text_kind 补齐；无登记则由 store 以同一 inspect 规则校验并分类已存对象的完整字节，不从 MIME、路径或默认值推断，缺失或不可读对象以完整性错误拒绝。补齐后逐字段比较。已观察效果的实际 reconcile 结算不重走 runner::effect 双份工件比较，恢复测试与比较测试分别覆盖这两条路径。
3. diff 块来自冻结时登记的候选代码补丁，身份为 `entity:diff:<candidate_id>`。基准是对 Run 全部 Task 调用 code_base 得到的最早 writer 起点；起点发生在首个提交之前则用 Git 空树（按该仓库自己的对象格式以 `git hash-object -t tree /dev/null` 取得，SHA-1 与 SHA-256 仓库都适用，S5B0-R-203），没有起点则不生成补丁，绝不回退 commit^。host 在冻结事务前用 reader 查询该基准。同一 Run 的候选均显示自该起点以来的累计变化。
4. 补丁以 `git diff --binary --no-color --no-ext-diff --no-textconv <base> <commit>`（前加与 drafting 观察相同的中性 `-c` 配置：color.ui=false、diff.renames=false、diff.relative=false、diff.ignoreSubmodules=none、diff.submodule=short、diff.orderFile=/dev/null 及 log 三项；仓库自己的配置不改变存储字节，S5B0-R-202）流式写入项目对象区 staging，不整块缓存在 host 内存中。首次可用空间不大于本次冻结配置的 min_free_bytes 时不启动 diff Git；否则预算为 `(free - min_free_bytes) / 2`，覆盖 staging 和 canonical 发布复制。输出不得超过预算；超预算时停止、终结并回收 Git、删除本次 staging。完整文件只经同一 min_free_bytes 的 canonical put_file_checked 发布；put 后删除源 staging，ObjectHash reservation 持有到 candidate.frozen 事务提交。`--numstat` 用同一中性配置，对同一基准和提交给出 files_changed、insertions、deletions。事件加法携带 diff_base、diff_stats、artifacts（ArtifactRow JSON，含已知 text_kind）。无基准、低空间或 Git/发布失败不使候选冻结失败，而是 `diff:null` 及 `diff_reason:no_base|storage_low_space|git_failed`；客户端显示原因。历史事件未记录 diff 时明确提示未记录。
5. REQ-064 的根集合增加 `candidate.frozen.artifacts[]`。字段可选，旧事件缺失/null 不产生解析诊断，也不阻断其他孤立对象回收。对象随事件保留，包含历史/失效候选；登记本身仍不是 GC 根。AC-064-03 的逐根 fixture 增加独立 diff 对象，并核对 owner、event id 和摘要，以及提交前 reservation 到提交后事件根的交接。

## 受锁文件与生成视图

只修改 `contracts/requirements.json` 的 REQ-012、REQ-064 decisions，追加上述细化。原 AC、TEST 映射、behavior、failure_modes、优先级、发布范围和 release_class 不改。由生成工具更新 docs/02-functional-spec.md、docs/18-traceability.md，若后者字节未变则不制造改动。

本分支保持 DRAFT，不重锁 baseline。分支 bundle 预期在 requirements 摘要不匹配处失败，保留原始失败记录。仅在本会话创建、登记的临时副本中临时 APPROVED，执行生成与 relock，再运行 bundle 证明可重锁；随后按确切路径核对并删除副本。该实验不是批准，也不写回分支的锁。独立实现/CR 审查后由 lead 在记录提交批准并重锁。

## 不放宽

- 没有范围删减：八类块、键鼠动作、历史身份、文本/二进制行为与原验收义务全部保留。本切片自测不替代 S5b 的 TEST-012-01，也不自签验收。
- 不降低任何 gate 或阈值：缓存、延迟、内存、空间配置范围、48 h 宽限、引用保护、pin、独立 QA/Review 和最终 release_gate 均不变。
- 不改变 CONTRACT 的架构、单写者、冻结候选或角色分工。
- `contracts/openapi.json` 不变：没有新路由或封闭 schema 字段，新增字段仅在开放事件 payload；BlockRef 不扩展。
- `contracts/sql/` 不变：复用已有 events、artifacts 和 ui_object_metadata；不用 schema 迁移。
- `contracts/candidate.schema.json` 不变：补丁不塞入 candidate.json，不改变候选内容身份。
- `contracts/protocol.schema.json` 不变：沿用开放事件 payload 和已有消息身份。
- `tests/check-plan.json`、release-policy、required gates 不变：原检查继续覆盖，新测试随已有 lib/integration targets 运行。
- `docs/13-adapters.md` 不变：来源是候选和执行证据，未增加 adapter 映射。已锁定的 CR-028 不原地修改，本 CR 只补充其根枚举及块来源。

# CR-056 · CR-053 的补充：预算视图的读取迁入 `read_sql.rs` 后，预算调用点守卫的精确例外

ID：CR-056
状态：APPROVED（2026-12-07，CTO 依 CR-003 D1 预授权批准；独立 Review 会话 Claude `75c2f9e7-c709-4569-b38e-f7347382f9e8` 对草稿 1 判定 PASS、无 critical/high，三处判定均“不是放宽”；草稿 2 按审查处理了全部发现，见 §7；审查记录 `reports/reviews/M4-CR-056.md`）
批准人：CTO 依 CR-003 D1 预授权（独立 Review 会话 `75c2f9e7-c709-4569-b38e-f7347382f9e8`）
日期：2026-12-07
基线：`main` `20d00525`（HOH-BASELINE-1.1 第 41 版），分支 `task/M4-typed-s3`。不改任何受锁文件，不 relock，不登记入锁（先例 CR-051、CR-053）。不改 `tests/check-plan.json`、`scripts/product/persistence_scan.py` 的规则、`persistence-whitelist.json` 与 `clippy.toml`。
关联：ADR-044（§0、D2、D3、D8、§8 S3、§13），CR-053（§3.11、§10、§11、§13、§15），M4-T06 S4（`persistence/status_projection.rs`），M3-T10 的 DC-T10（预算调用点只经一个视图），REQ-023（AC-023-01），REQ-013、REQ-014，CR-003 D1，docs/21。

## 1. 背景

CR-053 §3.11 逐个核对了 S1–S5 会改到其源码的其他检查，其中一行判定 hoh-app 的
`test_023_01_dc_budget_call_sites_use_one_view`（`crates/hoh-app/tests/m3t10_fixes/budget_sites.rs`）不受影响，理由是
“链上读 budgets 的文本只有 `retry::run_cost` 的 `SELECT price_known FROM budgets …`，移进 `read_sql.rs` 后不命中这些词”。

这个前提在 CR-053 批准之后不再成立。M4-T06 S4 先于 DC-CR046-TYPED S3 并入 `main`（它把状态页的预算接到
`budget_view` 的提交晚于 CR-053 的批准提交），给 getRun 加了组件 `status_projection`，其中 `budget_caps`
（`status_projection.rs:121`）调用 `budget_view::run_caps`（`budget_view.rs:201`），后者调用 `budget_view::rows`
（`budget_view.rs:175`；`load` 也调用它），执行：

```sql
SELECT kind,limit_value,used_value,reserved_value,price_known FROM budgets WHERE scope_kind=?1 AND scope_id=?2 ORDER BY kind
```

`budget_view::rows` 已列在 `GET_RUN_READ_FUNCTIONS` 中。它是共享读取函数：链上经 `run_caps` 调用，写者与准入一侧经
`budget_view::load`（`&Transaction`）调用。按 ADR-044 D2，链上执行的每条文本登记为 `ReadSql` 的变体、写在
`query_sql/read_sql.rs` 中；按 D3，共享读取函数改收 `&dyn Reads`，写者照旧传 `&Transaction`（强制转换）。S3 的根只给出
`&GetRunTx`，所以这条读取必须在 S3 中转换，不能留在 `&Connection` 上。

文本迁入 `read_sql.rs` 后，现有守卫在产品代码上就会变红。S3 的开发者在 `20d00525` 上用守卫自己的 `sources`、`masked`、
`product`、`audit` 做了复现（自测，非验收）：对照当前源码 rc 0；只把这条文本加进 `read_sql.rs` 的副本，rc 101，报
`private budget access in query_sql/read_sql.rs: limit_value`；迁入的文本与 `budget_view.rs` 中的原文逐字节相同（124 字节）。
证据在 `hoh-wt/typed-s3/.hoh-dev/self-tests/typed-s3/` 的 `step0-final-source-audit-control.log`、
`step0-final-source-audit-relocated.log`、`step0-final-sql-bytes.log` 与 `checkpoint.md`，开发者报告在
`.hoh-dev/m4t06/typed-s3-codex-final.txt`（主仓库）。

所以这不是守卫的缺陷，而是 ADR-044 的设计要求对这项检查做一处改动。ADR-044 D9 与 CR-053 规定：改动现有检查要经 CR。
CR-053 已批准且未登记入锁，按它 §13 第 4 条，此后的改动另写 CR，即本 CR。

## 2. 守卫今天保证什么

`audit` 对持久化的全部生产源码做三件事。`sources()` 取 `hoh-core/src/persistence` 下除 `tests` 目录与 `tests.rs` 之外的
`.rs`；`product()` 去掉每一个恰好标注 `#[cfg(test)]` 的项，其后的产品项照样检查（现有的 dc3 负例钉住这一点），标注
`#[cfg(all(test, …))]` 之类的项不去掉。

1. **私有预算读取。** 除五个列出的文件（`budget_view.rs`、`consult/children.rs`、`consult/bounds/mod.rs`、
   `consult/listing.rs`、`team.rs`）外，去掉空白与反斜杠、转成小写后的文本中不出现 `limit_value`、`used_value`、
   `reserved_value`、`select*frombudgets`。例外只有两条精确的消耗写入：`retry.rs` 与 `closing.rs` 中各一条
   `UPDATE budgets SET used_value = used_value + …`，各须恰好出现一次（否则 `consumption writer changed`），比较前从文本中
   去掉。
2. **调用次数。** `budget_view::load(`、`.task_stop(`、`.consult_stop(`、`.any_stop(` 按文件计数，等于固定表。
3. **旧函数。** `load_budget(` 等旧的逐点计算不再出现；`budget::stop(`、`budget::unenforceable(` 不出现。

它保护的性质（下称 P）：预算额度只由共享视图（以及列出的 consult、team 读取）读出，其他文件不自己读额度、不自己算预算规则。

它是源码文本检查，今天已有这些局限，本 CR 不改变它们（审查 CR056-R-106 列出后两条，记入 M4 低项包另行处理）：
把字面量拆开再拼接（`concat!` 之类）能绕过第 1 项；禁词表不含带限定或带列的星号写法（`SELECT b.* FROM budgets b`、
`SELECT *, kind FROM budgets`、`SELECT * FROM main.budgets`、`SELECT * FROM "budgets"`）；`#[cfg(test)]` 若标在不带花括号的
match 分支上，`product()` 会把后面的产品分支一并去掉（今天的代码中没有这种写法）。

## 3. 改动

只改 `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs` 的 `audit`，并在同一文件加负例与正例测试。三条规则：

**规则 1：锚定在变体分支上的精确文本例外。** 另设一张“精确读取”表（不并入消耗写入的表，那张表的注释与报错信息只说写入，
照旧不变），只有一项：文件 `query_sql/read_sql.rs`，内容是去掉空白与反斜杠之后的整段分支
`ReadSql::<V>=>{"<第 1 节的那条文本>"}`；rustfmt 不加花括号时的写法 `ReadSql::<V>=>"<文本>"` 同样接受（两种写法合计）。
引号是例外的一部分，所以文本前后追加任何内容（例如结尾加 ` DESC`，或在前面加一个遮住 `budgets` 的同名 CTE）都不再匹配。
这段分支在 `read_sql.rs` 中必须恰好出现一次，否则失败，信息为 `budget view statement changed: query_sql/read_sql.rs`；
比较前从文本中去掉这一次出现。`read_sql.rs` 的其余内容照旧做第 1 项的检查，所以任何别的含预算字段的文本，以及挂在别的
变体分支下的同一文本，都照旧被拒绝。多个变体共用一个分支（`A | B =>`）、文本写成常量或放进 `cfg` 分支，由 G2 第 1 部分的
整文件模板拒绝；两个分支写同一文本，由 G2 第 2 部分的文本唯一性拒绝（ADR-044 D2）。

**规则 2：只有共享视图执行它。** `<V>`（名字由 S3 的 STEP 0 定）按完整标识符匹配（前后都不是标识符字符，在 `product()`
的结果上、去空白之前匹配；`Task<V>`、`<V>X` 不计数）：在持久化生产源码中只能出现在 `query_sql/read_sql.rs`（次数由测试写死：
声明、分支、`ALL` 各一次）与 `budget_view.rs`（恰好一次，在 `rows` 中）。任何其他文件出现它就失败，信息为
`budget view statement used outside budget_view.rs: <file>`；`budget_view.rs` 或 `read_sql.rs` 中的次数不对，信息为
`budget view statement count changed: <file>`。用 `use … as` 改名、`use ReadSql::*` 后裸写、在字符串里写出名字，都要写出
原名，所以都会命中（失败的方向）。

**规则 3：`run_caps` 的调用点计数（加严，审查 CR056-R-105）。** M4-T06 S4 新增的 `budget_view::run_caps` 把 Run 级的原始
额度交给调用者，今天的计数表不数它，别的文件可以据它的结果自己算预算规则而不被发现。第 2 节第 2 项的计数表加上
`budget_view::run_caps(`，期望恰好 `status_projection.rs` 一处。

`budget_view::rows` 改收 `&dyn Reads`，经 `db.statement(ReadSql::<V>)` 准备（准备方式与今天的 `prepare` 对应，按 S2 的规则
逐字节对照，ADR-044 §13 第 5 条）；`run_caps` 改收 `&dyn Reads`；`load` 的签名不变（`&Transaction` 强制转换）。这些是
ADR-044 已规定的转换，写在这里只为说明守卫面对的新形状。

CR-053 §3.11 中 `test_023_01_dc_budget_call_sites_use_one_view` 那一行，自 M4-T06 S4 并入起以本 CR 为准。

## 4. 先红后绿（S3 的 STEP 0 照此取证，CR-053 §10 第 1 条）

1. **改动前。** 在 STEP 0 迁入文本、守卫未改的树上运行 `test_023_01_dc_budget_call_sites_use_one_view`：期望失败，信息为
   `private budget access in query_sql/read_sql.rs: limit_value`。
2. **负例与正例先写**，各自在改动前与改动后运行一次并记录结果。改动后每个负例都失败，且只报出自己那条问题；每个正例都通过：
   - N1 在 `read_sql.rs` 中另加一条含预算字段的文本（例如 `SELECT limit_value FROM budgets`）：`private budget access in query_sql/read_sql.rs`。
   - N2 这段分支在 `read_sql.rs` 中出现两次，含只差空白的第二份：`budget view statement changed`。
   - N3 这条文本被改动，含只在原文前后追加的改动（结尾加 ` DESC`）：`budget view statement changed`，余文中的预算字段照旧被拒。
   - N4 同一文本挂在另一个变体的分支下，`<V>` 的分支改为别的文本：`budget view statement changed`（规则 1 的分支不再存在），余文中的预算字段被拒。
   - N5 在 `status_projection.rs` 中执行 `<V>`：`budget view statement used outside budget_view.rs: status_projection.rs`。
   - N6 在另一个文件中 `use … ReadSql::<V> as X;` 后执行 `X`：同 N5 的信息（该文件名）。
   - N7 在另一个文件中 `use … ReadSql::*;` 后裸写 `<V>`：同 N5 的信息。
   - N8 在另一个文件的第一个测试项之后的产品项中写 `<V>`（仿 dc3 负例）：同 N5 的信息。
   - N9 `budget_view.rs` 中 `<V>` 出现两次：`budget view statement count changed: budget_view.rs`。
   - N10 另一个文件调用 `budget_view::run_caps(`：计数表不符。
   - P1 另一个文件中出现标识符 `Task<V>` 或 `<V>X`：不计数，审计通过。
   - P2 `<V>` 出现在另一个文件中恰好标注 `#[cfg(test)]` 的项里：被 `product()` 去掉，审计通过。
   - 现有负例 `test_023_01_dc3_pin_checks_writer_after_first_test_item`、`…_inputs_after_first_test_item` 改动前后都失败。
3. **改动后。** `test_023_01_dc_budget_call_sites_use_one_view` 在 STEP 0 的树上通过；hoh-app 的 `m3t10_fixes` 全部通过。

负例与现有两项同样以“在 `sources()` 的副本中注入、`catch_unwind(audit)`、核对 panic 信息”的方式写在 `budget_sites.rs` 中。

## 5. 不变的内容

- 第 2 节第 1 项对其他文件、其他文本的检查，第 2、3 项已有的计数与旧函数检查，一概不变（规则 3 只多数一项）。
- 消耗写入的两条例外与它们的注释、报错信息不变。
- 产品行为、getRun 的应答与执行的语句不变（文本逐字节相同，准备方式按 S2 的规则对照）。
- ADR-044 D2 的模板与 G2 的准入检查不变：这条文本是只读的 `SELECT`，按 G2 第 2 部分准入。

## 6. CR-003 D1 逐条核对

| 条件 | 结论 | 理由 |
|---|---|---|
| 1. 细化或修正规格之间的不一致 | 满足 | 修正 CR-053 §3.11 与 M4-T06 S4 并入后的代码之间的不一致；没有新需求、新 AC |
| 2. 不删除需求或 AC，不把 required 改为 degradable，不缩小 release_targets | 满足 | `contracts/` 不改 |
| 3. 不放宽任何门禁、检查或证据规则 | 满足（独立审查逐条判定：规则 1 否、规则 2 否、残余否） | 改动前，这条文本可以出现在五个豁免文件中（其中 `budget_view.rs` 实际承载它）；改动后，它另外只多出一个精确位置：`read_sql.rs` 中 `<V>` 的分支，恰好一次、逐字节固定、带引号界定，而 `<V>` 只能由 `budget_view.rs` 使用（规则 2）。其他任何文件经这条语句读额度都会失败，与改动前其他文件写出预算字段就失败相同；`read_sql.rs` 中的其他预算文本照旧失败。规则 3 是加严。性质 P 保持 |
| 4. 不改变 CONTRACT 的架构与交互决定 | 满足 | 只改一个测试文件 |

**残余（与今天拆字面量同类的有意规避，不是本 CR 引入的放宽；ADR-044 §0 与 R6 把这类有意改动定为文本绊线不覆盖的范围）。**
规则 2 按名字匹配。不写出 `<V>` 的名字也能拿到这条语句的路径有：

- 遍历 `ReadSql::ALL` 或按下标取变体再执行。`ALL` 是 `pub(in crate::persistence)`；`20d00525` 的持久化生产代码中用到它的有
  `read_sql.rs` 自身（定义与 `const` 断言）、`read_handle.rs` 的执行门（核对调用者传入的变体在 `ALL` 中），以及 `query_sql.rs`
  的两个调试函数，都不按下标或遍历取变体去执行。
- 调试构建下，`pub` 的 `debug_get_run_sql`、`debug_get_run_sql_names`（`query_sql.rs`，由 `persistence/mod.rs` 再导出）能不碰
  `ALL` 就枚举出这条文本，持有连接的文件可以再直接 `prepare` 它。
- 禁止写出 `ReadSql::ALL` 这类附加规则也关不住这些路径（`use … ReadSql as Q; Q::ALL`、类型别名、`<ReadSql>::ALL`、别处
  `impl ReadSql` 中的 `Self::ALL` 都能绕过），所以本 CR 不加这类规则，不把它写成能关住残余。

## 7. 审查与批准

独立审查（CR-003 D1）：Claude 会话 `75c2f9e7-c709-4569-b38e-f7347382f9e8`，对草稿 1（`.hoh-dev/m4t06/cr056-draft1.md`，
sha256 `af841f29…0fc4c`）判定 PASS，无 critical/high；三处判定均“不是放宽”。报告在主仓库
`.hoh-dev/m4t06/cr056-review-claude-final.txt`。草稿 2 对发现的处理：

| 发现 | 等级 | 处理 |
|---|---|---|
| CR056-R-100 例外未锚定到 `<V>` 的分支 | medium | 规则 1 改为带引号的整段分支；N3、N4 覆盖追加与换分支；写明依赖 G2 第 1、2 部分 |
| CR056-R-101 残余描述不全 | low | §6 残余照实列出各路径，不加关不住残余的附加规则 |
| CR056-R-102 负例不足 | low | §4 加 N7、N8、P1、P2，N2 含只差空白的副本，N9 写明信息 |
| CR056-R-103 事实不准 | low | §2 改正 `product()` 的说法；§6 写明改动前五个豁免文件；残余中列出 `read_sql.rs` 自身的 `const` 断言 |
| CR056-R-104 读语句并入“消耗写入”表 | low | 规则 1 用单独的表与信息，消耗写入表不变 |
| CR056-R-105 `run_caps` 未计数（既有） | medium | 规则 3，加严，并入本 CR；N10 |
| CR056-R-106 禁词表漏掉的写法与 match 分支上的 `#[cfg(test)]`（既有） | low | §2 写入局限；记入 M4 低项包，另行处理 |

草稿 2 相对草稿 1 只有加严与措辞改正，lead 核对后依 CR-003 D1 批准，不再另开一轮审查（审查收敛规则：没有 critical/high、
每个 medium 都已处理即通过）。S3 的 STEP 0 按第 4 节实施，S3 的两名审查者核对它的前后记录。

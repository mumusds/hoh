# CR-053 · getRun 读取路径的类型化（ADR-044）对现有守卫的改动

ID：CR-053
状态：APPROVED（2026-12-04，CTO 依 CR-003 D1 预授权批准；独立 Review 会话 Pi `01a241c2-503c-71ad-8850-692ef7476743` 判定 PASS、无 critical/high；审查记录 `reports/reviews/M4-CR-053.md`）
批准人：未批准。独立审查判定 PASS、且确认本 CR 不放宽任何检查后，由 lead（CTO）依 CR-003 D1 批准；审查认定某处是放宽或拿不准时，交项目所有者批准（docs/21）
日期：2026-12-04
基线：起草于 `task/M4-dc-cr046-typed` `8c0b78be`（ADR-044 已采纳；HOH-BASELINE-1.1 第 39 版，分支起点 `main` `a16b7251`）。现有检查的测试名、文件与行号都取自 `main` `db2b9acc`（第 40 版），经只读副本 `/home/ai/dev/hoh-wt/m4t06-s3-review` 读取。不改任何受锁文件，不 relock，不登记入锁（先例 CR-020、CR-034、CR-051）。不改 `tests/check-plan.json`、`scripts/product/persistence_scan.py` 的规则和 `clippy.toml`。`scripts/product/persistence-whitelist.json`（不在锁内）由 S3 加一条（§9）。
关联：ADR-044（§0、D6、D7、D9、§8、§13），REQ-013、REQ-014（AC-014-02、AC-014-04），CR-044，CR-046 §8.2 第 2 项，CR-047，DC-CR046e，DCF35-INT-1 与 DCF35-INT1-01，CR-003 D1，docs/21，审查记录 `reports/reviews/M4-DC-CR046-TYPED.md`。

## 背景

ADR-044 于 2026-12-04 采纳。它让 getRun 链上的函数只拿到受限句柄：根持有 `&GetRunTx`，共享读取函数持有 `&dyn Reads`，只能执行封闭枚举 `ReadSql`；CR-044 路由持有 `&dyn RouteReads`，只能执行 `RouteSql`，而且只能经 `GetRunTx::route` 进入。对 TCB 之外的代码，“链上能执行哪些语句”由编译器证明（G1），清单与两个 `ALL` 逐项相等由 G3 证明。

现有守卫是按 `&Connection`、行内字面量和 `StmtId` 的写法写的。ADR-044 的焦点 B 审查在 S3 的树上证明过，不改守卫时，下面几处都会让守卫变红：S1 第一次写 `db.statement(ReadSql::X)`，S1 的 `QueryStats::read_row*`，S3 的 `GetRunTx::drop`，以及把 `BEGIN`/`COMMIT` 移出 `run_projection`（ADR-044 D7，probe2–5）。所以 S1–S5 必须改动现有检查：教它们新写法，把性质搬到别处，改清单的表示方式；S4 还要处理文本守卫的完整性角色。CLAUDE.md 不允许为了让检查变绿而放宽检查，检查本身要改时须经 CR。ADR-044 D9 把这些改动交给本 CR，并要求它在 S1 之前批准。

本 CR 规定以下内容：

1. ADR-044 D7 过渡表第 1、3、4、6、7、8 项点名的每个现有检查，以及第 2、5 项（写明不改的理由）。每项写明：它在 `db2b9acc` 上检查什么；哪一片之后检查什么；它保护的性质移到哪里（G1 类型、G2 TCB 的模板/摘要/准入、G3 清单等于登记、G4 运行期矩阵）；为什么不收窄。
2. D7 没有列出、但 S2b 必然改动的一个现有检查（§3.10），以及核对后不受影响的其他源码检查（§3.11）。
3. 清单表示方式的改变：清单写变体名，运行期测试中保留一份独立的文本快照（ADR-044 DCT-RR2-453，§4）。
4. S4 撤掉什么、保留什么（§5）。
5. 起草中发现 ADR-044 的字面写法会收窄的两处，以及本 CR 改用的不收窄写法（§6）。
6. 写进 docs/19 的 TCB 审查规则（§8）、不变的内容（§9）、证据要求（§10），以及 CR-003 D1 的逐条核对（§11）。

本 CR 只是文档，不改产品代码、测试或检查。各项改动在所述切片的候选中实施，并按 §10 的要求先红后绿。下文对现有代码的判断都是读 `db2b9acc` 的源码得出的，本 CR 没有运行它们；各切片的先红记录给出实际结果。

术语与 ADR-044 相同。G1 是编译器。G2 是 hoh-core 的 TCB 测试，共六部分：第 1 部分是 `read_sql.rs` 的模板，第 2 部分是准入检查，第 3 部分是父文件的声明行，第 4 部分是 `read_handle.rs` 的摘要与形状，第 5 部分是 `REGISTER` 文件的绊线，第 6 部分是 `Reader::run_projection` 的记号表。G3 是 `cr046_typed_lists_are_the_read_registry`，G4 是运行期检查，G5 是处理函数与端口的检查，G6 是另开连接的辅助检查。下文路径没有前缀时，都相对 `crates/hoh-core/src/persistence/`。

## 1. 依据版本：`db2b9acc` 与 ADR 写作基线 `207d4b70` 的差别

ADR-044 D7 是按 S3 冻结副本 `207d4b70` 上的守卫写的。S3 并入 main 时带上了 DCF35 与 T11 的重放，`207d4b70..db2b9acc` 之间守卫文件只有下面这些变化：

- `query_sql/tests/call_chain.rs`：`GET_RUN_READ_FUNCTIONS` 多了 `commands::run_live_attempts`（DCF35-INT-1），现在是 69 项。
- `crates/hoh-app/tests/ui_queries/s3_one_h.rs`：加了 DCF35-INT-1 的测试，trace 也有改动。四张清单的规模是：`INVENTORY` 20 项，`OUTSIDE_INVENTORY` 62 项（多出 `run_live_attempts` 的文本），`BRANCHES` 14 项，`CONDITIONAL_READS` 23 项。
- 产品侧：`commands::run_live_attempts`（`commands.rs:1025`）上了链。`Reader::debug_trace_get_run`（`mod.rs:3228`，DCF35-INT-1）是另一个方法，不在 `Reader::run_projection`（`mod.rs:3214`）的函数体里。

测试名与 ADR 写的相同。ADR 有一处简写需要说明：`db2b9acc` 上 getRun 的处理函数其实是两个函数。`get_run`（`crates/hoh-app/src/host/http.rs:1699`）负责提取器和 trace 作用域，`get_run_answer`（`http.rs:1722`）持有那一次读取；第 7 项的测试把两个函数体合起来检查。ADR-044 D5 和 D7 第 7 项说的“处理函数”就是这两个函数，本 CR 把两个都写出来。

## 2. 改动原则（ADR-044 D7，本 CR 照此执行）

1. 凡是切片原本要靠给文本守卫教新写法才能保住的性质，改由类型保住（`RouteReads`、`RouteSql`、`GetRunTx::route`）。守卫留作第二道检查。
2. 仍然要教的守卫，只按名字或类型接受新写法，不接受笼统的形态。新写法的语义由测试在进程内对两个 `ALL` 求值得出（`ReadSql::sql()`，以及 `REGISTER` 中 `RouteSql::id()` 的文本），不去解析 `read_sql.rs`。
3. 路由由入口 `GetRunTx::route` 的类型定义。守卫按名字认 `&Connection` 与 `&dyn RouteReads` 两种绑定，不用参数类型表（修订 3 的参数类型表从未实施，修订 4 已撤回）。改名、包装不在守卫的声称之内，这时性质由 `RouteReads` 的类型保住：句柄只能执行 `RouteSql`（ADR-044 §13 第 6 条，DCT-F-205）。
4. 每次改动都带负例，负例在改动前和改动后的运行结果都要记录（§10）。
5. **收窄的判据：** 一个改动只要让某个现有检查少拒绝哪怕一种写法，而这种写法的性质又没有移到 G1–G4 中某个失败即拒绝的地方，它就是收窄。本 CR 不采用这样的改动。起草中找到的这类字面写法，以及替代它们的写法，见 §6。

## 3. 逐项对照

### 3.0 总表

| # | 检查（`db2b9acc`） | 今天检查什么 | 哪一片改、改后检查什么 | 性质移到哪里 | 为什么不收窄 |
|---|---|---|---|---|---|
| 1 | `cr046e_get_run_statement_texts_are_listed`（`query_sql/tests/call_chain.rs:1792`），同属它的 `cr046e_amendment2_sql_arguments_and_use_trees`（`:1962`）与 `cr046e_amendment2_the_text_guard_fails_closed_on_every_bypass_form`（`:2069`） | 从 `commands::run_projection` 推出调用链。链上每条 SQL 文本都在三张清单里（`listed_texts` 解析 `s3_one_h.rs`），每条列出的文本都有链上函数执行。带文本的函数集合等于 `GET_RUN_READ_FUNCTIONS`。解析不了的调用或 `use` 即失败（`Reach::wrong`、`unresolved_uses`）。`global_problems`：持久化中没有 `macro_rules!`、`include!`，Rust 隐式调用的 trait 方法不执行 SQL。`sql_outside_persistence`：持久化之外不用 rusqlite | S1 加 `Arg::ReadSql`、`Arg::RouteSql` 两种助手参数。S2 把另三个文本助手改为 `Arg::ReadSql`，`closing::evidence_where` 拆开后移出助手表，锚点落在已转换模块中的变异体重新锚定。S3：`listed_texts()` 改取两个 `ALL` 的文本；删去 `READ_TRANSACTION` 对根的放行；`global_problems` 只豁免 `read_handle.rs` 中 `GetRunTx` 的 `drop`（以及确有需要时的 `route`）。S4 撤掉完整性角色，测试不删（§5） | 文本完整性的证明移到 G1 + G3 + 独立快照；`drop` 中的 `COMMIT` 由 G2 第 4 部分钉住；测试本身留作辅助检查 | S1–S3 每一步都只是把同一条文本从字面量换成在进程内求出的变体文本，比较照旧逐字节进行；被豁免的键在按摘要钉住的文件里；S4 不删任何断言 |
| 2 | `cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list`（`call_chain.rs:1502`）、`cr044_m4t02s3_300_call_chain_guard_refuses_callee_splits`（`:1560`） | 推出的链含规定的文件和函数。`split_in`：根以外的链上函数里没有事务控制、`Connection::open`、`open_reader(`、`reader(`。它不看 `Reach::wrong` 和 `unresolved_uses`，这两样今天只由第 1 项报出 | 测试不改。S4 照旧保留（DCT-RR2-402） | 不移动 | 不改；第 1 项也不删，所以它推出的链仍是失败即拒绝的（§6 N1） |
| 3 | `cr044_all_four_reader_routes_and_transitive_helpers_are_registered`（`query_sql/tests.rs:829`）；共用 `unregistered()` 的 `timeline_input_and_registered_helpers_have_no_inline_query_preparation`（`:421`）、`registered_reader_helpers_have_no_inline_query_preparation`（`:467`）、`cr044_guard_refuses_external_connection_helpers_and_transaction_sql_bypass`（`:891`）、`s5_impl5_701_reviewers_four_canaries_and_normalised_arguments`（`query_sql/tests/completeness.rs:4`）；共用 `ui_projection_tx_violation` 的 `s3_m4t02s3_200_guard_rejects_all_transaction_entry_points_and_case`（`tests.rs:944`） | CR-044 的读取路由只经 `stmt(`、`registered_row*` 执行登记语句。`&Connection` 绑定上只能调 `is_autocommit`、`unchecked_transaction`、`execute_batch`，只能交给 allow list 中的被调者。M4T02S3-100：`ui_projection.rs` 中没有事务控制；`run_projection` 中恰好一对 `BEGIN`…`COMMIT`，依次是 `max_seq(conn)`、`read_in_tx(`。`query_sql.rs` 中只有一处 `prepare_cached` | S1：认 `&dyn RouteReads` 绑定，上面只允许 `registered`、`is_autocommit`；allow list 加 `stats.read_row*`；`db.registered(RouteSql::Name)?` 按 `stmt(` 对待；切片带函数头；路由模块中出现 `ReadSql`、`Reads`、`GetRunTx`、`.statement(` 即失败。S3：M4T02S3-100 按新形状重写 | 路由只执行登记语句：先由 G1 保住，守卫作第二道检查。`BEGIN`/`COMMIT` 的形状移到 G2 第 4 部分。`Reader::run_projection` 的全文另由 G2 第 6 部分钉住 | `&Connection` 的规则不变，新绑定只是多出受检的对象。新接受的写法只能执行 `RouteSql`，它是 `StmtId` 的子集，与今天已经接受的 `stmt(`、`registered_row*` 等价。事务形状的每条子性质都有去处（§3.3 的表） |
| 4 | `s5_impl5_703_every_stmtid_has_a_production_reference`（`completeness.rs:31`） | `REGISTER` 的每个 `StmtId` 都在 `query_sql/` 与测试之外的生产代码中以 `StmtId::X` 出现；`StmtId` 的声明集合等于 `REGISTER` | S1：`query_sql/` 之外的 `RouteSql::X` 也计入，前提是在进程内求值得到 `RouteSql::X.id() == StmtId::X` | 不移动 | `RouteSql::X` 经 `registered` 执行的正是 `StmtId::X`。`read_sql.rs` 在 `query_sql/` 下，不计入，所以没人用的变体照旧使它失败。不教它时它会变红，不会空转通过 |
| 5 | `registered_query_plans_use_declared_identity_and_range_searches`（`tests.rs:7`）、`cr046_rev2_maintenance_sql_bypass_guard`（`:988`）、`cr046_501_live_path_statements_are_registered`（`:1061`）、`s5_impl5_800_recovery_statements_are_registered`（`completeness.rs:154`）、`registered_statements_cache_compilation_and_count_each_execution`（`tests.rs:506`）、`s5_fix3_cached_statement_work_excludes_prior_unmeasured_helpers`（`:528`） | `REGISTER` 的计划与上界；写者的维护路径只用登记语句；登记语句的缓存与计数；`counted.rs` 中没有 `.prepare(` 等子串 | 测试体不改。它们共用的 `unregistered()`、`forbidden_connection_method`、`connection_bindings` 在 S1 按第 3 项改动。S1 把 `CountedStatement::new` 改为接收地址，这是产品改动 | 不移动。`counted.rs` 手里不再有连接，UFCS 写法的缺口由 G1 补上 | 共用助手的改动对这些测试只会多出绑定和禁止记号，`&Connection` 上允许的方法不变（§3.5） |
| 6 | hoh-app `s3_m4t02s3_300_inventory_names_every_registered_ui_read`（`s3_one_h.rs:301`） | `INVENTORY` 每项的 `at` 锚点在源码中唯一，同一文件内按执行顺序排列；每项写明 B-post 写什么，参数个数等于占位符个数。`read_in_tx`、`ui_task_in_counted`、`status_counted` 三个函数体中的每个 `StmtId::` 都在 `INVENTORY` 中 | S1：锚点改到转换后的代码；`RouteSql::X` 与 `StmtId::X` 一样计入；`.registered(`、`read_row` 的实参不是路径 `RouteSql::Name` 即失败。S2：`team_revision`、`evidence_links` 的锚点改到转换后的代码。S3：`Read.stmt` 写变体名，文本取自独立快照，H 的锚点改为 `max_seq(tx)` | 不移动；文本的来源换成快照，G3 证明快照等于产品执行的文本 | 不教它时，函数体里不再有 `StmtId::`，完整性部分会空转通过，教它正是为了避免这一点。教过之后，不认识的写法即失败。快照让登记语句的期望文本也有了独立副本（今天取自产品），所以是加严 |
| 7 | hoh-app `s3_cr046e_get_run_handler_reads_only_through_the_traced_read`（`s3_one_h.rs:1976`，判定函数 `handler_store_access` `:2014`） | `get_run` 与 `get_run_answer` 的函数体合起来恰好有一次 `read(&shared, move \|reader\| reader.run_projection(&wanted))`；没有 `.store`、`reader()`、`readers`、`spawn_blocking`、`Reader::`、`Store::`；`get_run` 恰好调用一次 `get_run_answer(shared, run_id)`；5 个负例分别插进两个函数 | S1–S4 不改。S5：恰好一次的读取移到 `GetRunPort::projection`，用同一张禁止表检查；处理函数一侧保留同一张禁止表，并要求其中没有 `read(`；G5 另钉住 `get_run` 的提取器列表；负例插进三个函数 | 单次读取移到端口（G5 按摘要钉住，加上同一张禁止表）；处理函数拿不到 `Arc<Shared>`，由 G1 保证（端口按值消费、不实现 `Clone`） | 今天拒绝的每种写法，改后照旧被同一张表拒绝。ADR 的字面写法“换成 G5 的提取器列表”会丢掉处理函数一侧对 `Store::` 等写法的检查，本 CR 不这样做（§6 N2） |
| 8 | G4：`s3_m4t02s3_200_every_named_read_keeps_the_fixture_answer_at_h`（`:415`）、`s3_cr046_get_run_stream_has_no_unlisted_statement`（`:1480`）、`s3_dcf35_int1_get_run_holding_proofs_is_one_read_transaction`（`:1901`）、`s3_cr046e_hugging_barriers_show_b_pre_and_none_of_b_post`（`:2964`）、`s3_cr046f_oracle_absent_and_null_are_different_answers`（`:2668`）、`s3_cr046f_oracle_meta_test_over_the_whole_reference_body`（`:2729`）；判定函数 `one_read_transaction`、`transaction_shape`、`whole_stream`、`variant_stream` | 读连接的语句 trace：恰好一个读事务，H 是第一条，事务内只有读；清单中的每条读取按顺序执行；流中每条语句都在清单中，每条列出的语句都执行；矩阵变体；屏障；oracle | S3：清单写变体名，期望文本取自快照。判定逻辑不变；重复项规则按变体改写（§4） | 不移动：值、执行与次数照旧由这里检查。完整性证明交给 G1 + G3 | 语句逐字节不变；比较照旧按原文精确匹配；快照等于产品文本由 G3 证明 |
| 9 | `scripts/dev/cr046_one_h_mutants.py`（开发工具，不是检查） | — | S1–S3 重锚；经 `conn` 执行 SQL 的变异体编译不过，记为由 G1 杀死，移入 `cr046_typed_mutants.py` 的编译错误表 | — | 不是检查；另开连接的变异体继续运行，仍必须变红 |
| 10 | D7 没有列出：`every_read_of_the_module_is_measured`（`activity_projection/tests.rs:186`），以及经 `reads()`（`:120`）使用模块 SQL 常量的 `m4t06s3_105_activity_reads_do_not_grow_with_history`（`:205`）、`m4t06s3_200_the_binding_window_walks_only_its_binding`（`:1013`）、`m4t06s3_203_the_plan_check_refuses_an_unbounded_search_and_an_unnamed_virtual_table`（`:388`）、`m4t06s3_304_the_plan_check_refuses_a_sort_or_automatic_index_under_a_limit`（`:1116`） | 模块生产代码中 `"SELECT `、`"WITH ` 字面量的个数，等于 `reads()` 测量的读取个数；四个模块常量 `BINDING_WINDOW`、`IN_FLIGHT`、`LATEST_ROUND_WAITED`、`LATEST_RUN_WAITING` 的计划与 N/16N 上界；`BINDING_WINDOW` 含 `LIMIT {WINDOW})` | S2b：这四条文本移进 `read_sql.rs`，成为变体；测试改用 `ReadSql::X.sql()`；计数改为模块生产代码中出现的不同 `ReadSql::` 名字的个数，另断言模块里没有 `"SELECT `、`"WITH ` 字面量 | 不移动 | 测量的仍是执行的文本（`sql()` 就是执行的文本）；每个被执行的读取仍然必须被测量；模块里重新出现字面量 SQL 也会失败 |

### 3.1 第 1 项：文本守卫（`call_chain.rs`）

**今天。** `text_guard`（`:1812`）用 `Tree::chain` 从 `commands::run_projection` 推出调用链。推导跟随每个调用和函数值，按条目、`use` 别名、glob 与 re-export 解析名字。对链上每个执行 SQL 的调用和 `SQL_HELPERS`（`:543`）中的助手，它要求 SQL 实参是整句字面量、常量或 `StmtId::X`，并取出文本。它检查以下几条：

- 每条文本都在 `listed_texts()`（`:1743`）里。`listed_texts()` 从 `s3_one_h.rs` 解析出 `OUTSIDE_INVENTORY` 与 `CONDITIONAL_READS` 的字面量，`INVENTORY` 按名字解析（`H_SQL` 等三个常量，其余用 `registered_sql`）。
- 每条列出的文本都有链上函数执行。
- 带文本的函数集合等于 `GET_RUN_READ_FUNCTIONS`（`:1600`，69 项）。
- `Reach::wrong` 与 `unresolved_uses` 为空。这两样记录的是：经表达式值的调用、在持久化中解析不到任何东西的路径、按路径调用的 SQL 方法、不合规的 SQL 实参、解析不到的 `use`。
- 根的 `BEGIN`、`COMMIT` 字面量由 `READ_TRANSACTION`（`:1878`）放行。
- `global_problems`（`:1906`）：持久化中没有 `macro_rules!`、`include!`；在 Rust 隐式调用的 trait 方法（`IMPLICIT`，如 `drop`、`deref`）中没有执行 SQL 的调用。这条对持久化的全部函数成立，不只是链上的函数。
- `sql_outside_persistence`（`:1942`）：hoh-core 中持久化之外的代码不用 rusqlite。

另有两个测试。`cr046e_amendment2_sql_arguments_and_use_trees` 检查解析器的 `use_tree`、`params_form` 与 `sql_argument`。`…_fails_closed_on_every_bypass_form` 用 MS0、MS4、MS6、别名、glob、re-export、导入的常量、`+`、`format!`、变量、函数值、两个 impl 同名的方法、扩展 trait 的默认方法、存起来的闭包这些写法改写源码副本，要求守卫对每一种都报出问题，对未改动的源码不报。

**S1。** 加两种助手参数 `Arg::ReadSql` 与 `Arg::RouteSql`。登记的助手有：

- `read_handle.rs` 的两个准备函数（经 `Reads::statement` 与 `RouteReads::registered` 进入；属主是 `Connection`、`Transaction`，S3 起 `Reads` 加上 `GetRunTx`，`RouteReads` 加上 `RouteTx`）；
- `pages::QueryStats::read_row` 与 `read_row_optional`（`Arg::RouteSql`）。

实参必须是路径 `ReadSql::Name` 或 `RouteSql::Name`。文本在进程内求出：`ReadSql` 用 `sql()`；`RouteSql` 用 `REGISTER` 中 `id()` 的文本，与 `registered_sql` 一样去掉首尾空白。其他写法即失败，与今天对 `StmtId` 的处理相同。

`read_row*` 把自己的参数 `sql: RouteSql` 交给 `db.registered(sql)`，这是助手转发自己的语句参数，沿用今天的规则（`call_chain.rs` 中 “The helper's own statement argument, passed on”）。准备函数自己的 `prepare(sql.sql())` 与 `stmt(conn, sql.id())` 也照此登记为助手自己的实参，与今天 `stmt` 的 `path.sql` 相同。`GET_RUN_READ_FUNCTIONS` 不变：同样的函数执行同样的文本，只是改经助手执行。

新负例：`ReadSql` 或 `RouteSql` 的变量、`ReadSql::ALL[0]`、不在 `ALL` 中的名字。

不收窄的理由：受检的调用点与文本都和今天相同，只是取文本的方式由读字面量改为在进程内求值，求出的正是执行的文本（ADR-044 D2）。

**S2a/S2b。** `trace::rows`、`activity_projection::latest_marks`、`results::ids` 改为 `Arg::ReadSql`。`closing::evidence_where` 按 D6 拆开：共享部分只接收已准备好的语句，不再带文本，所以移出 `SQL_HELPERS`。拆开后持有文本的函数变了，`GET_RUN_READ_FUNCTIONS` 随之调整：链上的 `candidate_evidence` 持有 `ReadSql` 变体，共享的读行函数不持有文本。写者 `closing::evidence` 不在链上，照旧用原来的字面量准备语句。

D7 没有写的一点：`…_fails_closed_on_every_bypass_form` 的锚点有几个落在 S2b 转换的代码里（`COMMANDER` 是 `questions.rs` 中的 `asked_seq(conn, …)`，`MS4_FROM` 是 `team.rs` 中的一条字面量），转换后这些锚点就不存在了，测试会在锚点断言处失败。S2b 在同一片里重新锚定这些变异体：注入的写法和要检出的性质都不变，只把插入点换到转换后的函数里。每个变异体在重锚前后各运行一次，结果都要记录，而且都必须仍被检出。

**S3。**

- 根写 `tx.route(参数, ui_projection::read_in_tx)`。`reach` 跟随作为实参的函数值，所以路由子树仍在推出的链上。`GetRunTx::route` 的函数体只调用它的函数指针参数。如果守卫对这个调用报“解析不了”，S3 把 `route` 列为单键豁免，并加负例：根以变量或闭包把路由交给 `route` 时，守卫失败。
- `global_problems` 只豁免一个或两个键：`read_handle.rs` 中 `impl Drop for GetRunTx` 的 `drop`（它的 `COMMIT` 由 G2 第 4 部分按摘要与形状钉住），以及上面这一处。
- 删去 `READ_TRANSACTION` 对根的放行。根上已经没有 `BEGIN`/`COMMIT`，此后链上任何事务字面量都使它失败。
- `listed_texts()` 改为取两个 `ALL` 的文本，不再解析 `s3_one_h.rs`。G3 必须在同一候选中、并且在这次改动之前变绿。

不收窄的理由：两个豁免的键都在任何字节改动都会让 G2 失败的文件里。`listed_texts()` 的改动前后，“链上文本等于清单中的文本”这一组合性质不变：链上文本等于 `ALL` 的文本（本测试），`ALL` 的名字等于清单的名字，快照文本等于产品文本（G3）。

**S4。** 见 §5。

### 3.2 第 2 项：调用链推导与 `split_in`

测试不改，S4 也保留（ADR-044 D7 第 2 项，DCT-RR2-402）。它只是辅助检查，不再是完整性论证的一部分；`split_in` 照旧静态检查链上的 `open_reader(`、`reader(`、`Connection::open` 与事务控制，C46-10 局限 1 的静态覆盖不变。

起草中核对到一点：`cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list` 只取 `tree.chain(&start)` 的键，不看 `Reach::wrong` 与 `unresolved_uses`（`call_chain.rs:1506`）。也就是说，链上出现推导解析不了的写法时，今天是第 1 项失败，第 2 项本身并不失败。ADR-044 D7 第 2 项写的“链上出现它解析不了的写法而失败时，按今天的规则处理”，实际依赖第 1 项。所以第 1 项不能在 S4 删掉，见 §6 N1。

### 3.3 第 3 项：CR-044 路由的连接 allow list 与 M4T02S3-100

**今天。** `unregistered()`（`tests.rs:341`）由三部分组成：

- `forbidden_connection_method`（`:215`）：`&Connection` 绑定（参数与 `let` 别名，`connection_bindings` `:191`）上只能调 `is_autocommit`、`unchecked_transaction`、`execute_batch`。
- `connection_escapes`（`:256`）：连接只能交给 allow list 中的被调者（`stmt`、`stats.registered_row*`、`status_counted` 等）或本地函数。
- 对 `execute_batch`、`query_row`、`prepare` 等的记号规则。

它被用在 7 个模块的生产代码上（`input_page`、`timeline`、`evidence_page`、`ui_task`、`ui_projection`、`pages`、`ui/baseline`），以及 `ui.rs` 中按名字切出的 `status`、`status_counted`、`tail_hidden_counted` 与几个单函数助手。

`ui_projection_tx_violation`（`:730`）检查 M4T02S3-100。`cr044_all_four_…` 还断言 `query_sql.rs` 只有一处 `.prepare_cached(`、含 `conn.prepare_cached(&path.sql)`、没有 `.prepare(`，并断言 `pages.rs` 含 `id: super::query_sql::StmtId`。

**S1（DCT-RR2-450、DCT-RR2-451、DCT-RR3-501、DCT-F-205）。** 链上的路由（`ui_projection` 的 6 个函数、`ui_task` 的 2 个、`ui::status_counted`）改为接收 `&dyn RouteReads`。“路由只执行登记的、有上界的语句”先由类型保住：Plain 变体与裸 `StmtId` 都进不了路由，路由的 `db` 也交不给要 `&dyn Reads` 的函数。S3 起，路由只能经 `GetRunTx::route` 进入，参数要求 `'static`。守卫作为第二道检查，按下面的方式教，失败即拒绝：

1. `connection_bindings()` 认两种绑定：`&Connection`（照旧）和 `&dyn RouteReads`（按这个类型名），它们 `let` 出来的别名同样算绑定。其他参数类型照旧当作数据。
2. 允许的方法按绑定的种类分开：`&Connection` 照旧是 `is_autocommit`、`unchecked_transaction`、`execute_batch`；`&dyn RouteReads` 只有 `registered`、`is_autocommit`。`&Connection` 绑定上的 `registered(`、`statement(` 照旧被拒绝，因为它们不在这张表里。
3. 被调者 allow list 不变，只加 `stats.read_row`、`stats.read_row_optional`。
4. `db.registered(RouteSql::Name)?` 按 `stmt(…)` 对待（无论是先绑定成语句，还是直接链式调用）；`stats.read_row*(db, RouteSql::Name, …)` 按 `registered_row*` 对待。实参必须是路径 `RouteSql::Name`，否则失败。唯一的例外是 `pages.rs` 中 `QueryStats::read_row` 与 `read_row_optional` 的函数体：它们把自己的参数 `sql: RouteSql` 交给 `db.registered(sql)`，这两处按名字和位置逐项列出。类型为 `RouteSql` 的参数只允许出现在这两个函数中。
5. 交给 `unregistered()` 的 `ui.rs` 片段与单函数助手从 `fn` 关键字切起，带上函数头（`tests.rs:433-444`、`:492-502`、`:869-880` 今天是从函数名之后切的，切掉了 `fn` 与函数名）。
6. 这些模块的生产代码中出现记号 `ReadSql`、`Reads`、`GetRunTx` 或 `.statement(` 即失败。这条按记号工作，改名能绕过；改名不在它的声称之内，那时性质由 `RouteReads` 的类型保住，句柄只能执行 `RouteSql`（ADR-044 §13 第 6 条）。

新负例（喂给判定函数的源码文本，在产品中它们大多已是编译错误）：

- 路由把 `db` 交给 `super::commands::max_seq(db)`、交给本地之外的函数、交给闭包；
- `stats.read_row(db, ReadSql::H, …)`；
- 路由模块中的 `.statement(`；
- `RouteSql::ALL[0]`；
- `QueryStats::read_row*` 之外接收 `RouteSql` 参数的函数；
- `&Connection` 绑定上的 `registered(`、`statement(`；
- 不带函数头的切片配上同一组负例（应当仍然报出，以证明切法改对了）。

不收窄的理由：

- 今天每个被检查的绑定，改后照旧被检查，允许的方法也不变。新认的绑定只是多出受检的对象。
- 新接受的两种写法只能执行 `RouteSql`。`RouteSql` 是 `REGISTER` 的子集，每条都有 CR-044 的计划测试与上界，所以与今天已经接受的 `stmt(conn, StmtId::X)`、`registered_row*` 等价。今天 `stmt(` 的实参不检查写法（由类型 `StmtId` 保证），改后 `registered` 的实参还要求是路径，这一点比今天严。
- `ui.rs` 的切片带上函数头后覆盖的文本更多。它唯一的副作用是：片段自己的函数名进入 `connection_escapes` 的“本地函数”集合，于是一次自递归调用会被放行；而被调的正是这个片段本身，它的函数体已经在受检范围里。
- 修订 2 的原型证明过，把路由中的变体换成 Plain 的 H，三个守卫都会变红（ADR-044 §11）。

**S3：重写 M4T02S3-100（`ui_projection_tx_violation`，以及它在 `cr044_guard_refuses_…`、`s3_m4t02s3_200_…` 中的负例）。** 今天的每条子性质改后的去处如下：

| 今天（`ui_projection_tx_violation`） | S3 之后 |
|---|---|
| `ui_projection.rs` 中没有 `execute_batch`、`unchecked_transaction`、`.transaction(`、`BEGIN`、`COMMIT`、`ROLLBACK`，也没有事务字面量 | 不变 |
| `run_projection` 中经 `.execute`、`.execute_batch`、`.prepare` 执行的事务 SQL 恰好是 `BEGIN` 然后 `COMMIT`（不分大小写） | `run_projection` 中没有任何事务控制（同一张禁止表，字面量不分大小写）。`BEGIN`/`COMMIT` 只出现在 `read_handle.rs`：G2 第 4 部分要求 `"BEGIN"` 只出现一次且在 `GetRunTx::begin` 中，`"COMMIT"` 只出现一次且在 `impl Drop for GetRunTx` 中，`execute_batch` 恰好这两处，没有 `execute`、`transaction`、`unchecked_transaction`、`savepoint`，另有整个文件的摘要 |
| 恰好两个 `execute_batch(` | `run_projection` 中 0 个；`read_handle.rs` 中恰好两个（G2 第 4 部分） |
| 没有 `ROLLBACK`、`unchecked_transaction`、`.transaction(` | `run_projection`：同一张禁止表。`read_handle.rs`：G2 第 4 部分。链上 TCB 之外的代码：G1（只能执行两个 `ALL` 的变体），加上准入检查拒绝事务控制文本（G2 第 2 部分） |
| `BEGIN` < `max_seq(conn)` < `super::ui_projection::read_in_tx(` < `COMMIT` | `run_projection` 中 `max_seq(tx)` 在 `tx.route(` 之前，且这个 `tx.route(` 的函数值实参是 `ui_projection::read_in_tx`。`Reader::run_projection` 中依次恰好各一次 `GetRunTx::begin(`、`commands::run_projection(&tx`、`tx.finish()`（本项），全文另由 G2 第 6 部分的记号表钉住。`COMMIT` 在 `Drop` 中，而 `run_projection` 只拿到 `&GetRunTx`，借用的生命周期覆盖它的调用（G1） |
| `BEGIN`…`COMMIT` 之间没有嵌套或拆开的事务控制 | 同上一行，加上 `Reader::run_projection` 中 `&self.conn` 恰好出现两处：`GetRunTx::begin(&self.conn, run_id)`，以及 `#[cfg(debug_assertions)]` 下 CR-047 trace 的 `self.trace.record(&self.conn as *const Connection as usize, run_id)`（只是地址，DCT-RR2-403） |
| — | 新加：`run_projection` 的参数含 `&GetRunTx<'_>`，不含 `Connection` 或 `Transaction` |

负例按新形状重写：

- 在 `run_projection` 中插入 `COMMIT`/`BEGIN`（任意大小写，经 `execute`、`execute_batch` 或 `prepare`）；
- 把 `tx.route(…, ui_projection::read_in_tx)` 放到 `max_seq` 之前；
- 在 `Reader::run_projection` 中第二次 `begin`，或在 `run_projection` 之前 `finish`；
- `&self.conn` 出现第三处。

运行期的 `transaction_shape` 不变（第 8 项）。

不收窄的理由：上表每一行今天拒绝的写法，改后都由失败即拒绝的检查拒绝。改动只是把文本位置从 `run_projection` 换到 `read_handle.rs` 与 `Reader::run_projection`，并且多了摘要与记号表。

`cr044_all_four_…` 对 `query_sql.rs` 与 `pages.rs` 的断言在各片都不变。`text()` 与两个调试读取函数不准备语句；`pages.rs` 保留供 CR-044 分页使用的 `registered_row*`。

S2、S4、S5：不改。

### 3.4 第 4 项：`s5_impl5_703`

S1 起，`query_sql/` 之外的生产代码中的 `RouteSql::X` 也计入，前提是在进程内求值得到 `RouteSql::X.id() == StmtId::X`（D2 的同名规则）。保留的性质是：每条登记语句都有生产代码使用。`read_sql.rs` 在 `query_sql/` 下不计入，所以 `ALL` 中出现不算使用。修订 2 的原型核对过（那时写作 `ReadSql::X`）：S1 草图上 `UiRunSpec` 只剩一处变体引用，教过的测试为绿；路由改用 H 后为红（ADR-044 §11）。

### 3.5 第 5 项：计划、维护路径与语句缓存

测试体在各片都不改，`REGISTER` 不改，写者模块不转换，`RouteSql` 变体照旧经 `query_sql::stmt` 准备。

`cr046_rev2_maintenance_sql_bypass_guard` 经 `assert_cr046_maintenance_registered` 调用 `unregistered(ui/baseline.rs)`；`cr046_501_live_path_raw_sql` 调用 `forbidden_connection_method`。这两个共用助手在 S1 按 §3.3 改动，对这两个测试的影响只有：多认一种绑定（写者代码中没有这种绑定），多一组禁止记号；`&Connection` 上允许的方法不变。所以它们拒绝的写法只多不少。

`assert_cr046_maintenance_registered` 对 `counted.rs` 的子串检查（`tests.rs:973-985`）照旧保留。它拦不住 UFCS 写法（ATK4），这个缺口由 S1 的产品改动 `CountedStatement::new(inner, connection: usize, id)` 补上：`counted.rs` 手里没有连接了（G1）。

### 3.6 第 6 项：`INVENTORY` 的锚点与完整性

- **S1**：锚点改到转换后的代码（DCT-R-209）。完整性部分把 `RouteSql::X` 与 `StmtId::X` 一样计入（D2：两者同名）。三个函数体中 `.registered(` 或 `read_row` 的实参不是路径 `RouteSql::Name` 时即失败。不教它的话，函数体里不再有 `StmtId::`，这部分会空转通过，那是一处静默放宽，所以必须教。
- **S2**：`team_revision`、`evidence_links` 的锚点改到转换后的代码。
- **S3**：`Read.stmt` 改写变体名（`max_seq` 改为 `H`，`team::view inline SQL` 改为 `TeamRevision`，`snapshot::evidence_links inline SQL` 改为 `EvidenceLinks`，登记语句的名字不变）。`inventory_sql()` 的文本取自 §4 的快照，不取自产品。H 在 `run_projection` 中的锚点改为 `max_seq(tx)`。

新负例：

- 三个函数体之一加一个 `RouteSql::X`，而它不在 `INVENTORY` 中：报出；
- 实参写成变量：报出；
- 锚点不唯一：报出；
- 锚点顺序颠倒：报出。

不收窄的理由：唯一性、顺序、参数个数与完整性四条性质都留在原处；文本来源由产品改为独立副本，只会加严。

### 3.7 第 7 项：处理函数只经被 trace 的那一次读取

**今天。** `handler_store_access`（`s3_one_h.rs:2014`）对 `get_run` 与 `get_run_answer` 合起来的函数体检查三条：

- `read(&shared` 恰好一次，而且就是 `read(&shared, move |reader| reader.run_projection(&wanted))`；
- 没有 `.store`、`reader()`、`readers`、`spawn_blocking`、`Reader::`、`Store::`；
- `get_run` 中恰好一次 `get_run_answer(shared, run_id)`。

5 个负例分别插进两个函数。

**S1–S4。** 不改。

**S5（D5、G5）。** 处理函数改为 `State(port): State<GetRunPort>` 加路径，那次读取移进 `get_run_port.rs` 的 `GetRunPort::projection`。检查改为三部分：

1. `GetRunPort::projection` 的函数体：恰好一次 `read(&self.shared, move |r| r.run_projection(..))`，并用同一张禁止表（`.store`、`reader()`、`readers`、`spawn_blocking`、`Reader::`、`Store::`）检查，确认没有别的存储访问。这个文件另由 G5 按摘要与形状钉住（不实现 `Clone`、`Copy`，字段不是 `pub`，`fn` 集合等于 {`from_ref`, `projection`}，`projection` 按值接收 `self`）。
2. 处理函数一侧，也就是 `get_run`、`get_run_answer`（若 S5 后仍存在）以及 S5 新写的、由 `get_run` 调用的任何函数：照旧用同一张禁止表，另要求其中没有 `read(`。`get_run` 调用 `get_run_answer` 的那一行改为新的实参形式，照旧要求恰好一次。
3. G5：`get_run` 的提取器列表，即它的签名文本；hoh-app `host/mod.rs` 中恰好一行 `mod get_run_port;`。

负例移到对应的地方：5 个禁止写法各插进 `get_run`、`get_run_answer` 和 `GetRunPort::projection` 一次；G5 的负例见 ADR-044 §8 S5（加一个 `State<Arc<Shared>>` 提取器、给 `GetRunPort` 加 `Clone`、加一个方法、把 `projection` 改为接收 `&self`、改名或删掉 `mod get_run_port;` 那一行）。

不收窄的理由：今天在处理函数中被拒绝的 6 种写法，改后在处理函数中照旧被拒绝，在端口中也被拒绝。另外，类型使处理函数拿不到 `Arc<Shared>`：第二次 `projection` 是 E0382，`port.clone()` 是 E0599。ADR-044 D7 第 7 项的字面写法是“处理函数那一侧换成 G5 的提取器列表”，本 CR 不采用，理由见 §6 N2。

### 3.8 第 8 项：G4 运行期测试

语句不变，所以各片都是绿的。S3 起：

- 清单写变体名，期望文本取自 §4 的快照；
- `one_read_transaction`、`transaction_shape`、`whole_stream`、`variant_stream` 的判定逻辑不变：恰好一个读事务、H 是第一条、事务内只有读、清单中的每条读取按顺序执行、流中每条语句都已命名或列出、每条列出的都执行、每个矩阵变体的条件读取都执行；
- `whole_stream` 的重复项规则按 §4 改写；
- `one_read_transaction` 按 `debug_registered_sql(read.stmt).is_some()` 选出登记语句、核对它们在本连接上准备的写法不变。为了让这一判断不会把某个 `ReadSql` 变体误认成登记语句，G2 第 1 部分另断言：`ReadSql` 的名字不与任何 `StmtId` 同名。这是新加的一条，只加严。

ADR-041 C46-10 的贴身屏障、oracle 与它的元测试、8 个命名屏障、逐项读取自检都不改。

### 3.9 第 9 项：`cr046_one_h_mutants.py`（开发工具）

它不是检查，列在这里只为完整。每个改动了它所拼接代码的切片，都要把锚点与注入代码重新锚定：S1 是 `max_seq`、`ui_projection`、`ui_task`、`status_counted`、`pages`；S2 是 `team`、`snapshot`；S3 是 `run_projection`。经 `conn` 执行 SQL 的变异体（DCa-M1、DCa-key-after、NEW-H-gap 的 `conn.execute_batch("COMMIT; BEGIN")` 等）在函数改为持有句柄之后编译不过，记为由 G1 杀死，并移入 `cr046_typed_mutants.py` 的编译错误表。另开连接的变异体（X01–X18 等）继续运行，路径经 `db.project_root()` 取得，仍必须变红。S1–S3 的每个候选都要运行这个脚本。

### 3.10 D7 没有列出、S2b 必须改的现有检查：`activity_projection/tests.rs`

**今天。** `activity_projection.rs` 的四条读取写成模块常量（`BINDING_WINDOW` `:36`、`IN_FLIGHT` `:39`、`LATEST_ROUND_WAITED` `:42`、`LATEST_RUN_WAITING` `:45`）。测试经 `reads()`（`tests.rs:120`）按名字取用这些常量，用来测计划、N/16N 上界与窗口语义（`m4t06s3_105_…`、`m4t06s3_200_the_binding_window_walks_only_its_binding`、`m4t06s3_203_…`、`m4t06s3_304_…`）。`every_read_of_the_module_is_measured`（`:186`）断言：模块生产代码中 `"SELECT ` 与 `"WITH ` 字面量的个数等于 `reads()` 测量的个数，并断言 `BINDING_WINDOW` 含 `LIMIT {WINDOW})`。

**S2b。** 这个模块在 S2b 转换（含 `latest_marks`）。按 D2 的模板，每条文本都是 `read_sql.rs` 某个分支中的字面量，不能写成常量名，所以四个常量的文本会移进 `read_sql.rs`。测试随之改为：

- `reads()` 用 `ReadSql::<名字>.sql()` 取文本（D2：`sql()` 就是执行的文本）；
- `every_read_of_the_module_is_measured` 改为比较两样东西：模块生产代码中出现的不同 `ReadSql::` 名字的集合，与 `reads()` 测量的名字集合，二者必须相等；另断言模块生产代码中没有 `"SELECT `、`"WITH ` 字面量；
- `LIMIT {WINDOW})` 的断言改到窗口变体的 `sql()` 上；
- 计划测试的负例不变。

不收窄的理由：测量的文本与执行的文本是同一个值，比今天更直接（今天是同一个常量的两次引用）；“模块中每条读取都被测量”这条性质仍成立，模块中重新出现字面量 SQL 时也会失败。

### 3.11 核对后不受影响的其他源码检查

`db2b9acc` 上还有一些检查读取 S1–S5 会改到的源码。逐个核对的结论如下。

| 检查 | 它看什么 | 为什么不受影响 |
|---|---|---|
| hoh-app `test_023_01_dc_budget_call_sites_use_one_view`（`tests/m3t10_fixes/budget_sites.rs:304`） | 除列出的文件外，持久化源码中不出现 `limit_value`、`used_value`、`reserved_value`、`select*frombudgets` | 链上读 budgets 的文本只有 `retry::run_cost` 的 `SELECT price_known FROM budgets …`（`retry.rs:1216`），移进 `read_sql.rs` 后不命中这些词 |
| hoh-core `every_need_decision_is_written_here_and_read_only_where_listed`（`need/tests.rs:314`） | 字面量 `"need_decision"` 与单词 `NeedDecision` 只在列出的文件中出现，次数固定 | 链上的 SQL 只在更长的字面量中含 `'need_decision'`，不命中。约束：S2 给变体取名时，名字不能以 `NeedDecision` 结尾，否则会命中 `read_sql.rs`。检查本身不改 |
| hoh-app `verification.rs:3229`（`INTOacceptance_results(` 的写者） | 写者的位置 | `ReadSql` 只收读语句（准入检查），写者不转换 |
| hoh-core `every_commit_of_the_writer_is_its_commit_function`（`results/tests.rs:449`） | `.commit()` 的出现位置 | `read_handle.rs` 用 `execute_batch("COMMIT")`，不用 `.commit()` |
| hoh-app `host/begun.rs` 的 spawn 扫描（`mod scan`） | host 进程的每个 spawn 都经 `begun` 或在 `ALLOWED` 中 | `get_run_port.rs` 调用已有的 `read()`，自己不 spawn；新文件会被自动扫描 |
| hoh-app `only_the_no_op_fault_hooks_are_in_product_code`（`tests/host.rs`） | 故障钩子的实现 | 不涉及 |
| hoh-core `snapshot/tests.rs` 的 `binding_plan`（`ROWLESS_BINDING_SQL`） | 这条常量的计划 | 它只在 `snapshot::historical_specs` 中使用，不在链上（不在 `GET_RUN_READ_FUNCTIONS` 中），不转换 |
| `tests/bundle/test_tools.py` 的 `PersistenceScan`（CR-047 等） | 扫描规则 | 规则不改；`get_run_trace.rs` 不改（`prepared` 本来就接收地址） |

## 4. 清单表示方式的改变（ADR-044 D6，S3）

**清单写变体名。** S3 起，清单改为下面的写法：

- `INVENTORY` 的 `Read.stmt` 写变体名，例如 `H`、`TeamRevision`、`EvidenceLinks`（`ReadSql`），`Watermark`、`UiRunSpec`（`RouteSql`）。其余字段（`key`、`file`、`at`、`rows`、`input`、`params`、`post`）不变，同一个变体照旧可以按执行顺序出现多次。
- `OUTSIDE_INVENTORY` 由（函数, 文本）改为（函数, 变体）。一个变体可以按执行它的函数各列一次。
- `CONDITIONAL_READS` 由（函数, 矩阵变体, 文本）改为（函数, 矩阵变体, 登记变体）。
- `BRANCHES` 不变，仍是（函数与条件, 矩阵变体）。其中的 `file:line` 只是说明文字；`db2b9acc` 上读 `BRANCHES` 的只有 `s3_one_h.rs:1849`，它只读第三个字段。行号移动的切片把它们当文档更新。

**独立的文本快照（DCT-RR2-453）。** `s3_one_h.rs`（或它旁边的文件）中保留一张快照表，写的是变体名到期望文本，文本照抄在测试文件里。快照中的文本是语句 trace 报告的形式：`RouteSql` 取 `REGISTER` 文本去掉首尾空白后的样子（rusqlite 的语句缓存这样准备，与今天 `inventory_sql()` 对 `debug_registered_sql` 的处理相同）。快照覆盖两个 `ALL` 的全部名字。今天的 `H_SQL`、`TEAM_REVISION_SQL`、`EVIDENCE_LINKS_SQL` 三个常量并入快照。`inventory_sql()`、`whole_stream`、`variant_stream`、矩阵与屏障测试中的期望文本都取自快照，不取自产品。

**G3 的断言（新测试，失败即拒绝）：**

- 清单里的每个名字都在两个 `ALL` 之一中，并且能解析出文本；
- 两个 `ALL` 的每个变体都在某张清单中；
- 一个变体要么在 `INVENTORY` 中，要么只在 `OUTSIDE_INVENTORY`、`CONDITIONAL_READS` 二者之一中；
- 快照的名字集合等于两个 `ALL` 的名字集合；
- 每个名字的快照文本等于 `debug_get_run_sql(name)`。

G3 先写纯函数和它的 8 个负例，每个负例必须恰好报出自己那条问题，然后才改清单（DCT-R-202）。

**`whole_stream` 的重复项规则。** 今天要求 `OUTSIDE_INVENTORY` 中同一文本只出现一次（`s3_one_h.rs:1113`），所以同一文本在多个函数中执行时，函数一栏写成“A or B or C”。S3 起改为：同一个（函数, 变体）不得出现两次。“每条列出的语句都执行”这条检查今天与改后都是按文本判断的，所以这样改不改变它能检出什么。

**为什么不收窄。** 今天 `OUTSIDE_INVENTORY`、`CONDITIONAL_READS` 的文本与三个行内常量是测试文件里的副本，`INVENTORY` 中登记语句的文本却取自产品（`debug_registered_sql`）。改后全部取自快照这一份副本，再由 G3 证明它等于产品执行的文本。改动 `read_sql.rs` 或 `REGISTER` 中的一条文本而不改快照，G3 就失败，所以检查的独立性不低于今天。G3 新加的互斥规则是今天没有的（DCT-RR2-452 在 `207d4b70` 上测得跨清单重叠为 0 条）。运行期矩阵继续检查值、执行与次数，只是不再承担完整性的证明。

## 5. S4：撤掉什么，保留什么

ADR-044 的 Q2（lead 已裁定取默认）是：S4 撤掉文本守卫的完整性角色，由 G1 与 G3 以失败即拒绝的方式证明同一性质。本 CR 把 Q2 落实为下面的写法（§6 N1 给出理由，以及按 ADR 字面写法会收窄什么）：

**撤掉的是角色，不是检查。**

- S4 起，ADR-041 中“getRun 链上执行的语句都已列出”的证明改写为：对 TCB 之外的代码，由 G1 加 G3 证明（ADR-044 §0）。M1–M9 由类型关闭；R1、R6 与无界递归 CTE 是写明的残余。
- 文本守卫（第 1 项的三个测试）不再是这一证明的一部分，改为辅助检查保留，与第 2 项并列，测试不删。它们共用同一个解析器（DCT-RR2-402 已为第 2 项保留它）。S3 起 `listed_texts()` 取两个 `ALL` 的文本，不再与 `s3_one_h.rs` 的清单耦合，所以 S4 不需要再改它。
- S4 更新这些测试的文档注释：它们是辅助检查，完整性由 G1 加 G3 证明。断言不改。
- ADR-041 C46-10 局限 1 照此更新为“静态覆盖不变，另加 G6”；局限 3（经句柄的读取取自另一快照）由 G1 关闭；局限 5 与 M4T06S3-401 的措辞按 ADR-044 §8 S4 更新。

**维护方式。** 链上出现解析器不认识的写法而失败时，按今天的规则处理：要么改写法，要么扩展解析器并补负例。这项维护成本本来就有，因为第 2 项要用同一个解析器；`GET_RUN_READ_FUNCTIONS` 也照今天的方式维护。

## 6. ADR-044 字面写法会收窄的地方，与本 CR 的写法

### N1 · S4 照 ADR 字面撤掉第 1 项（D7 第 1 项 S4、§8 S4）

ADR 的字面写法是：撤掉 `text_guard`、`GET_RUN_READ_FUNCTIONS`、`listed_texts` 与 `cr046e_amendment2_*`，只把 `sql_outside_persistence` 和 `global_problems` 中 `macro_rules!`、`include!` 两条留作小测试。照这样做，下面六样检查会消失，而 G1–G4 中没有哪一个能以失败即拒绝的方式接替它们：

1. **第 2 项变成失败即放行。** 推导的失败报告（`Reach::wrong`、`unresolved_uses`）只由第 1 项断言（§3.2）。撤掉第 1 项以后，链上一个经表达式值调用的函数、一个解析不到的 `use`，都会被第 2 项悄悄略过，`split_in` 不再检查那个函数里的 `open_reader(`、`reader(`。G6 的全局规则只管 `Connection::open*` 的调用点，不管 `open_reader(`、`Store::reader`。所以 C46-10 局限 1 的静态覆盖会收窄。这与 ADR-044 D7 第 2 项“静态覆盖不变”和 lead 对 DCT-RR2-402 的处置都不一致。
2. **第 2 项的解析器失去回归测试。** `cr046e_amendment2_sql_arguments_and_use_trees`（`use_tree`、`params_form`、`sql_argument`）与 `…_fails_closed_on_every_bypass_form` 的别名、glob、re-export、函数值、同名方法、扩展 trait、存起来的闭包这些变异体，是今天仅有的检查推导能否跟随这些写法的测试。第 2 项保留了这个推导，测试却被删掉。
3. **隐式 trait 方法规则。** `global_problems` 的第三条（`IMPLICIT` 中的 trait 方法不执行 SQL）作用于持久化的全部函数，写者也包括在内，不只是链上的函数。字面写法只留 `macro_rules!`、`include!` 两条，这一条就没了。
4. **函数级的登记。** `GET_RUN_READ_FUNCTIONS` 等于带文本的链上函数集合。今天，链上一个新函数即使执行的是一条已列出的语句，也会被静态报出。G1、G3 只看语句，不看由哪个函数执行；G4 只在夹具到达的状态中看到它。
5. **“每条列出的语句都有链上函数执行”的静态检查。** 今天这是静态的（`text_guard` 的最后一条；S3 起比较的是 `ALL` 的文本）。撤掉以后，一个变体在 `ALL` 中、链上却没有函数用它，只剩 G4 在运行期按变体检查，或者靠 `none:` 理由的审查。`ALL` 中的出现也算构造，所以 rustc 的 `dead_code` 不会报。
6. **TCB 中不按摘要钉住的链上函数。** `query_sql::stmt` 在链上，持有连接（TCB），G1 管不到它。今天，它的函数体里若无意多了一条字面量 SQL（例如 `conn.query_row("SELECT …")`），第 1 项会报“不在任何清单里”。G2 第 5 部分只检查 `REGISTER` 文件没有按构建分叉、`RouteSql` 文本是完整字面量；第 3 项只检查 `query_sql.rs` 中的 `prepare_cached` 与 `.prepare(`；这两样都不检查 `stmt` 里有没有别的执行。ADR-044 §0 要求 TCB 的绊线拦住无意的改动，撤掉第 1 项就在这里留下一个缺口。G4 只在 `stmt` 中多出的那条语句被执行到时才看得见。

**本 CR 的写法（甲，本稿采用）：** 按 §5，S4 撤掉完整性角色，第 1 项的测试作为辅助检查保留。上面六项因此都不收窄，本 CR 可以由 lead 依 CR-003 D1 批准。代价是解析器与 `GET_RUN_READ_FUNCTIONS` 的维护照今天的方式继续。解析器本来就因第 2 项而保留；`GET_RUN_READ_FUNCTIONS` 只在链上函数开始或不再执行 SQL 时改动。

**另一种写法（乙，ADR 字面）：** S4 照 D7 第 1 项的字面撤掉。这对上面六项是放宽，不满足 CR-003 D1 第 3 条，须由项目所有者批准。乙的一个中间形态是：保留第 1、2、3 项（把 `Reach::wrong`、`unresolved_uses` 的断言并入第 2 项，保留解析器测试与隐式 trait 方法规则），给 `query_sql::stmt` 加一张 G2 记号表补上第 6 项，只撤第 4、5 项。即使这样，第 4、5 项仍是放宽，同样须由项目所有者批准。

建议采用甲。若 lead 坚持 Q2 的字面撤除，本 CR 中 S4 的这一部分就交项目所有者决定；S1–S3 不依赖这个决定，可以照常进行。

### N2 · S5 中“处理函数那一侧换成 G5 的提取器列表”（D7 第 7 项 S5）

今天，`handler_store_access` 在处理函数（`get_run`、`get_run_answer`）中拒绝 `Store::`、`reader()`、`spawn_blocking`、`Reader::`、`.store`、`readers`。S5 之后，处理函数没有 `Arc<Shared>`，所以 `.store`、`readers`、第二次 `read(&shared` 由类型关住。但处理函数仍可以自己推出路径，调用 `Store::open`（ADR-044 D5“类型不给的保证”第三条，归 R1），也可以 `spawn_blocking` 一个这样的读取。如果处理函数一侧只剩 G5 的提取器列表，这些写法就不再被静态拒绝，这是放宽。

本 CR 的写法：处理函数一侧保留同一张禁止表，另要求其中没有 `read(`；G5 是在它之外另加的（§3.7）。这样就不收窄。R1 仍是写明的残余：禁止表与今天一样，是文本检查。

### 其他（不是收窄，是 D7 漏写或需要说明的地方）

- `activity_projection/tests.rs` 的计数与常量测试，S2b 必须改（§3.10）。
- `…_fails_closed_on_every_bypass_form` 中落在 S2b 转换代码里的锚点要重新锚定（§3.1 S2）。
- G2 第 1 部分加一条：`ReadSql` 的名字不与任何 `StmtId` 同名（§3.8）。
- `whole_stream` 的重复项规则改为按（函数, 变体）判断（§4）。

## 7. 新增的测试（不替代、不改动上面任何一项）

以下测试都是 ADR-044 规定的新测试，只会多拒绝写法：

- G2 的六个部分（S1 写第 1–5 部分，S3 写第 6 部分与第 4 部分的事务和入口断言）；
- G3（S3）；
- G5（S5）；
- G6（S3）：全局文本规则规定，持久化生产代码中只有四处可以调用 `Connection::open*`，在 `db2b9acc` 上是 `mod.rs:1147` 的 `open_reader`、`mod.rs:1282` 的写者打开、`selftest.rs:487` 的 `selftest::steps`、`selftest.rs:613` 的 `selftest::probe_main`；另有调试构建的运行期断言：本线程上有存活的 `GetRunTx` 时，`open_reader`、写者的打开或 `selftest::steps` 打开连接就 panic。

G2 第 2 部分的准入检查替代的是修订 3 设计中的登记规则，那条规则还没有实施，所以它不替代任何现有检查。它对今天的产品不拒绝任何文本：ADR-044 §11 中，S3 上的 99 条文本全部被准入；S1 要在 `db2b9acc` 上对 `commands::run_live_attempts` 的文本再核对一次（§13 第 4 条）。

G6 的运行期断言可能与现有测试冲突：某个屏障闭包若在 getRun 的线程上调用 `open_reader`、写者的打开或 `selftest::steps`，就会触发它。`db2b9acc` 上读到的屏障闭包都经测试自己打开的连接（rusqlite `Connection::open` 或 python `sqlite3`）写入，没有经过这三处。S3 的先红必须完整运行 G4，确认没有冲突；若有冲突，按 ADR-044 D7 的 G6 停下来上报，不改屏障测试的断言。

## 8. TCB 的审查规则（写进 docs/19，ADR-044 D9 第 5 条）

批准本 CR 时，lead 在 `docs/19-ai-development.md` 的“审查收敛”一节第二条之后加入下面这一条（docs/19 不在锁内）：

> - getRun 读取路径的可信基（ADR-044 §0）：一个 diff 只要改动下列文件或项，或改动下列模块声明（包括它的属性、包住它的项和它周围的注释），就要两名互补的审查者：`crates/hoh-core/src/persistence/read_handle.rs`、`persistence/query_sql/read_sql.rs`、`persistence/query_sql.rs`、`persistence/query_sql/identities.rs`、`persistence/query_sql/readers.rs`、`persistence/mod.rs` 中的 `Reader::run_projection`、`crates/hoh-app/src/host/get_run_port.rs`；声明是 `persistence/mod.rs` 中的 `mod read_handle;` 与 `mod query_sql;`、`query_sql.rs` 中的 `pub(super) mod read_sql;`、`mod identities;`、`mod readers;`、hoh-app `host/mod.rs` 中的 `mod get_run_port;`，以及从 crate 根到这些声明的路径。`Cargo.lock` 中 `rusqlite` 或 `libsqlite3-sys` 的版本变化也按这条处理，审查时复核 G2 的 opcode 允许表（ADR-044 §13 第 3 条）。唯一的例外是只改 `read_sql.rs` 槽位的 diff：槽位里没有代码，文法由模板固定，每条文本由准入检查判定，并由 G3 与快照核对，所以按所在切片的规则审查；槽位之外多一个记号，模板就失败，这个 diff 就成了 TCB 的 diff（ADR-044 §0，DCT-RR3-554）。lead 分派审查时按 diff 涉及的路径、项与声明判定，并在审查任务书中写明这一条。

## 9. 不变的内容

- **受锁文件**：`contracts/`（requirements、openapi、`contracts/sql/` 的迁移、各 schema）、release-policy、`contracts/baseline-lock.json` 都不改，本 CR 不 relock。`main` `db2b9acc` 的锁有 31 个文件，本分支有 30 个，其中都没有 `docs/cr/`、`docs/19`、`scripts/product/`、`clippy.toml` 或 Rust 源码。
- **检查计划**：`tests/check-plan.json` 不改。检查按整个测试套件运行，新测试自动纳入，改过的测试保持原名或在同一模块中。
- **扫描与 lint**：`persistence_scan.py` 的规则不改，`clippy.toml` 不改。AC-062-05 的边界不变：句柄在持久化之内，hoh-app 已禁止该 lint，也不碰 rusqlite。`read_sql.rs` 不定义宏（M2T01R-49）。`#[allow(private_bounds)]` 不是扫描限制的 lint。rusqlite 不加新特性。
- **白名单的一处改动**：S3 新增的 `scripts/dev/cr046_typed_mutants.py` 会在注入的代码里写到 rusqlite 与 SQL 文本，`persistence_scan.py` 第 6 条会以 `unlisted-file` 拒绝它，所以 S3 在同一个提交中给它加一条 `scripts/product/persistence-whitelist.json`，理由写明：它是开发工具，只改导出的副本，不改候选，产品代码与检查都不运行它。先例是 `c7aa5712`（`M4-T02: CR-046 fix6 CR046I-400 commit the one-H mutation probes, Codex's r3 counterexamples included, as a development script (REQ-010, REQ-064)`），它在同一提交中加了 `scripts/dev/cr046_one_h_mutants.py` 与它的白名单条目。白名单不在锁内，这一条不需要 CR 或 relock，也不移动 AC-062-05 的边界。按 ADR-044 Q6，这个脚本不进 pre-pr。
- **AC 与语义**：任何 AC 的文字与语义都不变。CR-044 的 `REGISTER`、上界、EXPLAIN、N/16N 不变；CR-046 的 one-H 性质、清单含义与 rebuilding 行为不变；CR-047 的 trace 观察器不变。getRun 执行的语句与事务逐字节、逐边界相同（ADR-044 §4）。
- **不改的检查**：第 2 项与第 5 项的测试体、`REGISTER` 的计划测试、运行期矩阵（G4）的判定逻辑。
- **CONTRACT**：架构与交互决定都不变。

## 10. 证据要求（每片都在冻结候选上取证）

1. **先红后绿。** 每项检查改动都先写负例，并在改动前和改动后各运行一次，记录现有守卫与新负例的结果：哪些负例在改动前已被拒绝，哪些在改动后才被拒绝，以及现有的负例在改动后仍被拒绝。原始记录放在自测目录，切片报告引用它们。
2. **S1**：第 1、3、4、6 项的 S1 部分；第 3 项的路由外传负例与不带函数头的切片负例；G2 第 1–5 部分的负例（ADR-044 §8 S1 的清单与 §13 的进入条件）。
3. **S2a/S2b**：第 1 项的助手改动与变异体重锚（§3.1）；第 6 项的锚点；§3.10 的测试改动；旧字面量与新变体文本的逐字节对照，含 `closing::evidence_where` 拆开前后写者执行的文本与准备方式（ADR-044 §13 第 5 条：脚本名、旧/新提交、逐函数输出日志）。
4. **S3**：G3 的 8 个负例先写，每个只报出自己那条问题，然后才改清单；M4T02S3-100 的新形状负例先写；G2 第 6 部分的负例先写；在 S3 的树上运行第 1、2 项，核对 `tx.route(` 的函数值实参仍是推出的链上的一条边（ADR-044 D7 第 2 项）；红灯脚本 `cr046_typed_mutants.py` 与它的白名单条目在同一提交。
5. **S4**：第 1 项的三个测试在 S4 前后都是绿的，断言没有改动（§5）。ADR-041 的更新附在同一候选中。
6. **S5**：§3.7 的三部分检查与负例；G5 的负例。
7. **每个候选**：core 与 app 全量测试、`cr046_one_h_mutants.py` 重锚后每个变异体得到期望结果、`bash scripts/dev/pre-pr.sh` 走完（含特权故障矩阵），各步记录退出码。
8. **审查**：S1、S3、S5 改动 TCB 与检查，各要两名互补的审查者；S2a/S2b 按“只改 `read_sql.rs` 槽位”的例外各一名，但审查任务书要列出本 CR 规定在 S2 中改动的检查（§3.1 的变异体重锚、§3.10），审查者核对它们的前后记录；S4 一名。每个审查者的任务书都写明本 CR 与 §8 的规则。

## 11. CR-003 D1 逐条核对

| 条件 | 结论 | 证据 |
|---|---|---|
| 1. 只把 outline 细化为 detailed，或修正规格之间的不一致、补齐缺失的字段与原因码 | 满足。本 CR 把已采纳的 ADR-044 落实为对现有检查的逐项规定，修正的是现有守卫所接受的写法与 ADR-044 产品形态之间的不一致；它没有新需求，也没有新 AC | 本 CR 的提交只新增 `docs/cr/CR-053-typed-read-guards.md` 这一个文件，不改其他文件（可用 `git show --stat` 核对） |
| 2. 不删除任何需求或 AC，不把 required 改为 degradable，不缩小 release_targets | 满足 | `contracts/requirements.json`、`contracts/release-policy.json` 不改；`python3 tools/baseline.py verify` 通过（§12） |
| 3. 不放宽任何门禁阈值、检查或证据规则（加严可以） | 本稿按甲（§5、§6 N1）与 N2 的写法满足：§3 的每一项都写明了今天被拒绝的写法改后由哪个失败即拒绝的检查拒绝；新测试只会多拒绝；证据要求比今天多（前后两次记录、逐字节对照）。**若采用 §6 N1 的乙或它的中间形态，本条不满足，须交项目所有者。** 本条由独立审查逐项判定，审查认定某处是放宽或拿不准时，同样交项目所有者 | §3 的总表与各小节、§6 |
| 4. 不改变 CONTRACT 中的架构与交互决定 | 满足。CONTRACT 第 2 条（Rust 模块化单体、SQLite 等）不变；持久化边界 AC-062-05、HTTP/CLI/TUI 的交互、getRun 的应答与执行的语句都不变 | ADR-044 §4、D9；本 CR §9 |

结论：采用甲与 N2 时，本 CR 满足 CR-003 D1 的四个条件，独立审查判定 PASS 后可以由 lead 批准。不论哪种情况，lead 都不预先下这个结论，以独立审查为准（ADR-044 D9）。

## 12. 验证（本草稿）

自测，不是验收。

- `bash scripts/check.sh --bundle`：起草前在 `8c0b78be` 上运行，退出码 0（1087 个测试，OK，skipped=3）；本 CR 写完后、提交前再运行一次，退出码记在起草报告里（不入库）。
- 本 CR 不改受锁文件，不 relock，所以基线校验的结果不受本 CR 影响。`tools/baseline.py` 与 `release_gate.check_records` 只校验已登记入锁的 CR，未登记的 CR 文件不在校验范围内（`docs/cr/` 中已有 CR-008、CR-010、CR-015、CR-016、CR-018、CR-019、CR-020、CR-034、CR-051 未登记入锁）。
- 未运行：`cargo` 的任何检查。本 CR 只是文档，§3 对现有代码的判断都来自读 `db2b9acc` 的源码，由各切片的先红记录核实。

## 13. 批准后的步骤

1. 状态改为 `APPROVED`，批准人写为“CTO 依 CR-003 D1 预授权（独立 Review 会话 <session_id>）”；若交项目所有者，就写所有者的批准。审查记录写进 `reports/reviews/` 的单独文件。
2. 按 §8 修改 `docs/19-ai-development.md`。
3. 在 ADR-044 中注明：D7 第 1 项 S4 与 §8 S4 中关于撤掉测试的文字，以本 CR §5 为准；D7 第 7 项 S5 以本 CR §3.7 为准。
4. 是否把本 CR 登记入锁由 lead 决定。默认不登记，与 CR-051 相同。代价（CR051-105）是批准后对本文件的改动没有基线锁的机械检测，所以此后的改动另写 CR，或记入审查记录。

## 14. 审查与批准

已审查并批准（见文首状态）。审查的 7 个低项 CR053-R-100..106 作为实施条件，见 §15。原审查说明：审查范围是本 CR 全文、ADR-044 的 D6、D7、D9、§8、§13，以及 `db2b9acc` 上 §3 列出的测试与判定函数。通过条件：没有 critical/high；逐条对照 CR-003 D1 第 3 条，判定每一项是否收窄。

## 15. 实施条件（批准时由 lead 加入，来自审查低项 CR053-R-100..106）

1. **`route` 的豁免（R-100）。** S3 在红灯记录中写明 `GetRunTx::route` 的调用是否真需要第 1 项的豁免；需要时只豁免这一个键（`read_handle`、`route`、`GetRunTx`）和承载它的那一个函数，写明在哪个判定函数里。
2. **第 2 项自足（R-101）。** S4 让 `cr044_m4t02s3_300_*` 自己断言 `Reach::wrong` 与 `unresolved_uses` 为空，或在两处测试的文档注释中写明第 2 项的失败即拒绝依赖第 1 项；默认前者。
3. **`variant_stream` 的查找失败（R-102）。** S3 把 `inventory_sql` 改为取自快照时，`variant_stream` 与 `whole_stream`、`one_read_transaction` 一样传播查找失败。
4. **记号规则按完整标识符（R-103）。** S1 第 3 项第 6 条的记号规则按完整标识符匹配（`RouteReads` 不是 `Reads`），并有一个正例证明正确的代码不变红。
5. **绑定识别（R-104）。** S1 写明 `let mut s = X.registered(RouteSql::Name)?` 只在 X 是已识别的 `&dyn RouteReads` 绑定时算语句绑定；`let r: &dyn RouteReads = conn;` 这类带类型标注的别名作为 S1 的负例。
6. **白名单条目（R-105）。** `scripts/dev/cr046_typed_mutants.py` 的白名单条目是按名字新接受的一个文件，带理由，不改变任何现有文件的扫描结论；记入审查记录。
7. **S2b 的审查（R-106）。** S2b 改动现有检查（变异体重锚、§3.10 的测试），由两名互补的审查者审查；S2a 照 §10.8 一名，但审查任务书逐项列出本 CR 规定在 S2 中改动的检查及其前后记录。

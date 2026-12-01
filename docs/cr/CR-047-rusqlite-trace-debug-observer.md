# CR-047 · 持久化边界扫描：rusqlite 的 trace 特性只供 debug 专用的 getRun 观察器使用

ID：CR-047
状态：APPROVED
批准人：project owner，2026-12-01 批准（选项 A）
日期：2026-12-01
基线：不改任何受锁文件的内容。relock 到基线第 37 版，只登记本 CR。改动 `crates/hoh-core/Cargo.toml`、`clippy.toml`、`scripts/product/persistence_scan.py`、`crates/hoh-core/src/clippy_canary.rs`、`tests/bundle/test_tools.py` 和 `docs/22-tooling.md`，这些文件都不在锁内。`tests/check-plan.json` 不改，`Cargo.lock` 不变。

## 背景

CR-046 实现审查第 2 轮（候选 `8fc460e2`）的 CR046I-300 是 high。fix3 用来证明“getRun 的每个命名读取都在 H 的同一读事务里执行”的记录是采样点：一处在语句准备时取样，另一处在原始 H 读取之后、由相邻调用取样。两个采样点之间连接执行了什么，记录都看不见。Codex 给出两个反例，one-H 测试都是 8/8 PASS：

- 在 TaskRework 准备之后、执行之前插入 `COMMIT; BEGIN`；
- `max_seq(H) → COMMIT; BEGIN → max_seq → from_h`。

CR046I-100 之后又是 CR046I-300，同一类问题连续出现两次。CTO 因此写了设计修正 DC-CR046c，后又修订为 DC-CR046d：不再取样，改为观察读连接在整个 getRun 中实际执行的语句流。具体做法是 debug 构建里用 rusqlite 0.41.0 的 `Connection::trace_v2`（`SQLITE_TRACE_STMT`），在打开读连接时装一次。trace 只记录语句文本，只在测试观察某个 Run 的 getRun 期间记录。

fix4 在 DC-CR046c 第 1 项停下。`trace_v2` 属于 rusqlite 的 `trace` 特性，而 AC-062-05 的持久化边界扫描（`scripts/product/persistence_scan.py`，计划检查 `static`）拒绝已知集合 `KNOWN_RUSQLITE_FEATURES` 以外的 rusqlite 特性，命中原文是 `rusqlite-feature: features ['trace'] may add write APIs: extend clippy.toml and this scan`（`.hoh-dev/self-tests/m4t02/cr046f4-blocker-scan-trace-feature.log`）。扩展这个集合要走 CR，CR-044 加 `blob` 就是先例。扫描的放行项以前都由所有者决定（CR-034、CR-045），所以这一项先报所有者。所有者于 2026-12-01 选择选项 A：把 `trace` 加入已知集合，同时满足下面三条：clippy.toml 禁用相关函数；只留一个 debug 专用的观察器调用点，配源码守卫与负向测试；release 构建不含它。

`trace` 特性给 rusqlite 0.41.0 增加的内容，按已安装源码（`src/lib.rs` 第 149–150 行 `#[cfg(feature = "trace")] pub mod trace;`，以及 `src/trace.rs`）逐项列出：

- `trace::config_log`：`unsafe fn`，设置进程级的 SQLite 错误日志回调；
- `trace::log`：向这个错误日志写一条消息；
- `TraceEventCodes`、`TraceEvent`；
- `StmtRef`：只有 `sql`、`expanded_sql`、`get_status`；
- `ConnRef`：只有 `is_autocommit`、`db_filename`；
- `Connection::trace_v2(&mut self, mask, Option<F>)`：登记或清除语句回调。

这些都不打开数据库，不执行 SQL，也不单步执行语句。rusqlite 的 Cargo.toml 写的是 `trace = []`，不引入依赖，`Cargo.lock` 不变。

## 决定

只做下面这些，扫描的其他规则一律不放宽。

1. `crates/hoh-core/Cargo.toml` 的 rusqlite 特性改为 `["bundled", "blob", "trace"]`。
2. `scripts/product/persistence_scan.py` 的 `KNOWN_RUSQLITE_FEATURES` 加入 `trace`。
3. `clippy.toml` 的 `disallowed-methods` 加三条：
   - `rusqlite::Connection::trace_v2`；
   - `rusqlite::trace::log`；
   - `rusqlite::trace::config_log`。

   三条都进入扫描的 `REQUIRED`，所以 clippy.toml 少一条就是 `clippy-config` 命中。金丝雀 `crates/hoh-core/src/clippy_canary.rs` 调用 `trace_v2` 和 `trace::log`，并进入 `CANARY_REQUIRED`：static.sh 要求 clippy 在金丝雀里逐个拒绝它们。`config_log` 是 `unsafe fn`，整个 crate 有 `#![forbid(unsafe_code)]`，编译器拒绝对它的任何调用。它仍列在 clippy.toml 里，由 static.sh 检查这一条能否解析；金丝雀不调用它，否则会因为 unsafe 而另报错误。
4. 唯一调用点是 `crates/hoh-core/src/persistence/get_run_trace.rs`（扫描常量 `TRACE_OBSERVER`），即 debug 专用的 getRun 语句观察器。扫描对它的规则如下，任何一条不满足都是 `trace-boundary` 命中：
   - 文件开头的 inner 属性恰好依次是 `#![cfg(debug_assertions)]` 和 `#![deny(clippy::disallowed_methods)]`。第一条保证 release 构建根本不编译这个模块。第二条在模块内重新打开 Persistence 模块级 `#![allow(clippy::disallowed_methods)]` 放行掉的 lint，于是 clippy 按类型信息拒绝模块里任何打开数据库、执行 SQL、单步执行语句或改变事务的调用，别名、泛型、闭包里的调用也一样。
   - 除这条 deny 外，带 `clippy::disallowed_methods`（或包含它的组：`clippy::style`、`clippy::all`、`warnings`）的属性恰好一个，而且是 `#[allow(clippy::disallowed_methods)]`，挂在包含 `.trace_v2(` 调用的那条语句上。这就是“唯一一处显式放行”。
   - 文件里恰好一个 `trace_v2` 标识符。
   - `use` 声明只能是 `std::…`、`rusqlite::{Connection, Error}` 和 `rusqlite::trace::{TraceEvent, TraceEventCodes}`。除这两条 rusqlite 导入外，文件里不再出现 `rusqlite`。`super` 与 `crate` 只能出现在 `pub(..)` 可见性里，所以观察器触及不到 crate 里的任何东西（Reader、Store、语句工厂、`sqlite_error`）。文件里不得出现 `mod`、`extern`、`unsafe`。
   - 导入之外，`Connection` 只出现一次，是唯一的 `&mut Connection` 参数。在它的函数体里，这个参数名只出现一次，而且紧跟 `.trace_v2(`，落在被放行的那条语句里。连接的别名、对连接调用 pragma 或其他任何方法、第二个连接参数，都是命中。
5. 观察器以外，成员目录下的每个 `.rs` 文件都适用下面的规则，测试代码不豁免（inline `#[cfg(test)]` 模块与 tests/ 目录都算）。去掉注释和字面量后出现下列任何一项都是 `trace-boundary` 命中：
   - 标识符 `trace_v2`、`config_log`、`TraceEvent`、`TraceEventCodes`、`StmtRef`、`ConnRef`、`SQLITE_TRACE_*`；
   - 路径 `rusqlite::trace`；
   - `trace::log`；
   - 同时含 `rusqlite` 与 `trace` 的 `use`；
   - 从某个 `trace` 模块导入 `log` 或 `config_log` 的 `use`（`trace::{log as …}`）；
   - 改名的 rusqlite（`rusqlite as`）。

   金丝雀是唯一例外，它的调用必须被 clippy 拒绝。Persistence 自己的 `trace` 模块（`trace::tasks_page`、`super::trace::export`）和只是含有这个词的名字（`get_run_trace`）不受影响。
6. `docs/22-tooling.md` 与 `scripts/product/persistence_scan.py` 的模块文档（新增第 8 条）写明上述规则与界限。

观察器本身在 M4-T02 的 CR-046 fix5 里实现，不属于本 CR 的提交。观察器在打开读连接时装一次 trace，只在测试观察某个 Run 时记录该 getRun 的语句文本；one-H 测试按 DC-CR046d 第 2 条断言这一次 getRun 的完整语句流。本 CR 只规定这个 API 能出现在哪里、以什么形式出现。

## 保持 AC-062-05 意图的规则

- Persistence 以外的规则不变：每个 target 根和 hoh-core 的其余模块都 `forbid(clippy::disallowed_methods)`，clippy 按类型信息拒绝三条新条目，无论值是怎么得到的。持久化以外拿不到任何 trace 能力。
- Persistence 以内：模块级 allow 不变，但 trace API 被扫描限定在一个文件里。这个文件对 SQLite 唯一的能力，是传入的那一个 `&mut Connection`，并且只用来登记一次回调。回调只收到 `TraceEvent`，`StmtRef`/`ConnRef` 都是只读访问器。所以观察器不发 SQL，也拿不到另一个连接。这一点由两层保证：clippy 的 deny 按类型拒绝执行 SQL 的方法；扫描拒绝对连接的任何其他使用。审查第 2 轮的 CR046I-301 是“观察器能发 SQL，守卫只认五个字面方法名”，本规则就是为它写的白名单。
- release 构建：模块带 `#![cfg(debug_assertions)]`，release 中不存在。任何未加 cfg 的引用都会让 release 编译失败，static.sh 对 release profile 也跑 clippy，`cargo build --release` 也会失败。所以产品二进制里没有观察器。M4-T02 的自测另外用 release LLVM IR 核对没有观察器符号。
- 写 API：`trace` 特性不增加任何写数据库的 API，`SQL_WRITE`、append-only 等其余规则都不变。

## 负向测试

都在 `tests/bundle/test_tools.py`（`PersistenceScan`），由 `bash scripts/check.sh --bundle` 运行。

- `test_cr047_trace_api_is_confined_to_the_debug_only_observer`：
  - 合格的观察器（带 `trace` 特性）不命中。
  - 下列观察器变体都是 `trace-boundary` 命中：
    - release cfg（`#![cfg(not(debug_assertions))]`）、没有 cfg、恒真 cfg；
    - 缺少 deny；
    - 多一个 `#![allow(clippy::all)]`、第二个 allow、allow 挂错语句；
    - 观察器内第二个 `trace_v2` 调用点（另一个函数、移除回调的调用）；
    - 对连接调用 pragma，或经别名调用 pragma（CR046I-301 的两个金丝雀）；
    - 别名连接调用 `trace_v2`、对连接调用其他方法、第二个连接参数；
    - `super::` 路径与 `use super::…`、`use rusqlite::ffi`、`rusqlite::trace::log` 调用、`mod`。
  - 观察器外的命中：
    - persistence 里第二个 `trace_v2` 调用点，含 inline `#[cfg(test)]` 模块里的；
    - hoh-app 的 src/ 和 tests/ 里的 `trace_v2`；
    - `trace::log` 的五种写法：全路径、`use rusqlite::trace::log`、`use rusqlite::{Connection, trace}`、glob 导入后的 `trace::log`、`use trace::{log as …}`；
    - `config_log`；
    - `use rusqlite as r`；
    - 别的成员里出现 `TraceEvent`。
  - 不命中的情形：Persistence 自己的 `trace` 模块、`get_run_trace` 名字、注释和字面量里的这些词、金丝雀。
- `test_cr047_trace_functions_are_required_in_clippy_toml_and_the_canary`：
  - `trace` 在已知集合里；
  - clippy.toml 缺三条中的任何一条都是 `clippy-config` 命中；
  - `CANARY_REQUIRED` 含 `trace_v2` 和 `trace::log`、不含 `config_log`，金丝雀源码调用了前两者。
- 既有的 `test_new_rusqlite_features_need_the_boundary_extended` 保留：其他未知特性（如 `backup`）仍是 `rusqlite-feature` 命中。

## 已知界限

下面这些都是蓄意绕过，与其他源码规则一样不在扫描能判定的范围内（docs/21：检查防的是无意漂移，不防有人故意改写；由审查负责）：

- 在 Cargo.toml 里给 rusqlite 依赖改名；
- 在 persistence 内用多层改名导入拼出 trace 模块的路径。

Persistence 以外，clippy 按类型解析每一次调用，不受这两种写法影响。

## 影响

- 不删除、不放宽任何需求、AC 或门禁阈值。required/degradable 不变，CONTRACT 的架构与交互决定不变。`tests/check-plan.json` 与 `static` 的 argv 不变，受锁文件的内容不变。
- 产品边界没有放宽：持久化以外依旧不能打开数据库或执行 SQL。持久化以内，新 API 被收窄到一个 debug 专用文件。
- 本 CR 扩展了门禁的已知特性集合，按 CR-034、CR-045 的先例由所有者批准。批准提交的步骤：
  1. 状态 APPROVED、批准人与日期；
  2. 不改受锁文件，所以不需要 `gen_spec_views`；
  3. `python3 tools/baseline.py relock --cr docs/cr/CR-047-rusqlite-trace-debug-observer.md`，基线第 37 版；
  4. `bash scripts/check.sh --bundle` 后提交。

## 验证

自测，不是验收。日志都在 `.hoh-dev/self-tests/m4t02/`。

- 红：在 `8fc460e2` 的导出（`git archive`）上放入新的 `tests/bundle/test_tools.py`，两项新测试都失败，退出码 1（`cr046f5-cr047-red-scan-tests.log`）。合格观察器带 `trace` 特性时，命中 `Cargo.lock rusqlite-feature`；`'trace' not found in KNOWN_RUSQLITE_FEATURES`。这与 fix4 记录的阻塞一致。
- 绿：在本提交的工作树上，两项新测试加既有的 `test_new_rusqlite_features_need_the_boundary_extended` 都通过，退出码 0（`cr046f5-cr047-green-scan-tests.log`）。每个负向变体的命中原因逐条打印在 `cr046f5-cr047-negative-reasons.log`，都是为它所写的那条规则命中，不是顺带命中。
- 金丝雀：`CLIPPY_CONF_DIR=$PWD cargo clippy -p hoh-core --lib --locked -- -D warnings --cfg hoh_clippy_canary` 按预期失败（退出码 101），`canary_verdict` 给出 63/63 被拒、问题为空（`cr046f5-cr047-canary.log`）。
- 真实树 `python3 scripts/product/persistence_scan.py`：加特性和 clippy 条目之前，三条 `clippy-config` 命中（规则生效）；之后 PASS，扫描 489 个文件，命中为空。`Cargo.lock` 无改动。
- 本提交的 `bash scripts/check.sh --bundle` 退出码记在 `cr046f5-cr047-bundle.log`。写本 CR 时它还没有运行，本文不宣称它已通过。

## 批准

项目所有者于 2026-12-01 选择选项 A，CTO 记录在 DC-CR046d 第 3 条：
- `trace` 加入 `KNOWN_RUSQLITE_FEATURES`；
- clippy.toml 禁用规则；
- 唯一的 debug 专用观察器调用点，配源码守卫和负向测试；
- release 构建不含它；
- 写成一份小的 refinement CR，即 CR-047。

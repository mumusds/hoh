# CR-059 · 静态扫描与证据解析的精度：只收紧

ID：CR-059
状态：DRAFT（只收紧，不放宽任何门禁，不改受锁文件）
批准人：待定（lead 在独立审查之后依 CR-003 D1 批准）
日期：2026-12-09
基线：起草于 `task/M4-low6`，分支起点 `main` `908d812b`。不改受锁文件，不改 `tests/check-plan.json`，不 relock，不登记入锁（先例 CR-057）。

## 问题

M4 low 包 6 的 P-A9 与 P-A8b 中，有八项改动 static 检查的规则（`scripts/product/persistence_scan.py`、`scripts/product/machine_path_scan.py`）或 per-test 证据的解析（`scripts/product/test_results.py`）。每一项都已在本分支上复现：

- CR046I-502：清单与 cargo 配置里的 profile 规则只拒绝 `dev`/`release` 以外的 profile 和 `panic`。`[profile.release] debug-assertions = true` 不是命中，于是 `cfg(debug_assertions)` 背后的调试接缝（例如 CR-047 的 getRun 语句观察器 `get_run_trace.rs`）会进入 release 构建。`[profile.dev] debug-assertions = false` 也不是命中，于是 static 的两次 clippy 都编译不到 `cfg(debug_assertions)` 的代码。
- CR045-103：`crates/hoh-app/tests/` 里的 cfg 属性先把整段原文的空白全部去掉，再与两条精确文本比较，字符串字面量内部的空白也一起去掉了。`#[cfg(feature = "tui - acceptance")]` 和 `#[cfg(feature = " tui-acceptance")]` 因此被放行，而它们条件里的特性名并不存在。
- CR045-105：`split_rust` 判断引号前是否紧跟标识符时用 `isalnum`，其余标识符函数用的是 XID。组合附加符号（XID_Continue，但不是 alnum）后面的 `r"…"` 会被读成 raw 字符串。2021 及以后的版本在编译时拒绝这种前缀，所以对能编译的源码没有影响（预存在，不可达）。
- SCANGIT-101：非 git 目录树的遍历在每一层都剪掉名为 `.git` 的目录。`x/.git/y` 里即使有 `import sqlite3`，`unlisted-file` 检查也看不到它，这与“其余情况下读取每个文件”的定义不符。
- M4T03S5-954：每个连接都开启 QPSG（`mod.rs` 的 `SQLITE_DBCONFIG_ENABLE_QPSG`）。它在 CR-044 中的前提是：产品 SQL 里没有右操作数为绑定参数的 `LIKE`/`GLOB`，也没有 `IN` 后直接跟绑定参数。只有这样，开不开 QPSG，计划都一样。这个前提目前没有任何检查守住。
- M4L3-205：机器路径扫描只认 `/home/<user>`，不认 `/var/home/<user>`（Fedora Silverblue 一类系统）和 `/Users/<user>`（macOS）。
- M4L3-203：`results()` 把日志里每一行“结果形状”的文本都当作结果，失败用例的捕获输出也算在内。失败 check 的 per-test 证据因此可能多出伪造的 PASS 行（在本分支上复现：失败用例打印嵌套运行的输出，得到 `TEST-003-01`、`TEST-004-01` 的 PASS 行）。check 本身仍然失败。
- M4L3-204：`--check-stdout` 在失败日志上会报出假的“泄漏”：捕获输出里嵌套的 `test result:` 行把块提前关闭，之后的捕获行都被报成泄漏；测试二进制崩溃（abort）时，未关闭的块也被报成泄漏。检查脚本只在退出码为 0 之后才运行它，所以检查结论不受影响，但诊断文字有误导。

## 决定

每条规则都写出改动前后的行为，以及仍然通过的负例。

1. **profile 的 `debug-assertions`（CR046I-502，`persistence_scan.py` 检查 3 与 6）。** 改动前：`profile.dev` 与 `profile.release` 只拒绝 `panic`。改动后：在 Cargo 清单（根与成员）和适用的 cargo 配置里，`profile.dev`、`profile.release` 中出现键 `debug-assertions` 即为命中，取值无论 `true` 还是 `false`；这两个 profile 的 `package.<spec>`（含 `"*"`）和 `build-override` 子表里出现该键，同样命中。命中文本分别为 `profile.<p>.debug-assertions`、`profile.<p>.package.<spec>.debug-assertions`、`profile.<p>.build-override.debug-assertions`，清单里的 kind 为 `profile`，配置里的 kind 为 `cargo-config`。两个 profile 都保持 cargo 的默认值：dev 开启，release 关闭。负例：`[profile.release] opt-level = 3`、`lto = true` 与 `[profile.dev] opt-level = 1` 都不是命中。
2. **cfg 属性的空白只在字面量外去掉（CR045-103，检查 3）。** 改动前：整段属性原文去掉全部空白后与 `#[cfg(feature="tui-acceptance")]`、`#![cfg(feature="tui-acceptance")]` 比较。改动后：只去掉字符串字面量之外的空白，字面量按源码原文（含引号）保留，再做同样的比较。`"tui - acceptance"`、`" tui-acceptance"`、`"tui-acceptance "` 以及字面量里含换行的写法都成为 `tui-acceptance-cfg` 命中。负例：`#[cfg( feature = "tui-acceptance" )]`，以及在 `#`、`[`、`cfg`、`(`、`=` 之间换行或缩进的写法，仍然放行。
3. **`split_rust` 的“前面是标识符”按 XID 判断（CR045-105）。** 改动前：`text[i-1].isalnum() or text[i-1] == '_'`。改动后：与 `identifier_before`、`identifier_tokens` 一样按 `('a' + c).isidentifier()` 判断。组合附加符号后的 `r"…"`、`b"…"`、`c"…"` 读作“标识符加普通字符串”，这是 2015/2018 版本的读法（2021 及以后的版本在编译时拒绝）。能编译的源码，扫描结论不变。负例：空格、`(`、`=`、`,` 之后的 `r"…"`、`r#"…"#` 仍读作 raw 字符串。
4. **非 git 目录树不再剪掉嵌套的 `.git`（SCANGIT-101，检查 6）。** 改动前：`os.walk` 在每一层剪掉名为 `.git` 的目录。改动后：不再剪枝。进入这个分支的条件是根目录下没有 `.git`，所以根之下名为 `.git` 的目录都是普通目录，其中的文件照常读取，提及 SQLite 而未列入白名单即为 `unlisted-file` 命中。负例：git 工作树仍由 `git ls-files` 决定候选文件，不受影响；非 git 树中不提 SQLite 的嵌套 `.git` 文件不是命中。
5. **绑定参数的 `LIKE`/`GLOB`/`IN`（M4T03S5-954，新检查，kind `bound-pattern`）。** 改动前：不检查。改动后：Persistence 模块（`crates/hoh-core/src/persistence/` 下的每个 `.rs` 文件，测试代码也在内）的每个字符串字面量及 `concat!` 拼接段中，下列形状都是命中（不分大小写）：`LIKE` 或 `GLOB`（含 `NOT LIKE`、`NOT GLOB`）运算符，其右操作数以绑定参数开头（`?`、`?NNN`、`:name`、`@name`、`$name`，前面可以有左括号）；函数写法 `like(…)`、`glob(…)`，其第一个参数（即模式）以绑定参数开头；`IN` 后面直接跟绑定参数。依据是本仓库锁定的 SQLite 3.54.1（libsqlite3-sys 0.39.1）源码：`isLikeOrGlob` 在模式为变量时调用 `sqlite3VdbeReprepareOnBind`，QPSG 关闭时，绑定的值就会改变计划。负例：`LIKE 'stalled/%'`、`NOT GLOB '*[^0-9]*'`、`IN (?1,?2)`、`IN ('A','B')`、`IN (SELECT value FROM json_each(?6))` 都不是命中。真实树上的命中数为 0。
6. **机器路径前缀 `/var/home/<user>` 与 `/Users/<user>`（M4L3-205，`machine_path_scan.py`）。** 改动前：第一种形状只匹配 `/home/<user>`。改动后：同一形状也匹配 `/var/home/<user>` 与 `/Users/<user>`，用户名组和允许列表的 `allowed_users` 照旧适用。内置金丝雀加上这两种形状，任何一个漏检，扫描即失败。负例：只有前缀而没有用户名的 `/Users/`、`/var/home/`（例如 `compat/fixtures.rs` 的前缀列表）不是命中；`/usr/local/x` 不是命中。真实树上唯一的新匹配是 `compat/tests.rs` 中的 `/Users/x/repo`，允许列表已按用户 `x` 收录该文件。原有测试 `test_a_home_word_that_is_no_path_is_not_a_finding` 的 `other_dir` 负例 `${HOH_X:-/var/home/x}` 按本条成为命中：该负例改用 `/srv/home/x`，仍然测“裸 home 分支只认目录本身”；原输入改为 M4L3-205 测试的正例。
7. **失败报告区不产出结果行（M4L3-203，`test_results.py` 的 `results()`）。** 改动前：任何一行匹配 `test <name> ... ok|FAILED|ignored` 的文本都会产出一条结果。改动后：一个块在出现 FAILED 结果行之后遇到 `failures:` 行，即进入失败报告区。此后的结果形状行都不产出结果，直到该块自己的总结行为止，即第一条 passed/failed/ignored 计数与该块已取结果行计数相等的 `test result:` 行。捕获输出里嵌套的总结行计数不同，不会结束报告区。负例：`failures:` 之前的结果行照常产出；总结之后的块（`--no-fail-fast` 时后面的二进制）照常产出；没有 `failures:` 行的日志，结果与改动前逐行相同（包括没有 `running` 头的现有测试样例）。
8. **失败日志上的 `--check-stdout` 加注（M4L3-204）。** 改动前后，退出码与 `check_stdout()` 返回的问题列表对任何输入都相同。改动后，当它报告问题，而日志里有 FAILED 结果行或 FAILED 总结行，或者 `running` 块比总结行多（二进制崩溃或被杀）时，`main` 在问题之前先打印一行说明：该守卫针对通过的运行日志（检查脚本只在退出码为 0 之后运行它），下面的行可能是失败本身的输出，而不是泄漏。负例：有泄漏的通过日志不加这行说明；没有问题的日志不打印任何内容。

## 不改

- **SCANGIT-100（需要决定）。** 在 `.git -> .gitdata` 符号链接布局下，字面量 `.git/index` 解析到 `.gitdata/index`，不在 `root.resolve() / '.git'` 之下，于是成为 `named-file` 误报（本分支已复现）。同一布局下，`git ls-files --others` 还会把 `.gitdata/` 下的文件列为未跟踪文件，未被忽略时它们是 `unlisted-file` 命中。消除这个误报，就要放过一个今天被拒绝的字面量，这是放宽，不是收紧，所以本 CR 不做。可选方案：(a) 把 `(root / '.git').resolve()` 也当作 VCS 目录，属于放宽，需要负责人决定；(b) 把“`.git` 是符号链接”本身作为命中，属于收紧，但开发和 CI 都不用这种布局，只是把误报换成一条明确的拒绝。
- 本包里不属于规则的改动，不在本 CR 范围：SCANGIT-102 只加测试，钉住现有的 `.git` 首分量边界；`tools/taskboard.py` 与 `tests/fixtures/commander-readonly/excerpt.py` 改为交错解析参数；`scripts/check.sh` 在缺少 jsonschema 时给出明确错误；`tests/bundle/test_tools.py` 的 `static_sh_executed_commands` 只计顶层简单命令。

## 影响

- 门禁只收紧：第 1、2、4、5、6 条各自新增一类命中；第 3 条只改变对不可编译源码的读法；第 7 条只减少失败日志上的结果行；第 8 条只增加说明文字。命令、阈值、检查计划和 check 的范围都不变。
- 真实树：第 1–6 条改动后，static 扫描（`persistence_scan.py`、`machine_path_scan.py`）的命中数仍为 0。
- `persistence_scan.py` 与 `machine_path_scan.py` 的模块文档、`test_results.py` 的文档与 `--check-stdout` 帮助文本、`docs/22-tooling.md` 的 AC-062-05 段落，都改成上面的写法。
- 验证要求：每条规则先有红测试，按上文所述原因失败，改动后转绿；`scripts/product/static.sh` 退出码为 0；捆绑自测在最终提交上通过。

## 残余

- 第 1 条只读文件。环境变量 `CARGO_PROFILE_<P>_DEBUG_ASSERTIONS` 由 static.sh 清除，但不会在 static 以外的构建里被检查。
- 第 5 条只看字面量。运行时拼出的 SQL（`format!` 的片段）看不到，这与检查 4 的界限相同。STAT4 探值（产品构建开启了 `SQLITE_ENABLE_STAT4`，只要运行过 `ANALYZE`）、部分索引匹配（`exprCompareVariable`）和 `LIMIT ?` 也属于 reprepare-on-bind，本条不检查。读连接上的 `ANALYZE`、`PRAGMA optimize` 由读准入拒绝，已登记语句的计划在 QPSG 开与关两种模式下都有断言（CR-044）。
- 第 7 条：如果捕获输出里嵌套的总结行计数恰好与外层块相同，报告区会提前结束。结果行若被泄漏的输出打断，计数对不上，后面块的结果行会少取（少取，不会多取）。
- 第 8 条不改变守卫对失败日志的判定。失败日志里的泄漏仍然可能被失败本身的输出掩盖。

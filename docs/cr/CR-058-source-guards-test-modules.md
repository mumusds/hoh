# CR-058 · 源码守卫的测试代码判定：一个分类器认出只在 cfg(test) 下编译的模块文件

ID：CR-058
状态：APPROVED（2026-12-10，CTO 依 CR-003 D1 预授权批准；独立 Review 会话 Pi 四轮均 PASS、无 critical/high，第 4 轮为上限轮，原生会话 `01a25bbc-0ce6-728e-96d8-927fa387fe46`；fix 4 由 lead 核查；审查记录 `reports/reviews/M4-GUARD-TESTMOD.md`）
批准人：CTO 依 CR-003 D1 预授权（独立 Review 会话 Pi `01a25bbc-0ce6-728e-96d8-927fa387fe46`）
日期：2026-12-08
基线：起草于 `task/M4-guard-testmod`，分支起点 `main` `0f7fcaa9`。不改任何受锁文件，不 relock，不登记入锁（先例 CR-020、CR-034、CR-051、CR-053）。不改 `tests/check-plan.json`、release-policy、gate、阈值、`scripts/product/` 的扫描器与清单；不改任何守卫的允许清单、计数或失败消息。
关联：REQ-062、REQ-015，CR-003 D1，CR-046（unchanged-source-guards、fixture-placement 两节），CIRF-53（同一实现、同字节两份文件的先例），M2T01R-67（persistence_scan 对模块文件的规则），lead 记录 `.hoh-dev/m4t08/s1-lead-decisions.md` 2026-12-08 16:55 与 17:55 两条。

## 背景

2026-12-08 T08-S2 的开发者 pre-pr（`64bf773d`）在 workspace 步骤失败：hoh-core `persistence::hold::tests::the_recovery_facts_are_named_only_by_their_module` 报 `crates/hoh-client/src/tui/style_tests.rs names candidate.stale`。`style_tests.rs` 是 `tui.rs` 以 `#[cfg(test)] mod style_tests;` 声明的测试模块，它的时间线夹具用真实事件类型 `candidate.stale` 显示 STALE 标记。

根因（lead）：这个守卫和其他读“产品源码”的源码守卫，只凭两样东西排除测试代码：文件名 `tests.rs`，以及行内的 `#[cfg(test)]\nmod tests {`。用别的名字在外部文件中声明的测试模块（`#[cfg(test)] mod style_tests;`、`mouse_tests`、`keyboard_tests`、`capability_tests`、`hold_tests`、`ui/cr046.rs`、`ui/producers.rs` 等），以及测试模块目录下的文件（如 `config/ui_save/tests/s1.rs`），都被当作产品代码读入。测试一旦写出被守卫的字面量，守卫就误报。这是既有的误分类，与 T08-S2 的改动无关。

## 变更

### 1. 规则（每个源码遍历器都用这一条）

一个 `.rs` 文件是测试代码、不计入产品源码，当且仅当它只在 `cfg(test)` 下编译：

1. 文件名是 `tests.rs`（与今天相同）；
2. 它是某个模块的文件，而该模块由父模块文件中的条目声明：属性中恰好有 `#[cfg(test)]`（或蕴含 test 的 `#[cfg(all(test, ...))]`），后面是 `mod <name>;`；或者声明位于一个本身是测试代码的行内模块里（如 `#[cfg(test)] mod tests { mod child; }`）。模块名叫 `tests` 本身不算测试代码。文件位置按 Rust 标准布局解析：父文件是 `lib.rs`、`main.rs`、`mod.rs`（在 `<dir>/`）时为 `<dir>/<name>.rs` 或 `<dir>/<name>/mod.rs`；父文件是 `a.rs` 时为 `a/<name>.rs` 或 `a/<name>/mod.rs`；行内模块的名字依次加入路径；
3. 它位于上述测试模块的目录之下（该模块的全部子模块）。

fix 1（GTM-R-100、GTM-R-101）。不带 test cfg 的行外声明把该模块的文件和目录标成产品代码：`mod tests;`、`#[cfg(not(test))] mod tests;`，以及不带 `cfg(test)` 的行内 `mod tests { ... }`，在普通构建里会编译，其目录和子模块文件是产品代码。同一父文件里一个模块可以声明两次，一次带 test cfg、一次不带（`#[cfg(test)] mod foo;` 与 `#[cfg(not(test))] mod foo;`；`#[cfg(all(test, feature = "f"))]` 与 `#[cfg(not(feature = "f"))]`；`#[cfg(test)]` 与 `#[cfg(feature = "f")]`；行外 `#[cfg(test)] mod tests;` 旁边另有不带 test cfg 的行内 `mod tests { mod x; }`）。凡是能从任一产品声明到达的文件或目录都不是测试代码，即使另一个声明也指向它。嵌在该产品模块里的 `#[cfg(test)]` 子模块仍然是测试代码。文件名恰好是 `tests.rs` 的规则 1 不变：即使产品声明指向它，这个文件本身仍排除，但分类器仍读取它，使其中的 `#[cfg(test)]` 子模块保持为测试代码，其余子模块按各自的声明判定。缺文件的产品模块不报错；`path` 属性无论产品还是测试都仍然报错。

fix 2（DC-GTM-1，GTM-R-200）。不变量：一个 `.rs` 文件是测试代码，仅当分类器已经看到每一条能让 rustc 在普通构建里编译它的声明，并且每一条都只在 test 下成立。分类器从不丢弃一条声明。它无法放在模块层的行外 `mod <name>;`——写在非模块块里，例如 `macro_rules!` 的宏体、宏调用的参数，或函数、`const`、`impl`、`trait` 的块——无论有没有 test cfg，都是一个指名文件与行号的错误。代码里的 `include!(...)` 同样是这样的错误。注释和字符串字面量仍是文本。规则 1（文件名叫 `tests.rs` 就是测试代码）与 main 上完全一致，这次不放宽它，记为已知限制（GTM-R-202）。过程宏属性生成的模块读不到（分类器只读源文本），记为限制；真实树上没有。实现前核对过：Pi 的严格探针在四个 crate 上都没有这种行外声明，产品文件数与 fix 1 相同（hoh-core 162、hoh-app 43、hoh-agents 31、hoh-client 48，见审查证据 `strict-block-real-tree.txt` 与 `product-r2-*.txt`）。产品源码里的 `include!(` 只作为文档注释出现在 `crates/hoh-core/src/trace.rs` 第 265、291、307、326、341、357 行（每行以 `///` 开头）。代码里没有 `include!(`。同一段文字还出现在三份分类器的注释里（`source_tree.rs` 第 22 行与第 521 行：`crates/hoh-core/src`、`crates/hoh-app/src/host`、`crates/hoh-app/tests/common`）以及 `crates/hoh-core/src/source_tree_tests.rs` 的夹具字符串里（第 576、614–617、804 行），都不是代码。

fix 3（DC-GTM-2，GTM-R-300、GTM-R-301、GTM-R-302、GTM-R-305）。不变量：分类器的词法分析器对注释，以及字符串、字符、字节、字节串、C 字符串字面量的全部前缀与原始形式，还有原始标识符，遵循 Rust 2024 词法，并且在否则就要猜测的地方失败关闭。这不覆盖每一个能藏住文本的记号：文件开头的输入格式、Pattern_White_Space、按记号读取的属性，以及 `mod` 的形状，由下文 fix 4 的单一记号流负责。(1) 标识符紧接着 `"`、`'` 或 `#`（中间没有空白）时，该标识符必须是本版的字面量前缀（`b`、`r`、`br`、`c`、`cr`；任意个 `#` 的原始形式；`r#name` 原始标识符），按该字面量自己的规则跳过；任何其他前缀都是错误，指名文件与行号（保留前缀，rustc 自 edition 2021 起拒绝）。(2) 注释和字面量之外的 `#"` 与 `##` 是错误（edition 2024 保留的 guarded string）。(3) 未结束的字符串、字符、原始字符串或块注释是一个指名其起始行的错误，绝不跳到文件末尾。(4) 字符字面量、字节字符和生命周期（含 `'"'`、`b'"'`、`'\''`、原始生命周期 `'r#a`）按词法区分，引号字符绝不开启一个字符串。(5) 标识符比较时去掉 `r#`，因此 `r#include!(...)` 就是 `include!`；遮蔽内建的 `macro_rules! include` 仍然拒绝（失败关闭）。`r#mod` 与 `r#pub` 不是关键字，只在和 `include` 比较时去掉 `r#`。每一条语法主张都用临时 crate 的 `cargo check`（非测试目标）对 rustc 1.99.1 核对过，不凭记忆；实现前在四个 crate 的 `src` 上确认没有保留前缀、没有 `#"` / `##`、没有未结束的字面量（`.hoh-dev/self-tests/guard-testmod/fix3/verify-before.txt`）。同一遍里的产品标记要到这一遍结束才可见，因此模块名排在 `lib.rs` 前或后，一遍都不够（GTM-R-302）；不动点的结果不变。

fix 4（DC-GTM-3，GTM-R-400、GTM-R-401、GTM-R-402、GTM-R-403、GTM-R-406）。一个前端末读每个文件。声明循环、`include!` 检查和属性读取消费同一条记号流，不再回扫原始文本。(1) 每个文件的第 0 字节：去掉 BOM；`#!` 在 Pattern_White_Space 和注释之后的下一个字符不是 `[` 时，这一行是 shebang，整行跳过（`#![` 与 `#! [` 仍是内部属性，不跳过）。(2) 凡跳过空白，用的都是 Pattern_White_Space（U+0009–U+000D、U+0020、U+0085、U+200E、U+200F、U+2028、U+2029）。(3) 注释是 trivia，空白在分词时跳过，标识符名字去掉 `r#`。`r#include` 仍是 `include`；`r#mod` 与 `r#pub` 仍不是关键字。(4) 属性是从 `#` `[` 到配对 `]` 的记号：注释丢掉，`r#` 去掉；`path` 与 `cfg_attr(..., path = ...)` 按这些记号识别，认出来仍然失败关闭。(5) 每一个 `mod` 关键字记号之后必须是标识符，再是 `;` 或 `{`；否则是错误，指名文件与行号，宏体里的 `mod $n;` 也一样。(6) 模块文档与本节只陈述上述事实，不声称每一个能藏住文本的记号都已覆盖。GTM-R-404：词法测试里的 `const fn include` 与带匹配规则 `($f:literal)` 的遮蔽 `macro_rules! include` 是 rustc 接受的形状，分类器对后者仍因 `r#include!` 失败关闭。GTM-R-405：同一测试在两次声明的模块之前各有一条已见夹具，多字节字符 `'字'`，以及 `b"`、`br"`、`br#"` 字节串。过程宏属性生成的模块仍然读不到；真实树上没有。

行内 `#[cfg(test)] mod tests {` 仍按各守卫今天的方式剥除，不变。

不是测试代码：`#[cfg(any(test, ...))]`、`#[cfg(feature = ...)]`、`#[cfg(not(test))]`、`#[cfg(debug_assertions)]`（例如 `object_lifecycle.rs` 的 `#[cfg(debug_assertions)] mod fixtures;`、`persistence/mod.rs` 的 `#[cfg(debug_assertions)] mod get_run_trace;` 仍是产品代码），以及只出现在注释或字符串字面量里的属性或声明。声明按代码读取：分类器只消费这一条记号流（`tokenize`；注释和字面量由 `lex_skip` 变成 trivia 或字面量记号），不回扫原始文本。`skip_rust_literal_or_comment` 不在三份分类器副本里：hold 守卫的产品视图仍用它跳过注释和字面量，函数定义在 `persistence/hold/tests.rs`，内部调用分类器的 `lex_skip`；词法错误在这个视图里是“此处不是字面量”，分类器自己的记号流仍然把同一错误报成失败关闭。`#[cfg(test)]` 与 `mod` 之间的文档注释、普通注释和其他属性不影响判定；两者之间若出现别的条目（如 `fn`、`const`），属性归那个条目。

### 2. 失败即拒绝（fail closed）

下列情形，分类器返回一个指名文件和行号的错误，守卫因此失败，绝不猜测：

- 模块声明带 `path` 属性（`#[path = ...]`，或 `cfg_attr(..., path = ...)`）——不论这个模块是不是测试模块：`path` 可以把产品代码放到一个按名字会被判为测试代码的文件里；
- 测试模块的文件不存在（两个候选位置都没有）；
- 测试模块有两个候选文件（`<name>.rs` 与 `<name>/mod.rs` 同时存在）；
- 行外 `mod <name>;` 位于非模块块内（函数体、`const` 块、`impl`、`trait`、`macro_rules!` 宏体、宏调用的参数），无论是否带 test cfg；
- 代码中的 `include!(...)`（注释与字符串字面量里的不算），三个分隔符 `(`、`{`、`[` 都算，并且必须有 `!`；`r#include!` 与 `include!` 是同一条；
- 每一个 `mod` 关键字记号之后不是标识符，或者标识符之后不是 `;` 或 `{`（包括宏体里的 `mod $n;`）；
- 属性没有解析到它的结束方括号；
- 注释和字面量之外出现既不是 Pattern_White_Space 也不是记号的字符；
- 标识符紧贴 `"`、`'` 或 `#`，但不是本版的字面量前缀（保留前缀）；
- 注释和字面量之外出现 `#"` 或 `##`（edition 2024 保留的 guarded string）；
- 字符串、字符、原始字符串或块注释没有结束：错误指向它开始的那一行；
- 括号不配对；
- 遍历的目录不在某个 crate 的 `src/`（含 `lib.rs` 或 `main.rs` 的目录）之下，或不存在。

产品模块有两个候选文件（`<name>.rs` 与 `<name>/mod.rs` 同时存在）时，分类器两个都读，比猜测哪一个更严；rustc 自己以 E0761 拒绝这棵树（GTM-R-206）。分类器这里不返回错误：守卫不会少读。

在 `main` `0f7fcaa9` 的真实源码树上，四个 crate 都无错误地完成分类（测试 `guard_testmod_the_real_tree_classifies_and_its_moved_files_are_listed`）。

### 3. 分类器放在哪里、各遍历器如何使用（设计）

- 唯一实现：`crates/hoh-core/src/source_tree.rs`，由 `lib.rs` 以 `#[cfg(test)] #[forbid(clippy::disallowed_methods)] mod source_tree;` 声明，只编进测试构建。对外只有 `product_files(dir)`（`dir` 下按规则判为产品代码的 `.rs` 文件，排序；读整个 `src/` 树，因为父模块可能在 `dir` 之上），以及守卫测试用的夹具函数 `write_tree`、`declared_tree`。`lex_skip` 是记号流的词法步骤，hold 的测试也调用它。它的测试在 `crates/hoh-core/src/source_tree_tests.rs`（同样以 `#[cfg(test)]` 声明）。
- 跨 crate 共享：hoh-app 的集成测试只能看到 hoh-core 的公开接口，而 persistence_scan（AC-062-05）拒绝 `#[path]` 与 `include!`。不新增产品代码就无法让两个 crate 共用一个文件，因此沿用 CIRF-53 的做法：同一实现、同样的字节，放在三处——`crates/hoh-core/src/source_tree.rs`（hoh-core 单元测试）、`crates/hoh-app/src/host/source_tree.rs`（hoh-app 单元测试，`host/mod.rs` 以 `#[cfg(test)] mod source_tree;` 声明）、`crates/hoh-app/tests/common/source_tree.rs`（hoh-app 集成测试，`common/mod.rs` 声明；`m3t10.rs` 为此加 `mod common;`）。hoh-core 的单元测试 `guard_testmod_the_classifier_copies_are_the_same_bytes` 逐字节比较三者，任何一份被单独改动即失败。不是第二份手写实现。
- 每个遍历器改为调用 `product_files`，并拆成“读树”与“判定”两部分（`*_in(crates)` 与守卫自己的判定函数），以便守卫测试在夹具树上走同一条路径；真实树上的断言、允许清单、计数和消息不变。

### 4. 遍历器清单（全部替换为同一个分类器）

| 遍历器（`main` 上） | 守卫 | 旧的排除方式 | 现在 |
|---|---|---|---|
| `persistence/hold/tests.rs` `product_sources`（l.522） | `every_events_insert_is_the_insert_function`、`kind_registry_source_guard_rejects_bypasses`、`debug_fixture_seams_stay_out_of_the_production_call_graph`、`test_013_04_*` 两个（`scan_event_write_guard`、`scan_registry_guard`）；`kind_registry_completeness_derived_from_code`（`referenced_variants`）；`every_read_of_a_record_kind_by_run_goes_through_of_run`；`the_recovery_facts_are_named_only_by_their_module`；`s2_fix3_*`、`s2_fix4_*`（`scan_chain_facts_guard`） | 只排除 `tests.rs`；`tests/` 目录下的文件也读入 | `product_files`，四个 crate |
| `persistence/need/tests.rs` `product_sources`（l.283） | `every_need_decision_is_written_here_and_read_only_where_listed` | 只排除 `tests.rs` | `product_files`，hoh-core 与 hoh-app |
| `persistence/admission/tests.rs` `sources`（l.14） | `test_031_04_every_attempt_creating_path_goes_through_the_admission`、`test_028_03_the_dirty_file_hold_is_judged_in_the_admission_only` | `tests.rs` 与名为 `tests` 的目录 | `product_files`，`crates/*/src` |
| `persistence/public/tests.rs` `test_011_05` 内的 `sources`（l.477） | `test_011_05_public_gap_events_have_one_builder` | `tests.rs` 与 `tests` 目录 | `gap_sources` 用 `product_files` |
| `persistence/results/tests.rs` `persistence_sources`（l.402） | `every_commit_of_the_writer_is_its_commit_function` | 只排除 `tests.rs` | `product_files`，`src/persistence` |
| `persistence/query_sql/tests/call_chain.rs` `rs_files`（l.127） | getRun 调用链诸测试（`text_guard`、`global_problems`）与 `sql_outside_persistence` | `tests.rs` 与 `tests` 目录 | `product_files` |
| `persistence/query_sql/tests/completeness.rs` `visit`（l.93） | `s5_impl5_703_every_stmtid_has_a_production_reference` | `tests.rs`、`tests` 目录，以及对父文件做正则搜索 `#\[cfg\(test\)\]\s*…mod name;`（漏掉中间的文档注释与 `cfg(all(test, ..))`，又把注释里的属性当真） | `product_files`；保留它原有的“目录须有模块文件”“跳过 query_sql”两条 |
| `crates/hoh-app/tests/host.rs` `product_sources`（l.1371） | `only_the_no_op_fault_hooks_are_in_product_code` | 只排除 `tests.rs` | `common::source_tree::product_files` |
| `crates/hoh-app/tests/verification.rs` `cr044_201_*` 内的 `sources`（l.3174） | `cr044_201_acceptance_producer_closure_requires_review_for_new_callers` | `tests.rs` 与 `tests` 目录 | `acceptance_producers` 用 `product_files` |
| `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs` `sources`（l.3） | `test_023_01_dc_budget_call_sites_use_one_view`、`test_023_01_dc3_*`、`test_023_01_dc4_*` | `tests.rs` 与 `tests` 目录 | `product_files` |
| `crates/hoh-app/src/host/begun.rs` `scan::sources`（l.594） | `every_spawn_the_host_runs_goes_through_begun_or_is_allowed_with_its_reason` | `tests.rs` 与 `tests` 目录 | `scanned` 用 `host::source_tree::product_files` |

清点过、不属于本规则的遍历器（不改）：

- `crates/hoh-client/src/width/embedded.rs` `collect_rs_files_recursive`：读 `width/` 下全部 `.rs`，测试文件也读（`width.rs` 以 `#[cfg(test)] mod acceptance_pure;` 声明的文件也在内），比本规则更严；改用本规则会让它少读 `acceptance_pure.rs`，本 CR 不做，留给 lead 决定。
- `crates/hoh-app/src/host/processes.rs` 的非 dumpable 进程扫描、`crates/hoh-app/tests/world/mod.rs` 的 `collect_rs`：按设计扫描测试代码。
- `crates/hoh-client/tests/ui_glyph_inventory.rs`：读 rustc 的 MIR，cfg 由编译器求值，不是文本遍历器。
- `scripts/product/` 的 Python 扫描器：只有 `persistence_scan.py` 有测试代码判定；它的 check 4 按 M2T01R-67 有意把模块文件（连 `#[cfg(test)] mod tests;` 的文件在内）都当作产品代码，比本规则更严，是已记录的决定，不属于同一误分类，不改。`spawn_scan.py` 由 clippy 按类型解析找进程启动点，cfg 由编译器求值；`machine_path_scan.py` 不区分测试代码。

## 不放宽

- 这些守卫声明的范围本来就是产品代码：`tests.rs` 与行内测试模块今天已被排除。本 CR 只把同样只在 `cfg(test)` 下编译、却因名字不同而被读入的文件排除，规则只认蕴含 test 的 cfg（`any(test, ..)` 等不算），声明按代码读取（注释、字符串里的属性不算），说不清的情形一律报错。
- 规则 1（文件名恰好是 `tests.rs` 即测试代码）与 `main` 上相同，本 CR 不放宽（GTM-R-202）。`mod tests;`、`#[cfg(not(test))] mod tests;` 让 rustc 在普通构建里编译 `tests.rs`，分类器与各守卫仍按规则 1 排除这个文件本身；它的子模块按各自的声明判定。这是已知限制。过程宏属性展开出的模块不在可达范围内，真实树没有，也记为限制。
- 自身已经是测试代码的文件里的 `include!` 仍然拒绝（GTM-R-304）。`#[cfg(test)] mod tests { include!("t/x.rs"); }` 里，rustc 只在 test 下编译被包含的文件，分类器没有例外：改用 `mod` 声明。这是与 GTM-R-202 并列的记名失败关闭限制，本轮不放宽，也不改代码。
- 真实树上由产品变为测试代码的文件（`main` `0f7fcaa9`，相对旧规则“除 `tests.rs` 外全部”；声明行见下表）每个都只在 `cfg(test)` 下编译：


| 文件（`crates/` 下） | 声明它的条目 | 依据 |
|---|---|---|
| `hoh-agents/src/frame/tests/responsiveness.rs` | `hoh-agents/src/frame.rs:612` `mod responsiveness;`，位于 `frame.rs:610-611` 的行内 `#[cfg(test)] mod tests {` 里 | 规则 2（声明在测试行内模块里） |
| `hoh-agents/src/probe/capability_tests.rs` | `hoh-agents/src/probe.rs:3746-3747` `#[cfg(test)] mod capability_tests;` | 规则 2 |
| `hoh-agents/src/probe/compat_tests.rs` | `hoh-agents/src/probe.rs:3749-3750` `#[cfg(test)] mod compat_tests;` | 规则 2 |
| `hoh-agents/src/probe/sandbox_tests.rs` | `hoh-agents/src/probe.rs:3752-3753` `#[cfg(test)] mod sandbox_tests;` | 规则 2 |
| `hoh-agents/src/public_stream/hold_tests.rs` | `hoh-agents/src/public_stream.rs:1894-1895` `#[cfg(test)] mod hold_tests;` | 规则 2 |
| `hoh-app/src/gate/tests/output.rs` | `hoh-app/src/gate/tests.rs:92` `mod output;`；`tests.rs` 由 `gate.rs:595-596` `#[cfg(test)] mod tests;` 声明 | 规则 3 |
| `hoh-client/src/block_export/tests/fix1.rs` | `hoh-client/src/block_export/tests.rs:18` `mod fix1;`；`block_export.rs:8-9` `#[cfg(test)] mod tests;` | 规则 3 |
| `hoh-client/src/tui/app/input_store_tests.rs` | `hoh-client/src/tui/app.rs:6222-6223` `#[cfg(test)] mod input_store_tests;` | 规则 2 |
| `hoh-client/src/tui/app/keyboard_tests.rs` | `hoh-client/src/tui/app.rs:6225-6226` `#[cfg(test)] mod keyboard_tests;` | 规则 2 |
| `hoh-client/src/tui/app/wheel_tests.rs` | `hoh-client/src/tui/app.rs:6228-6229` `#[cfg(test)] mod wheel_tests;` | 规则 2 |
| `hoh-client/src/tui/app/keybinding_tests.rs` | `hoh-client/src/tui/app.rs:6231-6232` `#[cfg(test)] mod keybinding_tests;` | 规则 2 |
| `hoh-client/src/tui/mouse_tests.rs` | `hoh-client/src/tui.rs:17-18` `#[cfg(test)] mod mouse_tests;` | 规则 2 |
| `hoh-client/src/width/acceptance_pure.rs` | `hoh-client/src/width.rs:21-22` `#[cfg(test)] mod acceptance_pure;` | 规则 2 |
| `hoh-core/src/config/ui_save/tests/s1.rs` | `hoh-core/src/config/ui_save.rs:2923` `mod s1;`，位于 `ui_save.rs:1344-1345` 的行内 `#[cfg(test)] mod tests {` 里 | 规则 2（声明在测试行内模块里） |
| `hoh-core/src/persistence/evidence_page/tests/cache.rs` | `evidence_page/tests.rs:1554` `mod cache;`；`evidence_page.rs:819-820` `#[cfg(test)] mod tests;` | 规则 3 |
| `hoh-core/src/persistence/input_page/tests/cache.rs` | `input_page/tests.rs:724` `mod cache;`；`input_page.rs:764-765` `#[cfg(test)] mod tests;` | 规则 3 |
| `hoh-core/src/persistence/query_sql/tests/admission.rs` | `query_sql/tests.rs:1256` `mod admission;`；`query_sql.rs:625-626` `#[cfg(test)] pub(super) mod tests;` | 规则 3 |
| `hoh-core/src/persistence/query_sql/tests/call_chain.rs` | `query_sql/tests.rs:1257` `mod call_chain;`（同上） | 规则 3 |
| `hoh-core/src/persistence/query_sql/tests/completeness.rs` | `query_sql/tests.rs:1258` `mod completeness;`（同上） | 规则 3 |
| `hoh-core/src/persistence/query_sql/tests/typed.rs` | `query_sql/tests.rs:1259` `mod typed;`（同上） | 规则 3 |
| `hoh-core/src/persistence/spec_review/open.rs` | `hoh-core/src/persistence/spec_review.rs:859-860` `#[cfg(test)] mod open;` | 规则 2 |
| `hoh-core/src/persistence/timeline/tests/progress.rs` | `timeline/tests.rs:924` `mod progress;`；`timeline.rs:980-981` `#[cfg(test)] mod tests;` | 规则 3 |
| `hoh-core/src/persistence/ui/audit.rs` | `hoh-core/src/persistence/ui.rs:10-11` `#[cfg(test)] pub(super) mod audit;` | 规则 2 |
| `hoh-core/src/persistence/ui/cr046.rs` | `hoh-core/src/persistence/ui.rs:14-15` `#[cfg(test)] mod cr046;` | 规则 2 |
| `hoh-core/src/persistence/ui/producers.rs` | `hoh-core/src/persistence/ui.rs:16-17` `#[cfg(test)] mod producers;` | 规则 2 |
| `hoh-core/src/persistence/ui_task/tests/cache.rs` | `ui_task/tests.rs:604` `mod cache;`；`ui_task.rs:237-238` `#[cfg(test)] mod tests;` | 规则 3 |

本 CR 新增的 `hoh-core/src/source_tree.rs`（`lib.rs` `#[cfg(test)] … mod source_tree;`）、`hoh-core/src/source_tree_tests.rs`（同上）、`hoh-app/src/host/source_tree.rs`（`host/mod.rs` `#[cfg(test)] mod source_tree;`）也按规则 2 判为测试代码。上表来自 `guard_testmod_the_real_tree_classifies_and_its_moved_files_are_listed` 在 `0f7fcaa9` 加本 CR 的树上打印的清单（新旧两个规则之差共 29 个文件，含本 CR 新增的 3 个；`.hoh-dev/self-tests/guard-testmod/iter-24.log`），声明行由人工逐个核对。该测试断言四个 crate 都能无错误地分类、根文件是产品代码、新规则判为产品的文件旧规则也判为产品（只会移出，不会移入）；它打印而不断言清单本身，以后新增测试模块文件不会让它失败。产品代码中按 cfg 声明、仍算产品的模块有 `#[cfg(debug_assertions)] mod get_run_trace;`、`#[cfg(debug_assertions)] mod fixtures;`、`#[cfg(hoh_clippy_canary)] mod clippy_canary;`，它们不蕴含 test，仍被各守卫读取。

各守卫的旧过滤范围不同（见上节清单），因此对某一个守卫，实际“移出”的是上表中它的旧过滤没有排除的那部分：只排除 `tests.rs` 的守卫（hold、need、results、host.rs）移出全部适用的文件；还排除 `tests` 目录的守卫（admission、public、call_chain、completeness、verification、budget、begun）只移出不在 `tests/` 目录下的文件（`*_tests.rs`、`acceptance_pure.rs`、`spec_review/open.rs`、`ui/audit.rs`、`ui/cr046.rs`、`ui/producers.rs`）。

- 没有任何允许清单、计数或消息被改；`main` 上每个守卫在新分类下仍以同样的清单通过（证据见“验证”）。completeness 守卫的方向相反（要求产品代码引用每个 `StmtId`）：测试代码不再算作产品引用，只会更严。
- 新的失败路径（`path` 属性、缺文件、测试模块的双候选、非模块块里的行外 `mod`、代码中的 `include!`、括号不配对、`mod` 之后不是标识符再加 `;` 或 `{`、属性没有解析到结束、不是记号的字符）只会让守卫多失败。产品模块有两个候选文件时两个都读，不会少读。shebang 与 BOM 是输入格式，不是错误。

## 影响

- CR-046 的 unchanged-source-guards 一节的 `rg` 命令（模式 `fn product_sources|name != "tests.rs"|n != "tests.rs"|...`，范围 `admission/tests.rs` 与 `hold/tests.rs`）在 `main` `0f7fcaa9` 上命中 7 行（`admission/tests.rs:37` `name != "tests.rs"`、`:101`；`hold/tests.rs:523` `fn product_sources`、`:538` `n != "tests.rs"`、`:1210`、`:2118`、`:4010`）。本 CR 之后仍是 7 行，exit 0，但组成变了：两行 `!= "tests.rs"` 过滤随旧遍历器一起消失；新增 `hold/tests.rs:529` `fn product_sources_in`（被模式 `fn product_sources` 匹配）与 `:3926` 一行指向 `the_recovery_facts_are_named_only_by_their_module` 的文档注释；其余 5 行是同一批函数，只是行号移动（`admission/tests.rs:94`；`hold/tests.rs:524`、`:1106`、`:2014`、`:3914`）。日志 `.hoh-dev/self-tests/guard-testmod/cr046-rg-main.log`、`cr046-rg-green.log`。CR-046 已锁定，不改；该节记录的是 CR-046 当时“这些守卫未改”的事实，本 CR 有意改了这些守卫的遍历器（不改判定、清单与消息），行数相同不代表内容相同。
- CR-046 fixture-placement 一节所说的 `ui/cr046.rs`、`ui/producers.rs` 是以 `#[cfg(test)] mod` 声明的测试模块文件，本 CR 之后它们按测试代码处理，与该节的意图一致。
- 产品行为不变：只改测试代码、测试辅助代码与本 CR；新增的三个分类器文件与 `source_tree_tests.rs` 只在 `cfg(test)` 下编译（由本规则自己也判为测试代码）。

## 验证

所有日志在 `.hoh-dev/self-tests/guard-testmod/`（下称 `$L`）。红提交 `M4: GUARD-TESTMOD red: …`，绿提交 `M4: GUARD-TESTMOD green: …`（按提交标题引用）。

### 1. 先红：夹具测试（不读、不写已提交的产品文件）

- 分类器（`crates/hoh-core/src/source_tree_tests.rs`，每个测试在 `tempfile::tempdir()` 的临时目录里写出夹具树）：`guard_testmod_a_cfg_test_module_file_is_test_code_and_a_plain_module_is_product`（`x_tests`、普通 `helper`）、`guard_testmod_every_file_under_a_test_module_is_test_code`（`t/a.rs`、`t/b/c.rs`、`mod.rs` 形式、行内测试模块里的声明）、`guard_testmod_only_a_cfg_that_implies_test_makes_test_code`（`all(test, ..)` 是；`any(test, ..)`、`feature`、`not(test)`、`debug_assertions` 不是）、`guard_testmod_an_attribute_in_a_comment_or_a_string_is_text`、`guard_testmod_doc_comments_and_other_attributes_between_cfg_test_and_mod`、`guard_testmod_the_classifier_fails_closed`（`#[cfg(test)] #[path = "w.rs"] mod w;`、`cfg_attr` 里的 `path`、产品模块上的 `path`、缺文件、双候选、函数体内的测试模块、括号不配对七种情形，错误消息须以文件与行号开头）、`guard_testmod_tests_rs_is_test_code_and_a_directory_outside_src_is_refused`。
- 每个守卫一个测试，走守卫自己的判定函数、在夹具树上：产品文件写出守卫的字面量仍失败；`#[cfg(test)] mod x_tests;` 的文件写出同样的字面量不再失败：`persistence::hold::tests::guard_testmod_hold_guards_leave_a_test_module_file_out`（events 插入、kind 注册、注册完整性、按 run 读记录、恢复事实、链上事实六个判定）、`persistence::need::tests::guard_testmod_need_guard_leaves_a_test_module_file_out`、`persistence::admission::tests::guard_testmod_admission_guards_leave_a_test_module_file_out`、`persistence::public::tests::guard_testmod_public_gap_guard_leaves_a_test_module_file_out`、`persistence::results::tests::guard_testmod_commit_guard_leaves_a_test_module_file_out`、`persistence::query_sql::tests::call_chain::guard_testmod_call_chain_guards_leave_a_test_module_file_out`、`persistence::query_sql::tests::completeness::guard_testmod_stmtid_reference_guard_leaves_a_test_module_file_out`、hoh-app 的 `host::begun::scan::guard_testmod_spawn_scan_leaves_a_test_module_file_out`、`host.rs` 的 `guard_testmod_hook_guard_leaves_a_test_module_file_out`、`verification.rs` 的 `guard_testmod_acceptance_producer_guard_leaves_a_test_module_file_out`、`m3t10_fixes::budget_sites::guard_testmod_budget_guards_leave_a_test_module_file_out`。
- 红提交里分类器文件是旧规则（只排除 `tests.rs` 与 `tests/` 目录），守卫已拆成“读树 + 判定”；这些测试在红提交的二进制上运行，日志 `$L/slot*/red-*.log`。

### 2. 真实树

- `guard_testmod_the_real_tree_classifies_and_its_moved_files_are_listed`：四个 crate 无错误分类，打印移出清单（`$L/iter-24.log`，上表）。
- 现有守卫在新分类下以同样的允许清单通过：hoh-core lib 全量、hoh-app `--lib`、`--test host`、`--test verification`、`--test m3t10 -- m3t10_fixes::`，以及分类器与守卫测试各 5 遍（`$L/slot*/rep*.log`）。
- `guard_testmod_the_classifier_copies_are_the_same_bytes`：三份分类器同字节。

### 3. 变异测试

每个变异体是绿提交加一处改动后单独构建的 hoh-core lib 测试二进制（`$L/mutant-build/m*.diff`），对着点名的测试运行，测试失败即被杀死（`$L/slot*/m*.log`）：

| 变异体 | 改动 | 杀死它的测试 |
|---|---|---|
| M1 | 忽略规则 2：`#[cfg(test)]` 不再让 `mod x;` 成为测试模块 | `source_tree_tests::guard_testmod_a_cfg_test_module_file_is_test_code_and_a_plain_module_is_product` |
| M2 | 把 `cfg(any(test, ..))` 当作蕴含 test | `source_tree_tests::guard_testmod_only_a_cfg_that_implies_test_makes_test_code` |
| M3 | 注释里的属性当作代码 | `source_tree_tests::guard_testmod_an_attribute_in_a_comment_or_a_string_is_text` |
| M4 | 删去 `path` 属性的拒绝 | `source_tree_tests::guard_testmod_the_classifier_fails_closed` |
| M5 | need 的遍历器保留旧过滤（红提交的 `need/tests.rs`） | `persistence::need::tests::guard_testmod_need_guard_leaves_a_test_module_file_out` |

### 4. 命令

- 构建与 clippy（不占测试槽）：`python3 scripts/product/m4measure shared -- cargo clippy --workspace --all-targets --locked -- -D warnings`（`$L/green-clippy.log`，exit 0）；`cargo fmt --all -- --check`；`bash scripts/product/static.sh`（`$L/green-static.log`，exit 0：persistence_scan PASS、machine-path-scan clean、spawn-scan 433 个文件各在一类）。
- 测试与 bundle 在测试槽里：`flock /home/ai/dev/.hoh-test-slot.lock python3 scripts/product/m4measure shared -- timeout <秒> bash <会话脚本>`，每个单元的命令、退出码与时间在 `$L/slot*/cells.txt`；单个测试的迭代运行记录在 `$L/iterations.txt`。
- `bash scripts/check.sh --bundle`（`$L/slot*/bundle*.log`）。

### 5. fix 1（GTM-R-100、GTM-R-101、GTM-R-102）

红提交标题 `M4: GUARD-TESTMOD fix1 red: … (REQ-062, REQ-015)`，绿提交标题 `M4: GUARD-TESTMOD fix1 green: … (REQ-062, REQ-015)`。提交哈希与批准行由 lead 补（GTM-R-105），本轮不改。日志在 `.hoh-dev/self-tests/guard-testmod/fix1/`（下称 `$F`）。

- R-100：`source_tree_tests::guard_testmod_a_module_declared_without_a_test_cfg_is_product_whatever_else_names_it`。红（`$F/red-r100.log`，exit 101）：C23、C24、C52、C53、C51 都是 `found []`，期望分别是 `foo.rs` 与 `foo/child.rs`、`foo.rs`、`style_tests.rs`、`helper.rs`、`tests/x.rs`。其中 `foo/t.rs` 仍是测试代码。
- R-101：`source_tree_tests::guard_testmod_a_tests_module_without_a_test_cfg_keeps_its_directory_product`。红（`$F/red-r101.log`，exit 101）：C25、C26 期望 `tests/sub.rs`，C28 期望 `tests/x.rs`，当时都是 `found []`。`#[cfg(test)] mod tests;` 仍隐藏其目录，红里该项已通过。`tests.rs` 本身仍按规则 1 排除。
- R-102：11 个遍历器各一个测试，名字带 `guard_testmod_` 且以 `_returns_the_classifier_error_and_reads_its_product_files` 结尾（hold、need、admission、public、results、call_chain、completeness、begun 的 scan、host、verification、budget）。夹具 `#[cfg(test)] #[path = "w.rs"] mod w;` 必须返回分类器的错误，错误文本含文件行 `lib.rs:3:`、`path attribute` 与 `mod w`（begun 的 `expect` 以该错误 panic），不能是空集或部分集。真实树上遍历器的文件集等于分类器对它自己的根调用 `product_files` 的结果。results 另用 `declared_tree` 放一件产品文件 `persistence/w_tests.rs`，断言它仍在集合里。
- GTM-R-205a：这 11 个遍历器测试在 fix 1 的红提交上已经通过（Pi 的 `red-core-all`：23 passed、2 failed，失败的只有 R-100 与 R-101 两个分类器测试）。它们是回归固定。红灯证据是绿实现上的变异体，不是红提交上的失败。
- 变异（绿实现上改一处再测，测完恢复）：R4 把 results 的 `product_files` 错误换成 `unwrap_or_default`，R5 让 results 自行排除词干以 `_tests` 结尾的文件，两者都被 results 的遍历器测试杀死。M-A 丢掉“产品声明优先”（测试文件或测试目录一律是测试代码），被 R-100 杀死。M-B 恢复“模块名叫 `tests` 即测试代码”，被 R-101 杀死。
- 真实树移出清单与 Pi 的 `review-pi-evidence/moved-files.txt` 逐行相同（`$F/moved-files.txt`，29 行，`diff` 为空）。三份分类器同字节（`guard_testmod_the_classifier_copies_are_the_same_bytes`）。
- 本轮不做，留给后续：GTM-R-103（断言移出清单）、GTM-R-104（typed S3 的 G6 改到共享分类器，两边都合并之后）、GTM-R-105（lead 补本 CR 的提交引用与批准行）。

### 6. fix 2（DC-GTM-1，GTM-R-200、GTM-R-201、GTM-R-202、GTM-R-205a、GTM-R-206）

红提交标题 `M4: GUARD-TESTMOD fix2 red: an unplaced mod or an include! must name file:line, and the fixpoint fixtures are pinned (REQ-062, REQ-015)`。绿提交标题 `M4: GUARD-TESTMOD fix2 green: an out-of-line mod the classifier cannot place, and an include! in code, are errors (REQ-062, REQ-015)`。提交哈希与批准行仍由 lead 补（GTM-R-105），本轮不改批准行，不标已批准。日志在 `.hoh-dev/self-tests/guard-testmod/fix2/`（下称 `$G`）。

实现前核对（`$G/verify-before.txt`）：Pi 的严格探针在四个 crate 上都没有非模块块里的行外声明，产品文件数与 fix 1 相同（hoh-core 162、hoh-app 43、hoh-agents 31、hoh-client 48）。产品源码里的 `include!(` 只作为文档注释出现在 `crates/hoh-core/src/trace.rs` 第 265、291、307、326、341、357 行（每行以 `///` 开头）。代码里没有 `include!(`。同一段文字还出现在三份分类器的注释里以及 `source_tree_tests.rs` 的夹具字符串里，都不是代码。规则 1 与过程宏限制见上文「不放宽」，本轮不放宽（GTM-R-202）。

- GTM-R-200：`source_tree_tests::guard_testmod_an_unplaced_mod_or_an_include_in_code_is_an_error`。红（`$G/slot-red/red-r200.log`，exit 101）：注释与字符串里的 `include!` / `mod` 已通过；其余八项都是 `classified without an error`。R230（`macro_rules!` 体内 `#[cfg(not(test))] mod foo;` 旁边还有 `#[cfg(test)] mod foo;`）只剩 `lib.rs`，`foo.rs` 被当成测试代码。R231（宏体里只有产品 `mod foo;`）、宏参数 `m!(mod foo;)`、函数体、`const` 块、`impl`、`trait` 都把 `foo.rs` 收进产品集。代码里的 `include!("x.rs")` 没有报错，还把 `x.rs` 收进产品集。绿实现：上述每一处都返回指名 `文件:行号` 的错误；带 test cfg 的措辞与 fix 1 的失败关闭测试相同，产品声明的措辞是 `` `mod {name}` declared out of line inside a block that is not a module ``，`include!` 的措辞是 `` `include!` in code ``。三份分类器同字节。同一类的新变异体 `cls-drop-unplaced`（非模块块里只拒绝 test cfg，产品声明再次被丢掉）应由这个测试杀死。槽内记录在 `$G/slot-green/cells.txt`。
- GTM-R-201：R216、R217 加在 R-100 的测试里（不动点第二、第三遍：嵌套的两次声明），R212 也加在 R-100（两次声明的模块目录下未声明的兄弟文件仍是产品），R220 加在 R-101（`tests.rs` 对同一模块既有产品声明又有 test 声明）。这四项在红分类器上已经通过（`$G/slot-red/red-r100.log`、`red-r101.log`，exit 0）：行为本就正确，红灯证据是变异体，与 GTM-R-205a 同一类。`cls-single-pass` 应由 R216 与 R217 杀死，`cls-tests-rs-unread` 应由 R220 杀死，`cls-equal-dirs-test` 应由 R212 杀死。Pi 的其余 round-2 变异体在同一绿槽重跑；`hold-R5`（私有排除词干以 `_tests` 结尾的文件）按设计可以存活，真实树没有产品 `_tests.rs`，不为此改判定。
- GTM-R-205a 的记录在第 5 节：11 个遍历器测试在 fix 1 的红提交上已经通过，是回归固定。
- GTM-R-206：产品模块的两个候选文件（`<name>.rs` 与 `<name>/mod.rs`）两个都读，分类器不为此返回错误；rustc 自己以 E0761 拒绝。见上文失败关闭清单。现有失败关闭测试仍覆盖双候选，期望未改。
- 真实树：迭代运行里移出清单 29 行，与 Pi 的 `review-pi-evidence/moved-files.txt` 和 fix 1 的清单 `diff` 为空（`$G/moved-files.txt`）。绿槽再对一次，结果以 `$G/slot-green/moved-files.txt` 与 `moved-vs-pi.diff` 为准。产品集若变化（移出清单变长，或「原先是产品才留在产品集」的断言失败）即停止，不把该树当绿提交。
- 点名测试的迭代运行（`$G/iterations.txt` 第 4–9 行，exit 0）只是诊断，不是槽内证据。整库、守卫、变异体与 bundle 以 `$G/slot-green/` 为准。
- 本轮仍不做：GTM-R-103、GTM-R-104、GTM-R-105。

### 7. fix 3（DC-GTM-2，GTM-R-300、GTM-R-301、GTM-R-302、GTM-R-303、GTM-R-304、GTM-R-305）

红提交标题 `M4: GUARD-TESTMOD fix3 red: a literal the lexer does not know must name file:line, and both module orders are pinned (REQ-062, REQ-015)`。绿提交标题 `M4: GUARD-TESTMOD fix3 green: the lexer follows the Rust 2024 grammar or fails closed, and one pass is not enough in either name order (REQ-062, REQ-015)`。提交哈希与批准行仍由 lead 补（GTM-R-105），本轮不改批准行，不标已批准。日志在 `.hoh-dev/self-tests/guard-testmod/fix3/`（下称 `$H`）。

实现前核对（`$H/verify-before.txt`，探针在 `$H/probes/`）：rustc 1.99.1。本版接受的前缀是 `b`、`r`、`br`、`c`、`cr` 及其原始形式（任意个 `#`），`r#name` 是原始标识符；`r#mod` 与 `r#pub` 不是关键字。`#"` 与 `##` 被拒绝（guarded string / reserved multi-hash）。未结束的字符串、原始字符串、块注释、字符、字节字符分别是 E0765、E0748、E0758、E0762、E0763。`'"'`、`b'"'`、`'\''`、`'r#a` 都不把后面的文本收进字符串。`include!{}`、`include![]`、`r#include!` 都会展开文件；`include (true)` 是函数调用。`fn f<'r#include>` 被接受，那个名字不是 `include!`。四个 crate 的 `src` 共 433 个 `.rs` 文件，保留前缀、`#"` / `##`、未结束字面量的扫描命中 0。`c"."` 与 `c".."` 在 `hoh-agents/src/probe.rs`。没有 `cr#"`，没有 `'r#`。

- GTM-R-300、GTM-R-301、GTM-R-305：`source_tree_tests::guard_testmod_a_literal_the_lexer_does_not_know_is_refused_or_is_text`。红（迭代 `$H/iter-red-lexer.log`，exit 101；槽内红灯以 `$H/slot-red/` 为准）：R340 的 `cr#"a " b"#` 与 `cr##"..."##` 得到 `found []`，期望 `foo.rs`；未知前缀 `zz"..."`, `#"x"#`、`##`、未结束的字符串、原始字符串、块注释、未结束的引号字符、`r#include!("x.rs")` 都是 `classified without an error`。同一测试里当时已经通过的是：`c"a \" b"`、字符 `'"'`、字节字符 `b'"'`、原始生命周期 `'r#include`、没有 `!` 的 `include (true)`、`include!{...}` 与 `include![...]`。这几项是特征固定，红灯证据是其余失败项，以及绿实现上的变异体。绿实现：能通过 rustc 的字面量被跳过，后面的产品模块仍被分类；保留形式与未结束形式返回 `文件:行号`。`include!{` 与 `include![` 拒绝；`include (true)` 不拒绝。`r#include!` 按 `include!` 拒绝，即使前面有 `macro_rules! include`。
- GTM-R-302：R216 与 R217 的 `zoo` 夹具加在 R-100 的测试里（模块名排在 `lib.rs` 之后）。红分类器上这两项已经通过（迭代 `$H/iter-red-r302b.log`，exit 0）：立即可见的产品标记让排在后面的 `zoo.rs` 在同一遍被读到。绿实现把一遍里的产品标记推迟到这一遍结束才并入，不动点不变，因此 `foo`（排在前）和 `zoo`（排在后）都会让 `cls-single-pass` 在一遍之后丢掉子模块。`if !grew { break; }` 这一截保持原样，变异体仍能套上。
- GTM-R-303：上文「规则」与第 6 节里关于 `include!(` 的句子改成与 `$G/verify-before.txt` 相同的说法，并写明分类器注释和夹具字符串里的出现，使句子字面为真。
- GTM-R-304：见上文「不放宽」。不改代码。
- 变异（绿实现上改一处再测，测完恢复）：DC-GTM-2 的五条各一个——`cls-reserved-prefix`（未知前缀当成字符串跳过）、`cls-guarded-skip`（`#"` / `##` 不报错）、`cls-unterminated-eof`（未结束的字符串跳到文件末尾）、`cls-char-quote`（`'"'` 不作为字符字面量）、`cls-raw-include`（比较时保留 `r#`）。Pi 的 `cls-include-paren-only` 与 `cls-include-no-bang` 仍套在原来的 `include!` 块上。fix 2 的 30 个变异体照旧重跑；`hold-R5` 按设计可以存活。槽内记录在 `$H/slot-green/cells.txt`。
- 真实树：迭代运行里移出清单 29 行，去掉测试打印的前缀后与 fix 2 的 `$G/slot-green/moved-files.txt` 逐行相同（`$H/moved-files-iter.txt`）。绿槽再对一次，结果以 `$H/slot-green/moved-files.txt` 为准。产品集若变化即停止，不把该树当绿提交。
- 点名测试的迭代运行（`$H/iterations.txt`）只是诊断，不是槽内证据，也不是验收。整库、守卫、变异体与 bundle 以 `$H/slot-red/` 与 `$H/slot-green/` 为准。自测，非验收。
- 本轮仍不做：GTM-R-103、GTM-R-104、GTM-R-105。

### 8. fix 4（DC-GTM-3，GTM-R-400..GTM-R-406）

红提交标题 `M4: GUARD-TESTMOD fix4 red: one front end must read shebang, pattern whitespace, token attributes and every mod (REQ-062, REQ-015)`。绿提交标题 `M4: GUARD-TESTMOD fix4 green: one token stream reads the reference input or fails closed naming file:line (REQ-062, REQ-015)`。提交哈希与批准行仍由 lead 补（GTM-R-105）。本 CR 保持 DRAFT，不改批准行。日志在 `.hoh-dev/self-tests/guard-testmod/fix4/`（下称 `$I`）。

- GTM-R-400..R-403：`source_tree_tests::guard_testmod_one_front_end_reads_the_reference_input`。红（`$I/iter-1.log`，exit 101，分类器仍是 fix 3）：R510 得到 `found []`（`#!"` 把产品 `mod` 收进字符串）；R506 是 `unterminated char`；R513 只有 `foo.rs`，没有 `foo/child.rs`；R530/R531 的 NEL、LRM、LS、PS、VT、RLM 都是 `found []`；R532/R533、R538、R54F、R54G 是 `classified without an error`；R534 与 R54C 把本该只在 test 下的 `foo.rs` 收进产品集；R539、R54A、R54E 是 `found []`；NBSP、R520、R521、R522、R550、R552、R553、R554、R555 都是 `classified without an error`。同一测试里当时已经通过的是 R502、R504、R505、R500、R507，以及按设计拒绝的 R540、R541、R545。绿实现：shebang 不是代码，Pattern_White_Space 是空白，属性按记号读，`mod` 后面不是标识符再加 `;` 或 `{` 就指名文件与行号。`include!`、`path`、读不懂的 `mod` 仍是错误。
- GTM-R-404：词法测试里的 `const T: bool = include (true);` 改为 `const fn include`，遮蔽宏的宏体改为 `($f:literal) => {}`。rustc 接受这两棵树；分类器对 `r#include!` 仍失败关闭。
- GTM-R-405：同一词法测试在两次声明之前增加 `'字'`、`b"mod foo;"`、`br"mod foo;"`、`br#"mod " foo;"#`，期望都是 `foo.rs`。
- GTM-R-406：模块文档与第 1 节不再写「一切能藏住文本的记号」。fix 3 的词法范围写成它实际覆盖的注释和字面量；输入格式、空白、属性与 `mod` 的形状写在 fix 4。
- 变异：fix 4 新增 `cls-shebang-dropped`（shebang 不再跳过行）、`cls-ascii-whitespace`（空白退回 ASCII）、`cls-attr-as-text`（属性把注释拼回去并且不去 `r#`）、`cls-mod-not-closed`（`mod` 后面形状不对就继续，不再报错）。这四个都应由 `guard_testmod_one_front_end_reads_the_reference_input` 杀死。`cls-include-paren-only` 与 `cls-include-no-bang` 改套在记号流的 `include_macro` 上（旧的原文扫描已经不在），分别由词法测试里的 `include!{` / `include![` 和 `const fn include` 杀死。`cls-drop-unplaced`、`cls-raw-include` 与 fix 3 的词法变异体针仍在原处。Pi 的 `pi-char-multibyte`、`pi-byte-prefixes` 由 GTM-R-405 的夹具杀死。更早的变异体照旧重跑；`hold-R5` 按设计可以存活。
- 真实树：迭代 `$I/iter-15.log`（exit 0）移出清单 29 行，与 Pi 的 `review-pi-evidence/moved-files.txt` 逐行相同（`$I/moved-files.txt`）。绿槽再对一次，结果以 `$I/slot-green/moved-files.txt` 为准。产品集若变化即停止。
- 点名测试的迭代运行（`$I/iterations.txt`）只是诊断，不是槽内证据，也不是验收。整库、守卫、变异体与 bundle 以 `$I/slot-red/` 与 `$I/slot-green/` 为准。自测，非验收。
- 本轮仍不做：GTM-R-103、GTM-R-104、GTM-R-105。批准行保持「待定」。

## 审查与批准

- 四轮独立审查均由 Pi 完成（第 1–4 轮 attempt `74612e29`、`55fc5e8a`、`a3f16064`、`7f96a713`），开发者为 Claude（原切片）与 Grok（fix 1–4），审查者不是任何一轮的作者。每轮都无 critical/high；第 2、3、4 轮的 medium 属同一类（分类器看不到的声明让产品代码漏出），依 docs/19 先做设计修正 DC-GTM-1、DC-GTM-2、DC-GTM-3，再修复。第 4 轮为上限轮，其 medium 由 Grok 先红后绿修复，lead 核查，不再加轮（审查记录 `reports/reviews/M4-GUARD-TESTMOD.md`）。
- 不放宽：审查核对了上文「不放宽」一节；`tests.rs` 按名判为测试代码（GTM-R-202）、测试代码中的 `include!` 一律拒绝（GTM-R-304）与过程宏生成的模块，都是已命名的限制，不是放宽。
- 最终变基：提交 1 的两处追加冲突由 Claude 会话解决（双方块原样保留），Pi 复审该解决（GTM-R-500..599，attempt `fbb6725a`）PASS，只有 low；G6 在真实树上的覆盖与 main 相同。
- GTM-R-105：分支上的提交以标题引用，不补哈希（rebase 合并会改写哈希）。GTM-R-103、GTM-R-104 留在 M4 低项待办。
- 本 CR 不改任何受锁文件，不 relock，不登记入锁（先例 CR-020、CR-034、CR-051、CR-053）。

# CR-057 · integration 检查的 `--test '*'` 与 `required-features`：正式矩阵测试改用 crate 级 cfg

ID：CR-057
状态：APPROVED（只收紧，不放宽任何门禁，不改受锁文件）
批准人：lead（CTO）依 CR-003 D1 于 2026-12-08 批准。独立审查（Grok，INTEGSEL-R-001..099）判定 PASS，并确认本 CR 只收紧、不放宽任何检查（docs/21 D1）；记录见 `reports/reviews/M4-INTEG-SEL.md`
日期：2026-12-08
基线：起草于 `task/M4-integ-sel`，分支起点 `main` `0f7fcaa9`。不改受锁文件，不改 `tests/check-plan.json`，不 relock，不登记入锁（先例 CR-020、CR-034、CR-051、CR-053）。

## 问题

`tests/check-plan.json` 的 `integration` 检查运行 `bash scripts/product/cargo-tests.sh integration`，脚本里是 `cargo test --workspace --locked --no-fail-fast --test '*'`。CR-028 的 CR28D-205 明文保留这个选择器，ADR-042 第 3 节把它写进 debug 阶段的记录。

M4-T07 S3b（`M4-T07: S3b four-path keyboard matrix (REQ-015)`）按 CR-045 的例外，在 `crates/hoh-app/Cargo.toml` 登记了 `[[test]] tui_matrix`，`required-features = ["tui-acceptance"]`。cargo 对带 `required-features` 的测试 target 拒绝这个通配，构建前就退出 101：

`error: target `tui_matrix` in package `hoh-app` requires the features: `tui-acceptance``

所以从 S3b 合入起，`integration` 检查在 main 上对任何调用者都失败：`run_check`、M4-T03 C5 第 2 步的测量（第 10 次尝试，`.hoh-dev/m4t03/c5-step2-attempt10/run.log:93`），以及发布门禁。主开发会话在 `main` `0f7fcaa9` 上复现了同一错误。没有任何环节提前发现：pre-pr 和 CI 跑的是 `cargo test --workspace`（默认 target 会静默跳过带 `required-features` 的 target），捆绑测试里的 `cargo-tests.sh` 用的是替身 cargo，C5 第 9 次尝试（`2297b733`）又早于 S3b。

## 决定

1. 正式矩阵测试 crate 改用 CR-045 允许的第二种写法，即 crate 级 `#![cfg(feature = "tui-acceptance")]`。删除 `[[test]] tui_matrix` 和它的 `required-features`，target 由 cargo 自动发现。不带该特性时，它是一个空测试 crate，没有任何 TEST id，CR-028 的“条件不满足时不得 `return ok`，也不得留下同 ID 的 SKIPPED 占位”仍然成立。`--test '*'` 能够解析，它在 integration 和 debug 测量里多出一个 0 个测试的二进制。`scripts/product/tui-pty.sh` 继续用 `--features tui-acceptance --test tui_matrix` 运行矩阵，测试数不变。
2. `scripts/product/persistence_scan.py` 去掉 CR-045 对 `required-features` 的例外，即 `hoh-app` 中 kind 为 `["test"]`、列表恰好为 `["tui-acceptance"]` 的 target。从此任何成员、任何 target 上的非空 `required-features` 都是 `features` 命中，命中原文的格式不变。这个守卫在 static 检查里运行（CI 的 product-static 与 pre-pr），让同样的冲突在 PR 阶段就失败，不必等到测量或发布门禁。
3. `integration` 的选择器 `--test '*'`、CR-028 CR28D-205 和 ADR-042 第 3 节都不变。CR-045 的其余规则也不变：`feature_allow` 例外、测试目录只放行两个精确属性、两次带特性的 clippy。

## 影响

- 门禁只收紧：static 扫描多出一类命中，不再放过上述 target。其他检查的命令、阈值与范围都不变。
- `docs/22-tooling.md`、`persistence_scan.py` 的模块文档与函数文档、`static.sh` 的注释，以及 `tui_matrix.rs` 的模块文档，都改成上面的写法。
- CR-045 第 33 行与第 53 行把 `hoh-app` 上 kind 恰为 `["test"]`、`required-features` 恰为 `["tui-acceptance"]` 的 target 写成唯一允许的登记方式。该句由本 CR 取代：扫描不再有这个例外，矩阵改用 crate 级 cfg。CR-045 是受锁文件，原文不改（INTEGSEL-R-001）。
- 验证要求：红测试先证明扫描放过了 `["tui-acceptance"]` 的 `hoh-app` 测试 target；改动后，真实树上的 static 命中数为 0，`cargo test --workspace --locked --test '*' --no-run` 能够解析并构建，`cargo-tests.sh integration` 不带包装器运行时有测试通过，矩阵带特性运行时测试数与 main 相同。

# CR-045 · 持久化边界扫描：hoh-app 可以声明空的 tui-acceptance 特性

ID：CR-045
状态：DRAFT
批准人：project owner (pending)
日期：2026-11-28
基线：不改受锁文件，不改 `tests/check-plan.json`，不 relock。改 `scripts/product/persistence_scan.py`、`scripts/product/persistence-whitelist.json`、`scripts/product/static.sh`、`crates/hoh-app/Cargo.toml` 与 `docs/22-tooling.md`（均不在锁内）

## 背景

AC-062-05 的持久化边界扫描（`scripts/product/persistence_scan.py`，计划检查 `static`）规定：workspace 成员不声明 Cargo feature（M2T01R-35）。`packages[].features` 非空就是一条 `features` 命中。原因是 feature 可以让 clippy 看不到的代码在普通构建里编译（`cfg(not(feature = …))`），或让带 `--all-features` 的 lint 看不到默认构建里才编译的代码，也可以打开依赖的新 API。`scripts/product/static.sh` 因此只对不含 feature 的 dev 与 release 各跑一次工作区 clippy，这两次就是全部构建。

CR-028（REQ-015，兼容矩阵 D10，CR28D-207）要求一个非默认 feature `tui-acceptance`，只用来登记正式终端矩阵测试。普通 CI 的 `cargo test --workspace` 不启用它，所以带 TEST id 的正式测试在未启用时根本不存在：条件不满足时不得 `return ok`，也不得留下同 ID 的 SKIPPED 占位。M4-T07 的准备清单（F22/F23，§3 第 9 条，§12 Q1，风险 1）写明这与“成员不声明 feature”直接冲突。CTO 决定（2026-11-28，Q1）采用窄例外，并指出它放宽了一条门禁的扫描规则，先例是 CR-019 与 CR-034，须由项目所有者批准。整份扫描的放宽被拒绝。

这次修改放宽了一条检查，不满足 CR-003 D1 的第 3 条，所以状态保持 DRAFT，批准人是 project owner (pending)。在所有者批准之前不 relock，也不把状态写成 APPROVED。

`tests/check-plan.json` 的 `static` 检查 argv 是 `bash scripts/product/static.sh`，没有脚本内容摘要，也不列出脚本内部的 clippy 命令。`contracts/baseline-lock.json` 的 `files` 不含 `scripts/product/static.sh`、`scripts/product/persistence_scan.py`、`scripts/product/persistence-whitelist.json` 或 `tests/check-plan.json`。追加的 clippy 在 `static.sh` 内部，检查计划的命令不变。本 CR 不编辑这些文件。

## 决定

只做下面这些，不放宽其他规则。

- 允许项放在白名单 `scripts/product/persistence-whitelist.json` 的 `feature_allow`（一个对象，不是列表）。这与 CR-034 把窄例外放在同一份白名单 JSON 的做法一致。扫描只承认这一个形状，并用同一形状比对；写成别的条目不会放行任何特性，该条目本身是 `features` 命中：

  `{"member": "hoh-app", "feature": "tui-acceptance", "enables": [], "reason": "<非空>"}`

- `hoh-app` 的 `packages[].features` 恰好是 `{"tui-acceptance": []}` 时不是命中：值列表为空（不启用任何依赖特性，也不启用其他特性），没有 `default` 键（因此 `tui-acceptance` 不在 `default` 里）。其余仍是今天的 `features` 命中：其他成员声明任何 feature；`hoh-app` 再声明任何其他 feature 或 `default` 列表（含 `default = []` 与 `default = ["tui-acceptance"]`）；`tui-acceptance` 的值列表非空（例如 `["rusqlite/blob"]` 或 `["dep:x"]`）；可选依赖（Cargo 在 `cargo metadata` 的 `packages[].features` 里把它写成隐式 feature，例如 `"q": ["dep:q"]`，本机 cargo 1 的 metadata 已核对）。
- `load_metadata` 仍执行 `cargo metadata --format-version 1 --locked --all-features`。依赖特性检查（含 rusqlite 的已知特性集合）在该特性启用的解析结果上看。空列表不打开新的依赖特性；列表一旦非空，同一条 metadata 看得到。
- 新规则（失败即命中，kind 为 `tui-acceptance-cfg`）：任何产品 crate 的非测试源码里出现 `feature = "tui-acceptance"`（普通字符串或 raw 字符串；在 `cfg(..)`、`cfg_attr(..)` 的条件、`cfg!(..)` 中，含 `#[cfg(any/all/not(..))]` 嵌套）都是命中。范围是每个成员的 `src/` 与 `build.rs`。`src/` 里的 `#[cfg(test)]` 模块不算测试目录。其他成员的 `tests/`、`examples/`、`benches/` 也不放行。唯一放行的位置是 `crates/hoh-app/tests/` 下的正向谓词（该谓词没有被 `not` 包住）。因此 `hoh` 二进制与库在开、关该特性时编译的产品代码相同。
- `cfg(not(feature = "tui-acceptance"))` 在测试里也拒绝，包括嵌在 `any`/`all` 里的 `not(feature = "tui-acceptance")`。只在“没有该特性”时才编译的测试，对带 `--features tui-acceptance` 的 clippy 不可见。正式矩阵测试应当只在启用特性时存在；无 TEST id 的冒烟在默认构建里无条件编译，不需要反条件。没有发现需要这条反条件的理由。
- 源码里这个谓词写在注释或字符串中不算（它不参与条件编译）。写在 `cfg` 之外、或 `cfg` 解析不了（例如包在无法识别的谓词函数里），失败即命中。由宏在展开后才生成、源码里没有这个谓词字面量的 cfg，仍不在本扫描能判定的范围内（既有 M2T01R-53/54）。
- `scripts/product/static.sh` 在现有两次工作区 clippy 之后追加（debug，然后带 `--release`），工作区那两次不带该特性，保留：

  `cargo clippy -p hoh-app --all-targets --locked --features tui-acceptance -- -D warnings`

  `cargo clippy -p hoh-app --all-targets --release --locked --features tui-acceptance -- -D warnings`

- `crates/hoh-app/Cargo.toml` 在本 CR 的实现提交里声明 `[features] tui-acceptance = []`，让规则在真实树上被执行。还没有代码使用这个特性（M4-T07 S3 才会用它登记矩阵测试）。
- `docs/22-tooling.md` 与 `scripts/product/persistence_scan.py` 的模块文档写明这条例外和它的界限。`docs/23-pre-m1-audit.md` 没有“成员不声明 Cargo 特性”这条规则，不改。`docs/02-functional-spec.md` 是生成视图，其中 REQ-036 的那句来自受锁的 `contracts/requirements.json`，不改。

## 影响

- 只有 `hoh-app` 的这一个空特性可以通过扫描。它不在默认构建里，也不打开依赖 API。产品源码不能用它做条件编译，所以 `hoh` 二进制与库的编译结果不随它改变。
- 特性背后将来只会出现在 `crates/hoh-app/tests/` 的代码，由追加的两次 clippy（`-D warnings`，dev 与 release）lint。这两次只编译和 lint，不运行带 TEST id 的矩阵，也不写正式 test-results。
- 检查计划的 `static` argv 不变。`cargo metadata --all-features` 不变。

## 验证

测试在 `tests/bundle/test_tools.py` 的 `PersistenceScan` 里，紧挨既有的 `test_features_clippy_cfgs_and_sqlite_subprocesses_are_hits`。既有拒绝测试与它的断言保留。新增测试在实现之前对 36081f71 的扫描行为为红（该提交的扫描不认识这条例外）：

- `test_hoh_app_empty_tui_acceptance_feature_is_not_a_hit`：白名单是上面那一个对象，且 `hoh-app` 的 features 恰好是 `{"tui-acceptance": []}` 时，扫描通过。改动前因 `features` 命中失败。
- `test_every_other_member_feature_declaration_is_still_a_hit`：其他成员的任意 feature、`hoh-app` 的其他 feature、`default` 列表、`tui-acceptance = ["rusqlite/blob"]`、`tui-acceptance = ["dep:x"]`、可选依赖的隐式 feature，在允许项存在时仍是 `features` 命中。这些变体在改动前已经是命中（既有规则），本测试保持该拒绝。
- `test_a_feature_allow_that_is_not_the_one_entry_is_a_hit`：`feature_allow` 不是这一个对象时，条目本身是命中，并且不放行精确的 features 映射。改动前失败（旧扫描不读这个键）。
- `test_tui_acceptance_cfg_outside_hoh_app_tests_is_a_hit`：`src/` 里的 `cfg`、`cfg_attr`、`cfg!`、`any`/`all`/`not` 嵌套，`build.rs`，其他成员的 `src/` 与 `tests/`，以及 `crates/hoh-app/tests/` 里的 `cfg(not(feature = "tui-acceptance"))`，都是 `tui-acceptance-cfg` 命中。改动前失败（旧扫描不报这个 kind）。
- `test_tui_acceptance_positive_cfg_in_hoh_app_tests_is_not_a_hit`：`crates/hoh-app/tests/` 里的正向 `cfg`/`cfg_attr`/`cfg!`（含 `all` 嵌套）不是命中；与精确的空特性一起时扫描通过。改动前因 `features` 命中失败。
- `test_static_sh_clippies_tui_acceptance_in_dev_and_release`：`static.sh` 在两次工作区 clippy 之后含有上面两条命令；从其中一条删掉 `--features tui-acceptance` 的文本不再通过该检查。改动前失败（脚本里还没有这两条）。

另外在真实树上运行 `python3 scripts/product/persistence_scan.py`（特性已声明，退出 0），并在一份加上第二个 feature 的副本上运行（退出非 0）。`bash scripts/check.sh --bundle`、`bash scripts/product/static.sh` 与 `bash scripts/dev/pre-pr.sh` 退出 0。自测不是验收。

## 不变的内容

- 第 1 至 7 条的其余规则不变，包括 rusqlite 特性集合、`cfg(clippy)`、构建脚本、profile、`read_as_data`（CR-019）与 `embedded_markdown`（CR-034）。Persistence 模块之外依然不能打开数据库或执行 SQL。
- 不删除任何需求或 AC，不改 required/degradable，不改 CONTRACT 的架构与交互决定，不改受锁文件，不改 `tests/check-plan.json`，不 relock。
- REQ-036 的句子“成员不声明 Cargo 特性”仍指故障注入：产品钩子是空操作，制造故障的代码只在测试目标里，不靠 Cargo feature 进出生产二进制（CR-006）。`tui-acceptance` 不承载故障注入，产品源码也不以它做条件编译。
- 工作区 clippy（不带该 feature 的 dev 与 release）保留。正式矩阵仍只在将来的 `tui-pty` 检查里运行，本 CR 不运行它，也不写 SKIPPED 占位。

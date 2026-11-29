# CR-045 · 持久化边界扫描：hoh-app 可以声明空的 tui-acceptance 特性

ID：CR-045
状态：APPROVED
批准人：project owner，2026-11-29 批准（选项 A）。独立审查两轮，见“审查记录”
日期：2026-11-28
修订：2026-11-29（审查第 1 轮 CR045-001..007；本分支仍不改受锁文件）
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

  允许项在、而 `hoh-app` 并未声明恰好 `tui-acceptance = []` 时，命中原文是 `feature_allow: hoh-app does not declare exactly tui-acceptance = []`。

- `hoh-app` 的 `packages[].features` 恰好是 `{"tui-acceptance": []}` 时不是命中：值列表为空（不启用任何依赖特性，也不启用其他特性），没有 `default` 键（因此 `tui-acceptance` 不在 `default` 里）。其余仍是今天的 `features` 命中：其他成员声明任何 feature；`hoh-app` 再声明任何其他 feature 或 `default` 列表（含 `default = []` 与 `default = ["tui-acceptance"]`）；`tui-acceptance` 的值列表非空（例如 `["rusqlite/blob"]` 或 `["dep:x"]`）；可选依赖（`cargo metadata --format-version 1 --locked --all-features` 的 `packages[].features` 把它写成隐式 feature，例如 `"q": ["dep:q"]`）。
- `load_metadata` 仍执行 `cargo metadata --format-version 1 --locked --all-features`。依赖特性检查（含 rusqlite 的已知特性集合）在该特性启用的解析结果上看。空列表不打开新的依赖特性；列表一旦非空，同一条 metadata 看得到。
- 任一 workspace 成员的依赖项（普通、dev 或 build；每个成员的 `packages[].dependencies[]`）只要 `name` 是 `hoh-app` 且 `features` 列表非空，就是一条 `features` 命中，原文是 `<成员> <kind> dependency hoh-app features <列表>`（`kind` 缺省时记为 `normal`）。空列表不启用 `tui-acceptance`。名字不是 `hoh-app` 的依赖，其 `features` 列表不归这条规则。
- 任一成员任一 target 上的 `required-features` 非空就是一条 `features` 命中，原文是 `<成员> target <名> kind <kind 列表> required-features <列表>`。唯一例外：`hoh-app` 里 kind 恰好是 `["test"]`、且 `required-features` 恰好是 `["tui-acceptance"]` 的 target。这是登记正式矩阵测试目标的允许方式：cargo 默认构建不含它，追加的 `--features tui-acceptance` clippy 才 lint 它。别的成员、别的 kind（含 `hoh` 二进制和额外的 `[[bin]]`）、或列表不是恰好这一项，都是命中。
- 源码规则（失败即命中，kind 为 `tui-acceptance-cfg`）不再手写 cfg 词法。扫描用已有的 `split_rust`（注释与字面量换成等长空白；raw identifier 读成普通名字），再走标识符 token。没有其他 Cargo feature，所以成员目录下任何 `.rs` 文件里、`crates/hoh-app/tests/` 之外的每一个 `feature` 标识符都是命中（扫描只读成员目录下的 `.rs`；成员外的 `.rs` 进不了产品 target，`#[path]` 与 `include!` 已被拒绝）：别处的 `feature` cfg 要么是死代码，要么是这个特性的另一种写法。该测试目录内，每一个 `feature` token 必须落在一个属性里，该属性的原文去掉全部空白后恰好是 `#[cfg(feature="tui-acceptance")]` 或 `#![cfg(feature="tui-acceptance")]`（仅普通字符串字面量）。其余都是命中，包括 `cfg_attr`、`cfg!`、`any`/`all`/`not` 嵌套、转义（`\x`、`\u{}`）、行续接、raw 字符串、raw identifier、宏参数，以及不在属性里的 `feature` 标识符。对源码文本这是完备的：cfg 文法把 `feature` 读成标识符 token（ConfigurationOption 的 IDENTIFIER），源码里能构成该 cfg 的写法都会留下这个 token。依赖的过程宏在展开之后才发出的 cfg，源码里没有这个 token，仍不在本扫描能判定的范围内（M2T01R-53）。注释和字符串里的这几个字不是标识符，不算。
- 因此产品源码不能用该特性做条件编译。`crates/hoh-app/tests/` 里只放行上面那两个精确属性，是为了保住 CR-028：条件不满足的正式测试不得 `return ok`，也不得留下同 ID 的 SKIPPED 占位。`cfg_attr`、`cfg!` 和反条件都能把测试藏到带该特性的 clippy 看不见的地方，所以不再放行。
- `scripts/product/static.sh` 在现有两次工作区 clippy 之后追加（debug，然后带 `--release`），工作区那两次不带该特性，保留：

  `cargo clippy -p hoh-app --all-targets --locked --features tui-acceptance -- -D warnings`

  `cargo clippy -p hoh-app --all-targets --release --locked --features tui-acceptance -- -D warnings`

  捆绑测试认的是实际会执行的命令行：去掉空白后非空、不是注释、并且出现在第一条 `exit` 命令之前。整行注释掉，或写在 `exit 0` 之后，都算缺失。
- `crates/hoh-app/Cargo.toml` 在本 CR 的实现提交里声明 `[features] tui-acceptance = []`，让规则在真实树上被执行。还没有代码使用这个特性（M4-T07 S3 才会用它登记矩阵测试）。真实树上本扫描的命中数为 0。
- `docs/22-tooling.md` 与 `scripts/product/persistence_scan.py` 的模块文档按上面的规则写明例外和界限。`docs/23-pre-m1-audit.md` 没有“成员不声明 Cargo 特性”这条规则，不改。`docs/02-functional-spec.md` 是生成视图，其中 REQ-036 的那句来自受锁的 `contracts/requirements.json`，本分支不改。
- 受锁的 REQ-036 `decisions[3]` 现文以“全部代码都在 AC-062-05 的受检构建中（成员不声明 Cargo 特性）。”收尾。本分支不编辑 `contracts/requirements.json`。所有者批准提交里把该句整段换成下面这一段（只改最后的括号，故障注入的前半保持原文）：

  `故障注入点是产品代码中的空操作钩子（CR-006，项目所有者批准）：产品对每个钩子的实现什么也不做，制造故障的实现只在测试目标中，由测试在同一进程内传入；产品入口（main 及其调用的一切）只使用空实现，没有环境变量、命令行参数或配置文件能换掉它。产品二进制中没有能产生故障的代码；全部代码都在 AC-062-05 的受检构建中（成员不声明 Cargo 特性，CR-045 的 hoh-app 空 tui-acceptance 特性除外；带与不带该特性的构建都受 clippy 检查）。`

## 影响

- 只有 `hoh-app` 的这一个空特性可以通过 `packages[].features` 扫描。它不在默认构建里，也不打开依赖 API。
- 产品源码里不能出现 `feature` 这个标识符，测试目录里只能出现上面那两个精确属性，所以 `hoh` 二进制与库的源码不能随该特性改变。已知界限：依赖的过程宏展开后才发出的 cfg 看不到（M2T01R-53）。
- 成员不能靠给名为 `hoh-app` 的依赖（普通、dev 或 build）写非空 `features` 来打开它，也不能靠 `required-features` 把任意 target 移出默认构建。唯一允许的 `required-features` 是 `hoh-app` 的 kind 为 `test`、列表恰好 `["tui-acceptance"]` 的 target，用来登记正式矩阵测试目标。
- 特性背后将来只会出现在 `crates/hoh-app/tests/` 的代码，由追加的两次 clippy（`-D warnings`，dev 与 release）lint。这两次只编译和 lint，不运行带 TEST id 的矩阵，也不写正式 test-results。工作区那两次不含该特性的 clippy 保留。
- 检查计划的 `static` argv 不变。metadata 命令仍是 `cargo metadata --format-version 1 --locked --all-features`。
- 本 CR 放宽了一条门禁，不满足 CR-003 D1 第 3 条，须由项目所有者批准，不能由 CTO 依预授权批准（docs/21；先例 CR-019、CR-034）。批准提交要做、本分支不做的 relock：
  1. 把本 CR 的 `状态：` 改为 APPROVED，`批准人：` 写所有者与批准日期（docs/21 机械步骤 1；`tools/baseline.py relock` 对非 APPROVED 的 CR 报错退出）。
  2. 按上面的原文改 `contracts/requirements.json` 的 REQ-036 `decisions[3]`。
  3. `python3 tools/gen_spec_views.py`（`docs/02-functional-spec.md` 是生成视图，随这一步更新）。
  4. `python3 tools/baseline.py relock --cr docs/cr/CR-045-tui-acceptance-feature.md`。
  5. `bash scripts/check.sh --bundle` 后提交。

## 验证

自测，不是验收。

第 1 轮在 36081f71 上并不是“每条新测试都是红的”。`tests/bundle` 里当时的 7 项 PersistenceScan 测试，5 项失败、2 项通过：通过的是 `test_every_other_member_feature_declaration_is_still_a_hit`（那些声明本来就是命中）和既有的 `test_features_clippy_cfgs_and_sqlite_subprocesses_are_hits`。`test_static_sh_clippies_tui_acceptance_in_dev_and_release` 里，真实脚本子测试失败，删掉 `--features tui-acceptance` 的变体子测试通过（它测的是检查函数，当时脚本里还没有这两条命令）。日志：`.hoh-dev/self-tests/cr045/red-bundle-tests.log`（退出码 1）。上一版本节把“每条新测试都是红的”写成事实，那个说法不对。该轮实现提交 81fefd78 上，同一组测试为绿（`.hoh-dev/self-tests/cr045/green-bundle-tests.log`，退出码 0），`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`bash scripts/check.sh --bundle`、`bash scripts/product/static.sh` 与 `bash scripts/dev/pre-pr.sh` 退出码 0。

本轮（CR045-001..007）先改测试，再在未改扫描的 81fefd78 上跑。日志 `.hoh-dev/self-tests/cr045/fix1-red-bundle-tests.log`：11 项，退出码 1，25 处失败。失败原因都是扫描退出码 0、`status` 为 PASS、命中为空（或 static 检查返回空问题列表），与审查给出的绕过一致：

- `src/`：`\x2d`、`\u{2d}`、`\u{74}`、行续接 `"tui-\\\nacceptance"`、`cfg![feature = $f]`、裸 `fn feature()`。
- `crates/hoh-app/tests/`：`cfg_attr(..., cfg(any()))`、经 `cfg_attr` 的 `cfg(false)`、`cfg_attr(..., ignore)`、`if !cfg!(feature = "tui-acceptance") { return; }`、`cfg_attr(..., allow(dead_code))`、`cfg!`、`all(unix, feature)`、`all(not(debug_assertions), feature)`、raw 字符串、裸标识符。其中 `cfg_attr` 放行与 `cfg!` 放行是原先 `test_tui_acceptance_positive_cfg_in_hoh_app_tests_is_not_a_hit` 断言为允许的两种写法；CR045-002 决定它们是命中，那两条断言已改成期望命中，并在测试注释里写明。同一函数体里原先的 `any`/`all` 嵌套同样改为期望命中。
- `tests/` 里的 `r#feature` 在 81fefd78 上已经是命中（旧扫描的 `\bfeature` 能配到 raw identifier 内部），该子测试在红跑里通过。新规则也命中它，因为属性不是那两个精确形式。它不是旧代码漏掉的绕过。
- `hoh-client` 对 `hoh-app` 的 dev、normal、build 依赖写 `features = ["tui-acceptance"]`。
- `required-features` 写在 `hoh` 二进制、额外的 `[[bin]]`、带第二个特性的 `hoh-app` 测试 target、以及其他成员的测试 target 上。恰好 `["tui-acceptance"]` 的 `hoh-app` 测试 target 在红跑里已经通过：旧扫描不读 `required-features`，精确 cfg 又被放行。
- `static.sh`：把特性 debug 命令整行注释掉，或在它前面插入 `exit 0`。真实脚本与“删掉 flag”两个子测试在红跑里通过。
- `test_stale_feature_allow_entry_is_a_hit` 在红跑里通过：过期允许项的命中原文本来就有，缺的是测试。

实现之后同一组 11 项为绿：`.hoh-dev/self-tests/cr045/fix1-green-bundle-tests.log`（退出码 0，1.869s）。`PersistenceScan` 全类 52 项为绿：`.hoh-dev/self-tests/cr045/fix1-persistence-scan-class.log`（退出码 0）。真实树 `python3 scripts/product/persistence_scan.py`：`.hoh-dev/self-tests/cr045/fix1-real-scan.log`，退出码 0，`files_scanned` 420，`hits` 为空，`status` PASS。既有拒绝测试与它们的断言保留。本提交上的 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`bash scripts/check.sh --bundle`、`bash scripts/product/static.sh` 与 `bash scripts/dev/pre-pr.sh` 的退出码记在同目录 `fix1-fmt.log`、`fix1-clippy.log`、`fix1-bundle.log`、`fix1-static.log`、`fix1-pre-pr.log`；写 CR 时这些检查尚未跑完，不以本文宣称它们已通过。

## 不变的内容

- 第 1 至 7 条的其余规则不变，包括 rusqlite 特性集合、`cfg(clippy)`、构建脚本、profile、`read_as_data`（CR-019）与 `embedded_markdown`（CR-034）。Persistence 模块之外依然不能打开数据库或执行 SQL。
- 不删除任何需求或 AC，不改 required/degradable，不改 CONTRACT 的架构与交互决定，不改受锁文件，不改 `tests/check-plan.json`，本分支不 relock。
- REQ-036 的故障注入决定不变：产品钩子是空操作，制造故障的代码只在测试目标里，产品入口只用空实现，没有环境变量、命令行参数或配置文件能换掉它，产品二进制里没有能产生故障的代码（CR-006）。括号里的“成员不声明 Cargo 特性”在本 CR 落地后不再按字面成立；所有者批准提交按决定一节的原文替换 `decisions[3]` 并 relock。`tui-acceptance` 不承载故障注入。本分支不改这份受锁文件。
- 工作区 clippy（不带该 feature 的 dev 与 release）保留。正式矩阵仍只在将来的 `tui-pty` 检查里运行，本 CR 不运行它，也不写 SKIPPED 占位。

## 审查记录

- 第 1 轮：Claude，会话 `f5cf86c7-fada-4a59-9643-31f4677b2dcf`（attempt `a97ad950`），finding CR045-001..099，候选 `81fefd78`。结论 **PASS**，无 critical/high。
  - medium：
    - 001：cfg 词法在转义、行续接和 `cfg![..$f]` 上放行；
    - 002：`tests/` 里可经 `cfg_attr`/`cfg!` 写出占位；
    - 003：成员可经依赖 features 打开该特性。
  - low：004–007。
  - 处理：全部在 `70be3a6b` 修复。手写 cfg 词法改为按 `feature` 标识符 token 失败即命中；`tests/` 只放行两个精确属性；`hoh-app` 的依赖 features 与 `required-features` 都是命中。
- 第 2 轮：Pi，会话 `01a225ff-fb77-7467-a604-fef876fae9af`（attempt `9076da9c`），只审修复 diff，finding CR045-100..199。结论 **PASS**，无 critical/high/medium。
  - 001–007 确认已修。审查者用 rustc 实测 16 种 `split_rust` 写法，没有可达的绕过。
  - low：
    - 101、104 已在 `811c43dd` 改正：批准步骤补上状态翻转，措辞改为“成员目录下任何 `.rs` 文件”；
    - 102、103、105、106 交 M4 low 包。
- 批准：项目所有者于 2026-11-29 选择 A。批准提交按“影响”一节的步骤 1–5 执行：
  - 状态、批准人；
  - REQ-036 `decisions[3]` 按“决定”一节的原文替换；
  - `gen_spec_views`；
  - relock 到基线第 35 版，即 CR-044 第 34 版之后；
  - bundle。


# CR-068 · 显示宽度独立为 no_std crate hoh-width

ID：CR-068
状态：APPROVED
批准人：项目所有者，2026-12-19（DC-T07S4B2 Amendment 6 的选项 A）；CTO（主会话）起草。
日期：2026-12-19
基线：起草于 `main` 6f4be01e8 之上的 T07 分支（`task/M4-T07-s4b2`，HOH-BASELINE-1.1 revision 47）。本 CR 不改受锁文件（CONTRACT.md 不列 crate 名）。执行 `python3 tools/baseline.py relock --cr docs/cr/CR-068-hoh-width-crate.md`，只把本文件登记进锁，得到 revision 48。合入前若 `main` 的锁已变化，在 `main` 之上重做 relock。relock 后本文件的 sha256 进入 `contracts/baseline-lock.json`，文本不再修改。
关联：REQ-015（AC 与 TEST-015-xx 编号不变）；M4-T07 S4b-2；DC-T07S4B2 Amendment 6、7（`.hoh-dev/m4t07/dc-m4t07s4b2.md`）；CR-048（最后一列例外）；ADR-031（客户端 crate 边界）。

## 背景

`hoh-client` 的 `width` 模块计算终端显示宽度。它使用四条终端路径的实测宽度表，求出交集，再做布局。REQ-015 要求宽度只来自这些表。客户端的其他代码不能改变宽度结果。

S4b-2 的四轮独立审查都找到了新的越界方式，越界的代码可以绕开这一要求：

- 宽度函数调用模块外的 `crate::` 项；
- 函数体里为宽度类型写固有 impl；
- 共享常量；
- 可选 feature；
- Cargo feature 合并。

先后加过五类防护：源码文本、名字表、no_std 镜像 crate、MIR 文本比对和签名扫描。每一类都只能从模块外部证明"没有东西越过同一个 crate"，每一轮都有防护没有建模的越界方式。根因是宽度模块和非宽度代码共用一个 crate：命名空间、固有 impl 的位置、宏与 prelude 以及 feature 集都是共用的。

编译器只在 crate 边界上提供这种证明：

- crate 不能引用依赖它的 crate 的项；
- 它的类型的固有 impl 只能写在它自己内部；
- 它的依赖由它自己的 Cargo.toml 决定；
- 在 `#![no_std]` 下，它无法使用 std 的 env、fs、io、process、time。

## 决定

1. **新增第五个 crate `crates/hoh-width`**（不发布）。
   - 它是叶子 crate：`#![no_std]` + alloc，`#![forbid(unsafe_code)]`。
   - 它没有 build script，没有 feature，不依赖任何工作区 crate。
   - 普通依赖只有 serde、serde_json、unicode-segmentation，按 no_std/alloc 方式声明。
   - 内容为原 `hoh-client` 的 `width` 模块，以及宽度类型的 serde 实现（孤儿规则要求它们在同一 crate）。

2. **`hoh-client` 依赖 `hoh-width`，并以 `pub use hoh_width as width;` 保持公开路径。**
   - `hoh_client::width::…` 的所有使用处不变。
   - 生产交集的缓存仍留在 `hoh-client`。
   - 除 `hoh-client` 外，没有产品 crate 直接依赖 `hoh-width`。

3. **`docs/04-architecture.md` 第 5 行改为五个 crate。** 原文：

   > Rust 模块化单体，四个crate：hoh-core（…）、hoh-agents（…）、hoh-app（…）、hoh-client（…；不依赖 hoh-app，见 ADR-031）。

   改为：

   > Rust 模块化单体，五个crate：hoh-core（…）、hoh-agents（…）、hoh-app（…）、hoh-client（…；不依赖 hoh-app，见 ADR-031）、hoh-width（终端显示宽度：实测宽度表、交集与布局；`#![no_std]`+alloc 的叶子 crate，不依赖任何工作区 crate，只被 hoh-client 依赖，见 CR-068）。

   括号内其余文字不变。

4. **检查改由编译器事实承担。** 细则见 DC-T07S4B2 Amendment 7 的 W1–W8。
   - crate 根属性、Cargo.toml 形状、依赖闭包，以及产品构建中解析出的 feature（防 Cargo feature 合并）都固定下来。
   - dep-info 只列本 crate 源码和四张表，没有环境变量依赖。
   - 公开 API 不接受行为：不接受泛型、`impl Trait`、`dyn`、函数指针或闭包，采用默认拒绝。没有 static。
   - 宽度预言 crate（`tools/width-oracle`）在全部 feature 下都不依赖 `hoh-width` 或任何产品 crate。
   - 新增的每条检查都要用植入的反例证明它会失败。

5. **下线**以下内容，它们原本只为在共用 crate 中证明隔离：
   - no_std 镜像 `tools/width-nostd`（含 `width_digest`）；
   - MIR 比对（E1）与签名扫描（E2）；
   - 镜像专用规则 T1–T6；
   - 宽度模块的 std 与工作区白名单（G1/G2）。

   其中任何一条检查，若有意图不被 W 规则覆盖，就随代码迁移，不删除。

6. **测试只迁移，不放宽。**
   - 宽度行为的断言随代码迁到 `hoh-width`，期望值不变。需要 `cfg(test)` 构造入口的测试，迁为 `hoh-width` 的单元测试。
   - `ui_glyph_inventory` 增扫 `hoh-width` 的 MIR，G6 的来源断言随路径迁移，不减少样本。
   - `static.sh` 的扫描以最严格的类别覆盖 `crates/hoh-width`。
   - `tests/check-plan.json` 不改：`unit` 检查用 `cargo test --workspace`，自动包含新 crate。

## 不变的内容

- REQ-015 的需求、AC、TEST 编号与通过条件；
- CR-048 的最后一列例外，`ADOPTS_LAST_COLUMN_EXCEPTION` 仍为 false；
- 四张宽度表的内容；
- 产品二进制名与对外行为；
- 受锁文件。

## 验证

- **修复 4b 的自测（先红后绿）**：
  - W1–W5 的每条检查先在当前树上失败，拆分后通过；
  - 每条检查有一个植入反例被拒绝；
  - 迁移后的宽度测试全部通过，`ui_glyph_inventory` 整组通过；
  - `scripts/dev/pre-pr.sh` 全部通过。
- **负责人检查**。
- **最终一轮独立审查**：使用新会话的 Claude 与 Codex。本 CR 文本与负责人提交由非 Claude 一半审查。若审查要求修改本 CR，另立 CR，不改本文。

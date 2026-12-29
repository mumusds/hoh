# CR-071 · CR-028 的 F13 第 6 行改为真实生产者的身份

ID：CR-071
状态：APPROVED
批准人：CTO 依 CR-003 D1 预授权，2026-12-29（独立 Review 会话 64bd372a-9a00-47b6-afc1-57169ff3b381，agy，PASS；其两项 medium 与两项 low 已改入）。审查记录 `reports/reviews/M4-T04-evidence.md`
日期：2026-12-29
类别：CR-003 D1 第 1 条（修正规格内部的不一致）。不改 AC、场景、检查、门禁、阈值或产品
基线：`main` e7fa876b0 之上的 `task/M4-T04-evidence`。不改任何受锁文件，本 CR 经 `python3 tools/baseline.py relock --cr` 登记，此后文本不再修改
关联：REQ-013，AC-013-01、AC-013-02、AC-013-04；CR-028 的 REQ-013 一节

## 问题

CR-028 的 REQ-013 一节同时要求两件事：

- F13 的事件“均经产品writer提交，spec/candidate/证据真实引用由其生产者建立”；
- F13 表第 6 行（`evidence.recorded`，R1 / I1）的身份为 null。

产品只有一个写入 `evidence.recorded` 的地方（`crates/hoh-core/src/persistence/evidence.rs`），它要求一个 Attempt：`contracts/sql/001_initial.sql` 的 `evidence.attempt_id` 是 `NOT NULL`，该 Attempt 还须属于同一 Run、角色为 qa 或 reviewer。所以真实生产者写不出身份为 null 的第 6 行，两项要求不能同时成立。

## 决定

1. F13 第 6 行改读为：`evidence.recorded | R1 / I1 | reviewer / A-rev / 无 session | I`，role_epoch 为 1。`A-rev` 是夹具选定的 reviewer Attempt，属于 R1，在前置事件（seq ≤ L）中建立，因此不增加编号 1..12 的事件。
2. CR-028 的过滤器表按这一身份读作增加下列行（表内为项目路由的 Project / Iteration / Agent 完整 seq，按表中 1..12 的标签）：

| 过滤器 | Project完整seq | Iteration完整seq | Agent完整seq |
|---|---|---|---|
| A-rev / reviewer / reviewer epoch1 / A-rev+epoch1（各单独或其交集） | [] | [6] | [] |
| role_epoch=1（单独） | [] | [2,6] | [3,4,11] |
| R1+role_epoch=1 | [] | [2,6] | [3,4] |
| R2+role_epoch=1 | [] | [] | [11] |
| R2+reviewer；A-rev 或 reviewer 与任一 session 的交集 | [] | [] | [] |

3. `A-rev` 属于 R1，所以它与 R2 或 I2 的组合是跨 Run 的非法查询，按 CR-028 §2 拒绝，不是空集。
4. 其他行、层、并集不变。“refs 不赋予身份”也不变：第 6 行的身份来自记录证据的 Attempt，不来自它的引用。
5. CR-028 是已锁定的记录，正文不改；读 F13 表第 6 行和过滤器表时以本 CR 为准。

## 影响

- `contracts/requirements.json`、`contracts/acceptance-scenarios.json`、检查计划、阈值和产品代码都不改。AC-013-01 列出的 Project、I1、A1 集合不受影响。
- AC-013-02：`crates/hoh-app/tests/m4t06_s2.rs` 的 `test_013_02_f13_pages_match_the_table` 断言第 6 行的真实身份和决定 2 的各行。跨 Run 的非法 Attempt 由同一文件的既有非法查询用例覆盖。
- AC-013-04：`crates/hoh-client/src/timeline/tests/persisted.rs` 用真实 writer 产生的事件，已是 `A-rev`。`crates/hoh-client/src/timeline/tests.rs` 中手写的合成行仍是无身份的，它只检查折叠规则，不代表生产者。

## 未纳入

- CR-028 在过滤器表之后写的 Timeline 范围过滤（`after_seq`、`before_seq`、`watermark`）在 TUI 中的入口，不在本 CR 内。

## 验证

- `cargo test -p hoh-app --locked --test m4t06_s2 test_013_02_f13_pages_match_the_table`
- `python3 tools/baseline.py verify`、`bash scripts/check.sh --bundle`

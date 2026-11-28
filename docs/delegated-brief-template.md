# 委派开发者简报模板

输入以 `[HOH_DELEGATED_TASK]` 开头，写明 Role: developer、任务切片、工作树与分支、唯一写者、基线提交、
允许和禁止的改动、所需规格、测试与日志目录、预算和停止条件。只执行委派范围，不启动全局 bootstrap、不推进全局台账。

正式 integration 只经 `m4measure exclusive`（formal integration only through m4measure exclusive）。未包装调用只跑
debug，release 非 FAIL 行为 SKIPPED，退出 78；已有失败退出 1。普通开发测试沿用测试槽与共享测量锁，不启动正式测量。
生命周期修改由主会话安排两份独立审查。结果逐项列出改动、红绿与回归命令、退出码、日志路径、未完成项，并标明“自测，非验收”。

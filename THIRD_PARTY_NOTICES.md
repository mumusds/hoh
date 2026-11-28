# 来源、许可与再分发

本包的产品规格、工具代码、Prompt、Skill和模板为本次整理的原创实现，按根目录MIT许可使用。没有将第三方项目完整代码或Skill全文换名打包。

HoH理论来源为Harness-of-Harness论文及官方项目；HoH-lite自身子目录许可与仓库根许可不同，复用其代码时必须保留对应Apache-2.0条款/NOTICE，不能只看根LICENSE。该说明为工程来源记录，发布前仍需核对实际取用版本。

Codex、Claude Code、Pi及其模型服务不由本包再分发；安装与使用遵循各自条款。Grok Build、DeepSeek Harness、Pi Open TUI仅作交互和架构研究参考。Matt Pocock Skills作为方法参考，内置的是HoH原创requirements/decision-map等Skill，不声称原版Wayfinder已经无人值守化。

Pi三个扩展由安装脚本从其包源安装固定版本，保留各自许可证，兼容性需真实测试；npm依赖、Rust crate、Web资源由正式产品生成SBOM及第三方notice。不得把模型服务或上游项目Logo、商标、字体文件纳入本包。

完整原始资料及核验边界见research/SOURCES.md。文中项目名用于识别研究对象，不代表官方背书。正式发布仍需检查HoH名称、crate和可执行文件的重名情况。

## Unicode 字符数据（tests/fixtures/terminal-width/ucd/16.0.0/）

终端宽度语料（CR-028 §4 第1条）由仓库内锁定的 Unicode 16.0.0 数据生成：`UnicodeData.txt`、`emoji-variation-sequences.txt` 与 `emoji-test.txt` 各自从 unicode.org 经 https 取回一次后逐字节提交，版本、来源 URL 与 sha256 记在 `tests/fixtures/terminal-width/manifest.json`。这些数据文件由 Unicode, Inc. 按 Unicode License v3 发布；下方许可文本取自 https://www.unicode.org/license.txt （与数据文件同次取回，原文照录，未取自数据文件头），其 sha256 同样记在该 manifest 中。

```text unicode-license
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2026 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

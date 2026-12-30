# 离线词典数据说明与开源致谢

`assets/lexicon/ecdict_core.tsv.gz` 是由 `scripts/build_ecdict_core.py` 从 **[skywind3000/ECDICT](https://github.com/skywind3000/ECDICT)**（`ecdict.csv`）筛选整理生成的精简高频与考试核心词表，涵盖牛津 3000、柯林斯 1–5 星、中高考、四六级、考研、雅思、托福、GRE 及 BNC/COCA 高频词（精确 **29,146** 个词条）。

完整版 ECDICT SQLite 数据库（约 340 万词条）可通过应用内「成长与设置」一键下载官方 Release 包 `ecdict-sqlite-28.zip` 并在本地只读挂载，不包含在本仓库内。

## 扩展词库例句中文译文资产（`example_translations.json`）

`assets/lexicon/example_translations.json` 为本仓库维护的静态离线中文译文映射表，英文原句全部取自仓库自有角色扮演剧本（`assets/curriculum/roleplay_scenarios.json`），中文译文经逐句人工撰写与审核后随二进制静态编译分发，不依赖运行时机器翻译；该资产随本仓库主许可证（LICENSE）一并发布。

## ECDICT License (MIT)

```text
MIT License

Copyright (c) 2017 skywind3000

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

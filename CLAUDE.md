# Harper Plus for Mac

Harper Plus for Mac 是 [Automattic/harper](https://github.com/Automattic/harper) 的非官方改版：桌面端按当前输入法决定是否检查，并加入能解释每处修改原因的 AI 语法检查。本仓库独立维护。

`AGENTS.md` 是上游的说明。有了本文件，它不会自动读入。改代码前先读其中和改动有关的章节。两者冲突时以本文件为准。为了减少每月同步的冲突，不改上游自带的说明文件。

写代码前先读账号技能 `maple-dev-rules`，读不到就告诉协调者。

## 隐私和数据安全（硬规则）

- 仓库是公开的：不提交密钥、令牌、签名私钥、邮箱、本机路径、客户名称和文件、个人词典或配置。测试只用编造的数据。
- AI 密钥由使用者自己填进 Harper 自己的钥匙串条目。不进配置、日志、进程间通信和仓库。换服务地址不沿用旧密钥。
- 不读取、不共用其他应用的钥匙串记录。
- 当前输入法没有勾选时：清掉标线、关闭弹窗、不读取文本、不发 AI 请求。密码框永远不读。
- 按输入法勾选决定是否检查，不改成“判断文本是不是英文”。
- 写回别的应用前，核对进程、输入框、原文、选区、输入法和键入状态，不能确认就取消。不发回车、换行、制表符，失败不盲目重试。
- 测试不启动使用者正在用的 Harper，不读写真实配置和钥匙串。测试只写临时目录，钥匙串用内存替身，界面实测只在虚拟机，AI 用模拟服务器。
- 不推 upstream，不向官方提 PR。`gh` 命令带 `-R OA-Creation/harper-plus`。
- 发版、花钱、对外发言、删除文件或分支，先得到仓库所有者确认。

## 代码约定

- 只格式化改动过的文件，Rust 用 `rustfmt --edition 2024 <文件>`；`mod.rs`、`lib.rs`、`main.rs` 会连带改子模块，格式化后用 `git diff --stat` 核对。不跑会改到无关文件的整仓格式化（`just format`）。
- Rust 条目默认私有，需要跨模块时用 `pub`，不用 `pub(crate)`、`pub(super)`、`pub(in ...)`。
- diff 尽量简单：不做任务以外的改动，不写多余注释，尽量少加状态。
- 行为修复和结构重构分开提交。
- 测试入口在 `justfile`（`just --list`）。常用：`just check-rust`、`just test-rust`、`just check-desktop`、`just test-desktop-macos`。
- 不为了变绿而跳过、删除或放宽测试和检查。

## PR、合并和审查

- 全部 PR 以 `master` 为目标，不叠 PR。
- 普通 PR 压缩合并。每月同步上游的 PR 必须用 merge commit。
- 本仓库没开自动合并和合并队列，不要为此改仓库设置。
- 合并用 `scripts/harper-plus/merge-pr.sh`，不点网页按钮，也不直接调用合并接口；它会拦住没在本机对最终提交跑过 macOS 检查的 PR。合并后跑 `scripts/harper-plus/macos-check.sh master`。
- 任务要求先给所有者看的，以及影响数据、隐私、费用的取舍，先问所有者。
- 普通 PR 由写代码的线程调用 `.claude/agents/reviewer.md`：把任务单和 `git diff origin/master...HEAD` 存成两个临时文件，只给路径，不附自己的解释。审查结果原样贴进 PR。
- 写回别的应用也算高风险 PR。
- 界面改动在审查前用 `.claude/agents/ui-check.md` 对样稿，做法见 `.claude/rules/ui.md`。

## 分主题细则

下面的文件在读写匹配路径时自动读入。用 shell 命令改文件或做规划时不会触发，需要自己读。

| 文件 | 内容 |
| --- | --- |
| `.claude/rules/desktop.md` | 桌面端和 AI 检查的产品规则 |
| `.claude/rules/ui.md` | 界面改动怎么对样稿 |
| `.claude/rules/ci.md` | CI 和 macOS 检查 |
| `.claude/rules/release-and-sync.md` | 发版和每月同步上游 |
| `.claude/rules/linting.md` | 写检查规则和性能要求 |

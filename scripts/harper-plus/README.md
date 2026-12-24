# Harper Plus 本机脚本

## 本机 macOS 检查和合并

日常不用 GitHub 的 macOS 机器。PR 和合并后的 master 都在维护者的 Mac 上跑 `just test-desktop-macos`（格式、Clippy、编译和桌面端测试），其他检查在 GitHub 的 Linux 机器上跑。

```sh
scripts/harper-plus/macos-check.sh 123      # PR 编号，在 Mac 上运行
scripts/harper-plus/merge-pr.sh 123 squash  # 同步上游的 PR 用 merge
scripts/harper-plus/macos-check.sh master   # 合并后，在 Mac 上运行
```

- 从最新 master 的工作区运行。需要 `mac-ci-turn`、`just`、最新的稳定版 Rust 和已登录的 `gh`。脚本自己会走 `mac-ci-turn`，外面不要再套一层。
- 脚本把 PR 最新提交合进当前 master，在 `~/.cache/harper-plus-macos-check` 的独立工作区里检查，不动当前工作区。测试使用空的临时主目录，不读真实的 Harper 配置。
- 结果以 `macOS (local)` 状态记在被检查的提交上，显示在 PR 的检查列表里。PR 有新提交就要重跑。文件内容和 Rust 版本都与上次通过时相同则直接记为通过，所以合并后的 master 通常不用重新编译。
- `Local macOS Check` 工作流给还没有结果的提交标上“等待”。
- 仓库没有分支保护，所以一律用 `merge-pr.sh` 合并，不点网页上的合并按钮。它要求最新提交的本机 macOS 检查和 GitHub 检查全部通过，否则拒绝合并。每个 PR 必跑的 GitHub 检查按名字列在 `require-checks.sh` 里（发版脚本也用它），缺一项也拒绝；增删或改名这些检查时同步改列表。
- 脚本拒绝运行来自 fork 的 PR。不要在本仓库安装自托管 runner：仓库公开，外人的 PR 可能借此在 Mac 上执行代码。

## Harper Desktop 虚拟机验收

在维护者的 Mac 上从仓库根目录执行。需要 Tart、Xcode、黄金镜像和它的 SSH 私钥，以及本地构建的 Apple Silicon 应用。先在仓库外准备 Python 环境。所有下载串行进行。

运行前设置两个环境变量，缺一个脚本就停止。具体值只保存在本机，不写进仓库。

| 变量 | 填什么 |
| --- | --- |
| `HARPER_VM_SSH_KEY` | 能登录黄金镜像 `admin` 用户的 SSH 私钥文件路径 |
| `HARPER_VM_IMAGE` | 黄金镜像的 Tart 名称（`tart list` 可查），每次从它克隆临时虚拟机 |

```sh
export HARPER_VM_SSH_KEY="<私钥文件路径>"
export HARPER_VM_IMAGE="<黄金镜像名>"
export VM_PYTHON="$HOME/.venvs/harper-vm/bin/python"
mac-ci-turn --build bash -ec 'uv venv --python 3.13 "$HOME/.venvs/harper-vm" && uv pip install --python "$VM_PYTHON" vncdotool==1.2.0'
app="$PWD/harper-desktop/src-tauri/target/debug/bundle/macos/Harper Plus for Mac.app"
name="harper-test-$(date +%Y%m%d-%H%M%S)"
mac-ci-turn --vm --vm-name "$name" ./scripts/harper-plus/vm-acceptance.sh "$name" "$app"
```

默认冒烟用临时克隆，在客体中预置旧配置、让菜单栏时钟显示秒数并关掉屏保和休眠（黑屏或画面静止时 VNC 截图会超时），复制并运行 Harper，检查进程，保存 `smoke.png` 后关机删除。核对截图中 Harper 的引导页。每次使用新名字。脚本只清理自己成功克隆的实例。退出、Ctrl-C 或 SSH 失败也会触发清理，机器断电等情况需核对调度器和残留克隆。

### 完整验收

在交互终端运行最后一行并追加 `--full`。按提示逐项操作。截图保存在脚本打印的临时目录，用图片查看器检查 `current.png`。每次输入一条命令，按回车后等待截图刷新。

| 输入 | 客体中的动作 |
| --- | --- |
| `shot` | 等待并重新截图 |
| `click 200 300`、`move 200 300` | 用截图像素坐标点击或悬停 |
| `scroll down`、`scroll up` | 滚动一步 |
| `key alt-a backspace` | 顺序发送组合键、单键。Tart 的 VNC 里 `alt-` 是 Command，`meta-` 是 Option |
| `type abc`、`paste http://127.0.0.1:18761` | 逐键输入或通过客体剪贴板粘贴。`type` 输入 `:` 会变成 `;`，要用 `key shift-;` 或 `paste` |
| `local`、`ai`、`pinyin` | 逐键输入指定样例，不按回车 |
| `open ax`、`open text`、`open harper` | 打开辅助功能、TextEdit、Harper |
| `open wechat`、`open chrome`、`open claude`、`open discord`、`open code` | 打开官网下载页 |
| `open field` | 在 Chrome 中打开客体本地的空文本框 |
| `pass 观察结果`、`fail 具体原因`、`skip 原因` | 保存本项截图和判定到 `report.txt`，进入下一项。`skip` 记为“未验证”（未测） |

1. 在引导页完成设置，在 Harper 通用页确认美式英语、300 毫秒和仅 ABC 勾选。首次保存后脚本核对这些字段和全部 33 个合成集成的 ID、顺序及开关。不要直接改配置来触发保存。
2. 仅在客体系统设置界面授予 Harper 辅助功能权限，确认服务运行。通过 `open wechat` 下载安装微信输入法并启用。授予权限要输入虚拟机的管理员密码，脚本没有免密码的做法。不知道密码时不要猜，也不要绕过权限：划线、弹窗、“全部修复”和写回（`wechat` 到 `alternative` 各项）都用 `skip 原因` 记“未测”。其他需要未知密码的操作同样记录阻塞。关闭 TextEdit 自带的自动纠错和拼写标线，使用空白纯文本文档。切微信输入法后用 `pinyin`，截图需同时显示候选窗和未提交拼音，检查没有 Harper 红线。
3. 切回 ABC 并清空，输入 `local`。逐个核对 has、a、i、recieve。保持原文，取消勾选 ABC 后回到文档检查标线消失，再勾选并检查恢复。
4. 只在客体中选 Anthropic，先设置地址 `http://127.0.0.1:18761`，确认后填测试占位词 `fixture`，模型选 `claude-haiku-5-5`。不使用真实凭据。输入 `ai`，确认 go 和 meet 都有标线。悬停 go，核对 went 和 “Use the simple past (一般过去时) after "Yesterday".”。脚本检查 Messages 路径、请求头、模型和正文。点建议（只改 go），再恢复原句验证 Fix all 预览（go → went、meet → met，各带原因）、取消、重新预览并确认。
5. 在 TextEdit、Chrome（`open field`）、Claude、Discord 分别输入 `local`，点 receive。确认没有提交、没有新增换行，输入 `pass no-submit 观察结果`。Chrome 专用表单记录原文、修改及回车或提交事件。其他应用人工检查未发送状态。只用隔离测试环境，勿登录个人账户或发送消息。无法安装或使用时输入 `skip 原因`。VS Code 单独选测，不能代替 Claude。

对单处修复、取消、确认及各应用写回，在提交 `pass` 前保持编辑区聚焦。脚本先截图，再在客体内核对前台应用的实际 bundle ID，全选复制核对完整文本（含末尾换行）。任一自动核对失败会覆盖手工通过判定。全部完成后若有失败项或必测项未验证则以非零状态退出。截图和报告仅保存在本地，勿在观察结果中输入敏感内容。

## 编测试版

测试版的名字带“测试版”和版本号，在访达、程序坞、窗口标题和系统设置里都能和正式版分清。两者的应用标识相同，设置、词典、密钥和开机启动项通用，一次只能运行一个。打包时覆盖名字和版本号，不要改配置文件：

```sh
version=3.4.9999-trial.4
pnpm exec tauri build --no-sign --target aarch64-apple-darwin --bundles app --config "{
  \"productName\": \"Harper Plus for Mac 测试版 $version\", \"version\": \"$version\",
  \"bundle\": {\"createUpdaterArtifacts\": false}}"
```

开机启动开着时，启动项指向最后一次打开的、装在“应用程序”文件夹里的那个。发版脚本只接受不带后缀的名字。测试版不会在应用内更新，否则装上的正式版还会留着测试版的文件名；换正式版要自己安装。

## Harper Plus for Mac 发版

在仓库根目录执行。脚本使用 Apple Silicon 的 macOS 构建机、`mac-ci-turn`、Harper 开发工具、Python 3、Xcode 和已登录的 GitHub CLI。将 `origin` 指向 OA-Creation/harper-plus，`upstream` 指向 Automattic/harper。

### 版本编号

第一版为 **3.4.1000**。保留 `tauri.conf.json` 的上游基础版本 `M.m.p`，打包时将应用版本覆盖为 `M.m.(1000 + 100 × p + n)`。同一上游版本的发布序号 `n` 从 0 到 99。GitHub 标签使用 `plus-v` 前缀，清单和应用使用相同的纯数字版本。

| 上游 | 首次发布 | 下一次修订 |
| --- | --- | --- |
| 3.4.0 | 3.4.1000 | 3.4.1001 |
| 3.4.1 | 3.4.1100 | 3.4.1101 |
| 3.5.0 | 3.5.1000 | 3.5.1001 |

Tauri 使用 SemVer 比较更新版本，`3.4.0-plus.1` 会低于 `3.4.0`。脚本从远程 Plus 标签计算下一个版本。基础版本回退、序号耗尽或拟发布版本与现有上游标签重复时，脚本停止发布。

### 构建与签名

应用名写在 `tauri.macos.conf.json`，打包时自动合并，官方的 `tauri.conf.json` 不用改。

```sh
python3 scripts/harper-plus/next-version.py
scripts/harper-plus/release-macos.sh --dry-run 3.4.1000
```

使用本机 Developer ID 签名，更新私钥保存在 `~/.config/harper-plus/updater.key`，权限为 600。配套的 `.pub` 必须与 Tauri 配置一致。dry-run 不公证、不发布，但会用签名证书给应用签名、联网取时间戳，并用更新私钥给更新包签名。钥匙串可能弹窗询问能否使用证书，没人点就会一直等。它还会只读查一次公证配置。Gatekeeper 可能提示 `Unnotarized Developer ID`。更新包、签名和清单位于 `target/harper-plus/plus-v3.4.1000/`。

正式发布前，先对最新 master 跑 `macos-check.sh master`，并等 GitHub 检查全部通过。脚本在编译前核对这两项、签名证书和公证配置，缺一项就停下，没有跳过开关。

正式发布时，在干净的最新 master 上将 `--dry-run` 改为 `--publish`，并使用计算出的版本号。发版说明取自 `docs/harper-plus/release-notes-<版本>.md`（去掉文件头和标题），里面还写着“草稿”或有相对链接就停下。没有这个文件时用 GitHub 自动生成的说明。脚本通过 `moments-notary` 提交公证、装订票据并验证 Gatekeeper，再为最终包签名，向本仓库上传草稿并发布为最新版本。只支持 `darwin-aarch64`。

发版机须安装 `minisign` 和 `cargo-about`（`cargo install --locked cargo-about --features cli`，用 0.9.3 验证过）。打包时 `third-party-licenses.py` 按锁文件生成全部 Rust 和 npm 依赖的许可汇总，放进应用。遇到 `about.toml` 或脚本里没列的许可就停下，确认可用后再加。脚本用应用内置公钥验证清单签名和压缩包，核对包内版本、标识、更新 URL 与平台。发布前回下载草稿的三份资产，逐字节比较并重新验签。任一步失败保留草稿，停止发布。用同一版本号重跑：没发布就接着用草稿，已经发布（例如发布后断网）就下载核验后正常结束。

`just test-desktop-release` 用假的 Apple 工具和假的 GitHub 测试这些步骤，不联网，也不用真实密钥。

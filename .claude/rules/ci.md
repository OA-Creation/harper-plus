---
paths:
  - ".github/**"
  - "justfile"
  - "scripts/**"
---

# CI 和 macOS 检查

- Just Checks 只对目标为 `master` 的 PR 触发。
- `binaries.yml` 和 `vscode_plugin.yml` 只在推送发版标签时打包。`master` 有新提交时，上一个提交没跑完的检查自动取消；标签的运行不会被取消。不要重跑旧 `master` 提交的检查，否则会取消最新提交正在跑的检查。
- 能在云端 Linux 验的先在云端验。macOS 代码在本机 Mac 上用 `scripts/harper-plus/macos-check.sh <PR 编号>` 编译和测试，结果以 `macOS (local)` 状态记在提交上；真实输入框和钥匙串弹窗只能在虚拟机验证。
- 本地 Mac 只做编译、单测和虚拟机检查，走 `mac-ci-turn`（全机 3 个槽）。
- 日常不用 GitHub 的 macOS 机器：不加由 PR 或推送到 `master` 触发的 macOS 任务，macOS 打包只在推送标签时跑。不在本仓库装自托管 runner，不在 Mac 上运行 fork 的 PR。
- 审查修完后对最终提交跑一次 `macos-check.sh`，没通过不能合。合并后再跑一次 `macos-check.sh master`。不必每个小提交都跑。几个小主题可以排在一起跑，结果按提交号分开写。
- 协调者每小时最多用一条命令查一次待合并的 PR，专门找检查失败或掉队的。
- 检查失败先看日志。镜像或 apt 超时只重跑失败的任务；是代码错误就修。

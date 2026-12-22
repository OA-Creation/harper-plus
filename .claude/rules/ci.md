---
paths:
  - ".github/**"
  - "justfile"
  - "scripts/**"
---

# CI 和 macOS 检查

- Just Checks 只对目标为 `master` 的 PR 触发。
- 只检查 Mac 版用到的部分。插件、网站、Windows 和 Linux 的打包已删，`justfile` 里对应的命令是官方留下的，跑不通。Windows 代码和 `harper-ls` 等 Rust 部件留着不发布，为的是同步官方更新时少冲突。
- `.npmrc` 让 `pnpm install` 不改 `pnpm-lock.yaml`，里面留着已删包的条目。改 npm 依赖要用 `pnpm install --no-frozen-lockfile`，它会顺带删掉已删包的条目（约 2.2 万行），以后同步官方更新就容易冲突，所以没有必要不改；Dependabot 的 npm PR 也一样。`master` 有新提交时，上一个提交没跑完的检查自动取消；标签的运行不会被取消。不要重跑旧 `master` 提交的检查，否则会取消最新提交正在跑的检查。
- 能在云端 Linux 验的先在云端验。macOS 代码在本机 Mac 上用 `scripts/harper-plus/macos-check.sh <PR 编号>` 编译和测试，结果以 `macOS (local)` 状态记在提交上；真实输入框和钥匙串弹窗只能在虚拟机验证。
- 本地 Mac 只做编译、单测和虚拟机检查，走 `mac-ci-turn`（全机 3 个槽）。
- 日常不用 GitHub 的 macOS 机器：不加由 PR 或推送到 `master` 触发的 macOS 任务。不在本仓库装自托管 runner，不在 Mac 上运行 fork 的 PR。
- 审查修完后对最终提交跑一次 `macos-check.sh`，没通过不能合。合并后再跑一次 `macos-check.sh master`。不必每个小提交都跑。几个小主题可以排在一起跑，结果按提交号分开写。
- 协调者每小时最多用一条命令查一次待合并的 PR，专门找检查失败或掉队的。
- 检查失败先看日志。镜像或 apt 超时只重跑失败的任务；是代码错误就修。

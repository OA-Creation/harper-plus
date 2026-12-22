---
paths:
  - ".github/**"
  - "justfile"
  - "scripts/**"
---

# CI 和 macOS 检查

- 改测试门槛或 CI 属于高风险改动，审查按 `CLAUDE.md` 的高风险流程。
- Just Checks 只对目标为 `master` 的 PR 触发。
- 能在云端 Linux 验的先在云端验。macOS 代码由 `just test-desktop-macos` 在 GitHub 的 macOS 机器上编译和测试；真实输入框和钥匙串弹窗只能在虚拟机验证。
- 本地 Mac 只做编译、单测和虚拟机检查，走 `mac-ci-turn`（全机 3 个槽）。
- 审查修完后对最终提交跑一次 Mac 检查，不是每个小提交都跑。几个小主题可以排在一起跑，结果按提交号分开写。
- 协调者每小时最多用一条命令查一次待合并的 PR，专门找检查失败或掉队的。
- 检查失败先看日志。镜像或 apt 超时只重跑失败的任务；是代码错误就修。

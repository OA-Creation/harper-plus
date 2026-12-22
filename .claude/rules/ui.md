---
paths:
  - "harper-desktop/src/**"
  - "harper-desktop/src-tauri/src/highlighter/**"
  - "packages/components/**"
  - "packages/harper-editor/**"
---

# 界面改动对样稿

1. 自测通过后截图，固定窗口大小、数据、语言和深浅色。桌面端在虚拟机里截，攒成一批。
2. 调用 `.claude/agents/ui-check.md`，每批只比改动最大的 2–3 个界面。
3. 修完再截一次、复查一次，然后才交给审查员。样稿、实际截图和差异表放进 PR。
4. 动画、手势、滚动、焦点不能靠静态截图判断，要用连续帧、界面测试或真机。

仓库是公开的：放进 PR 的图只含 Harper 自己的窗口和编造的数据，上传前逐张看过。虚拟机完整验收的截图和报告只留本地。

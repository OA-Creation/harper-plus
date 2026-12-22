# 每月同步

在专用的干净工作区执行 `scripts/harper-plus/monthly-upstream.sh`。脚本抓取官方稳定标签，在 `sync/upstream-vX.Y.Z` 分支合并最新版本。已有待合并 PR 时输出链接并退出。冲突或测试失败时返回非零状态并保留现场，解决后运行 `mac-ci-turn --build just test-rust`，再向 OA-Creation/harper-plus 的 master 提 PR。

等 CI 通过后，在 Mac 上运行 `scripts/harper-plus/macos-check.sh 123`，再用 `scripts/harper-plus/merge-pr.sh 123 merge` 合并同步 PR，保留上游标签的祖先关系。用实际 PR 编号替换 123。合并后先等 master 的 GitHub 检查全部通过，再运行 `scripts/harper-plus/macos-check.sh master`，否则发版脚本会在编译前停下。下面的命令会切到最新 master，检查该合并是否已经发布，重新运行 Rust 测试并调用正式发版脚本。

```sh
scripts/harper-plus/monthly-upstream.sh --after-merge 123
```

由 Orca 自动化负责调度和合并后的调用。脚本不会自行合并 PR 或安装定时任务。任何会正式发版的运行（`--after-merge`，或同步 PR 合并后的无参重跑）都要先得到仓库所有者确认。

无参重跑会复用本地或远端同名分支。上游已合并时，脚本查找包含该提交的公开正式版，下载并核验资产。公开资产损坏时停止并报告，需要先修复。仅有合并记录时重新测试并发版，同版本草稿会更新目标提交并替换三份资产，核验通过后才设为 latest。调度器应保留输出中的 PR、提交、版本、草稿编号和失败步骤，在专用工作区串行重试。

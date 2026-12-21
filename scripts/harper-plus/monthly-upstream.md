# 每月同步

在专用的干净工作区执行 `scripts/harper-plus/monthly-upstream.sh`。脚本抓取官方稳定标签，在 `sync/upstream-vX.Y.Z` 分支合并最新版本。没有新版或已有相应 PR 时直接退出。冲突或测试失败时返回非零状态并保留现场，解决后运行 `mac-ci-turn --build just test-rust`，再向 OA-Creation/harper-plus 的 master 提 PR。

等 CI 通过后，用 **Create a merge commit** 合并同步 PR，保留上游标签的祖先关系。用实际 PR 编号替换下面的 123。第二步会切到最新 master，检查该合并是否已经发布，重新运行 Rust 测试并调用正式发版脚本。

```sh
scripts/harper-plus/monthly-upstream.sh --after-merge 123
```

由 Orca 自动化负责调度和合并后的调用。脚本不会自行合并 PR 或安装定时任务。

---
paths:
  - "scripts/harper-plus/**"
  - "harper-desktop/src-tauri/tauri.conf.json"
---

# 发版和每月同步

步骤、版本编号和签名见 `scripts/harper-plus/README.md`，每月同步见 `scripts/harper-plus/monthly-upstream.md`。

- 发版和签名改动属于高风险改动。
- 任何正式发版（含只跟进上游的版本）都要仓库所有者先确认。先 `--dry-run`，再 `--publish`。
- `monthly-upstream.sh` 带 `--after-merge`，或同步 PR 已合并但还没发版时不带参数运行，都会直接正式发版。这两种情况运行前都要先得到确认；等确认期间暂停定时运行。
- 发版前看一次 `master` 上全部检查的结果，超时类失败也要确认不是代码错误。
- 版本号为 `M.m.(1000 + 100 × 上游修订号 + 序号)`，标签前缀 `plus-v`。
- 更新签名私钥、证书和公证配置只在发版机上，不进仓库和日志。
- 同步上游的 PR 用 merge commit 合并，保留上游标签的祖先关系。其他 PR 压缩合并。

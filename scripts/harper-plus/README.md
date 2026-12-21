# Harper Plus macOS 发版

在仓库根目录执行。脚本使用 Apple Silicon 的 macOS 构建机、`mac-ci-turn`、Harper 开发工具、Python 3、Xcode 和已登录的 GitHub CLI。将 `origin` 指向 OA-Creation/harper-plus，`upstream` 指向 Automattic/harper。

## 版本编号

第一版为 **3.4.1000**。保留 `tauri.conf.json` 的上游基础版本 `M.m.p`，打包时将应用版本覆盖为 `M.m.(1000 + 100 × p + n)`。同一上游版本的发布序号 `n` 从 0 到 99。GitHub 标签使用 `plus-v` 前缀，清单和应用使用相同的纯数字版本。

| 上游 | 首次发布 | 下一次修订 |
| --- | --- | --- |
| 3.4.0 | 3.4.1000 | 3.4.1001 |
| 3.4.1 | 3.4.1100 | 3.4.1101 |
| 3.5.0 | 3.5.1000 | 3.5.1001 |

Tauri 使用 SemVer 比较更新版本，`3.4.0-plus.1` 会低于 `3.4.0`。脚本从远程 Plus 标签计算下一个版本。基础版本回退、序号耗尽或拟发布版本与现有上游标签重复时，脚本停止发布。

## 构建与签名

```sh
python3 scripts/harper-plus/next-version.py
scripts/harper-plus/release-macos.sh --dry-run 3.4.1000
```

使用本机 Developer ID 签名，更新私钥保存在 `~/.config/harper-plus/updater.key`，权限为 600。配套的 `.pub` 必须与 Tauri 配置一致。dry-run 不公证、不发布。Gatekeeper 可能提示 `Unnotarized Developer ID`。更新包、签名和清单位于 `target/harper-plus/plus-v3.4.1000/`。

正式发布时，在干净的最新 master 上将 `--dry-run` 改为 `--publish`，并使用计算出的版本号。脚本通过 `moments-notary` 提交公证、装订票据并验证 Gatekeeper，再为最终包签名，向本仓库上传草稿并发布为最新版本。只支持 `darwin-aarch64`。

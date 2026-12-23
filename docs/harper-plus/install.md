---
title: 安装 Harper Plus for Mac 和退回官方版
description: 从官方 Harper 换成 Harper Plus for Mac 的步骤，设置和权限怎么处理，以及怎么退回。
---

# 安装和回退

下文把 Harper Plus for Mac 简称 Harper Plus。它的界面有中文和英文，下文先写中文名字，括号里是英文。

这些步骤按代码和发版脚本写成，改名前在虚拟机里照着走过一遍。改名后的步骤还没有走过，也没有在真实电脑上走过。

## 换过来之后什么会变

| 项目 | 结果 |
| --- | --- |
| 应用 | 名字是 `Harper Plus for Mac`，不会替换官方的 `/Applications/Harper.app`，要自己移走官方版。两个版本不要同时运行 |
| 设置和词典 | 沿用。两个版本用同一个文件夹 `~/Library/Application Support/harper-desktop/`。方言、延迟、应用列表都在里面 |
| 新增的设置 | 生效输入法默认只勾 ABC。AI 检查默认开，没填密钥时，只有选了在这台 Mac 上运行的服务才会发送。界面语言在第一次打开时跟随系统，可以在“通用”（`General`）页最上面改 |
| 辅助功能权限 | **要重新给。** 应用标识从 `com.elijahpotter.harper-desktop` 换成了 `com.klaragraff.harper`，签名也不同 |
| 开机启动 | **要重新开。** 开机启动项按应用名字保存。换之前先在官方版里关掉，换好后在 Harper Plus 里打开（未实测） |
| AI 密钥 | 官方版没有。Harper Plus 存在钥匙串的 `com.klaragraff.harper.ai` |
| 更新 | 改从本仓库的 GitHub Releases 接收，原来的“自动检查更新”开关沿用 |

## 安装

1. 官方版开着 `Launch Harper at startup` 的话，先关掉。再从菜单栏的 Harper 图标选 Quit，退出官方版。
2. 备份官方应用和设置。在“终端”里运行：

   ```sh
   ditto -c -k --keepParent /Applications/Harper.app ~/Harper-official-backup.zip
   ditto ~/Library/"Application Support"/harper-desktop ~/harper-desktop-backup
   ```

   确认这两样都生成了再继续。以前备份过的话，先改掉旧备份的名字。
3. 从[本仓库的 Releases 页](https://github.com/OA-Creation/harper-plus/releases/latest)下载 `Harper.app.tar.gz`，双击解压。首版不提供 DMG。
4. 把官方的 `/Applications/Harper.app` 移到废纸篓，再把解压出的 `Harper Plus for Mac.app` 拖进“应用程序”。不要改名，不要换位置。
5. 打开 Harper Plus for Mac。发版脚本会对安装包签名并做苹果公证。系统问是否打开从网上下载的应用时，选打开。如果提示应用已损坏或无法验证开发者，停下来，不要绕过。
6. 给辅助功能权限。打开系统设置 → 隐私与安全性（Privacy & Security），进下面这一页：macOS 27 上叫 Device Control and Data Access，更早的版本叫“辅助功能”（Accessibility）。用 `+` 添加 `/Applications/Harper Plus for Mac.app` 并打开开关。列表里原来的 `Harper` 是官方版的，打开它对新版没有用；想退回官方版就先留着。几秒后仍不检查，就退出 Harper 再打开。
7. 打开 Harper 的设置，核对：
   - “通用”（`General`）页：“英语类型”（`English dialect`）和原来一样。“等待时间”（`Debounce delay`）在这一页最底下，也和原来一样。
   - “通用”页的“输入法”（`Input sources (输入法)`）：勾上你打英文用的那个。
   - “应用”（`Integrations`）页：应用列表没有少。Chrome、Claude、VS Code 这类应用如果原来不在列表里，要自己添加。
8. 要用 AI 时，在“AI 检查”（`AI checking`）页选服务，填密钥，再选模型。在这台 Mac 上运行的服务（Ollama、LM Studio 等）不用密钥。不想发送内容的应用，在“应用”页关掉它的 AI 开关。

Harper Plus 第一次正常启动时，还会把当时的 `config.json` 和 `dictionary.txt` 复制到设置文件夹里的 `pre-Plus` 子文件夹。它只建一次，以后不更新。

如果弹出 “Harper could not load settings”，Harper 已停止检查和更新，也没有覆盖你的文件。用第 2 步或 `pre-Plus` 里的备份恢复。`config.json` 和 `dictionary.txt` 要一起恢复，不要只删 `config.json`，那样 Harper Plus 会拒绝启动。

## 退回官方版

1. 以后不再用 AI 的话，先在 Harper Plus 的“AI 检查”页点密钥旁边的“删除”（`Delete`）。每个服务的密钥分开存，用过几个就逐个选中、逐个删。“自定义”（`Custom`）只记得最后一个地址，以前用过的要选对接口类型、重新填上地址，再点“删除”。也可以打开“钥匙串访问”，搜 `com.klaragraff.harper.ai`，把搜到的条目都删掉。
2. 开着“登录时启动 Harper”（`Launch Harper at startup`）的话，先关掉。退出 Harper Plus，把 `/Applications/Harper Plus for Mac.app` 移到废纸篓。
3. 解开 `~/Harper-official-backup.zip`，把里面的 `Harper.app` 放回“应用程序”。
4. 设置可以二选一：
   - **保留现在的设置**：什么都不用做。按代码看，官方版能读 Harper Plus 存的设置，会忽略多出来的项，下次保存时丢掉它们。
   - **回到换之前的设置**：确认 Harper 已退出，在“终端”里运行下面的命令。它把备份复制回 `~/Library/Application Support/harper-desktop/`。换用期间加的词和改的设置会丢。

     ```sh
     cp ~/harper-desktop-backup/config.json ~/harper-desktop-backup/dictionary.txt ~/Library/"Application Support"/harper-desktop/
     ```
5. 打开官方版，需要的话重新打开开机启动。如果不检查文字，到第 6 步说的权限页里用 `-` 删掉 `Harper`，再用 `+` 重新添加。

以后重新换到 Harper Plus，请重新做一次第 2 步备份，因为 `pre-Plus` 里还是第一次的内容。

## 没有查实的

- 上面关于官方版读设置的结论，依据是本仓库分出来时的官方代码（3.4.0 之后的 `2d242eb1`）。你装的官方版如果更新，可能有多出的设置项，换过来后会丢。备份里仍保留。
- 支持的最低 macOS 版本。只在 macOS 27 上跑过。
- 旧的辅助功能记录在系统列表里具体怎么显示。

# Harper Plus for Mac

> **[Automattic/harper](https://github.com/Automattic/harper) 的非官方改版，和官方没有关系。** 本仓库独立维护，不向官方提交 PR。

检查英文拼写和语法的 Mac 应用。它按当前输入法决定是否检查，并加入了能解释每处修改原因的 AI 语法检查。

_An unofficial fork of Harper for Mac. It checks your English only while an input source you ticked is active, and its AI grammar check gives a reason for every fix. Not released yet._

## 当前状态

**还没有发布。** 现在没有可以下载的安装包，自动更新也还不能用。计划只支持 Apple Silicon 的 Mac。

部分功能还没有在真实应用里验证过，包括在多数应用里改字。详见[首版发版说明草稿](docs/harper-plus/release-notes-3.4.1000.md)里的“还没测过”。

## 和官方版的主要区别

- **按输入法决定查不查。** 只有正在用你勾选的输入法时才检查，默认只勾 ABC。没勾的输入法下，不读文字，不划线，不发给 AI。切换输入法后，最多约 0.4 秒才生效（虚拟机实测）。
- **AI 语法检查。** 用你自己的 API 密钥，支持 Anthropic 和兼容 OpenAI 接口的服务，也可以用在这台 Mac 上运行的模型。每处修改都给出原因：简单英文，难词括号标中文，再配一句中文。
- **全部修复（Fix all）。** 先显示预览，你确认后才改。
- **中英双语界面。** 可以随时切换。规则名称仍是英文。
- **常见规则有中文说明。** 其余规则只有英文。

此外还收入了社区 fork 中的部分 bug 修复，来源见 [NOTICE](NOTICE)。

## AI 检查会发送什么

Harper 自带的规则在你的 Mac 上运行，不需要联网。AI 检查默认打开，但没有填密钥、也没有打开本地服务时，什么都不发送。

设置好之后：

- **什么时候发：** 正在用勾选的输入法，当前应用的检查和 AI 开关都开着，并且文字停下来不再变化。每个应用的 AI 开关默认是开的，不想发送的应用要自己关。
- **发什么：** 正在编辑的文字里写完的句子（以英文句号、问号或感叹号结尾，至少 3 个词），以及这些句子里出现的个人词典单词。不只是有错的句子。
- **发给谁：** 你在设置里打开的 AI 服务。可以打开几个：在这台 Mac 上运行的总是先用，前面的不行才换下一个。只打开本地服务时，不会改用云端。云端服务的费用由它向你收取。
- **不发什么：** 网址、代码和邮箱这类内容会先遮住，但不保证遮住所有隐私信息。超过 16000 字节的文字不发送。Harper 会跳过它认出的密码框。

密钥存在 macOS 钥匙串里，是 Harper 自己的条目。

## 更多文档

- [首版发版说明（草稿）](docs/harper-plus/release-notes-3.4.1000.md)
- [安装和退回官方版](docs/harper-plus/install.md)（发布后才能照做）

## 许可证

沿用官方的 [Apache License 2.0](LICENSE)。第三方来源和版权说明见 [NOTICE](NOTICE)。

---

**以下是官方 Harper 的原始说明。** 其中的徽章、下载量、链接和插件都属于官方项目。“完全私密”说的是官方版，本改版的 AI 检查会按上文发送句子。

<div id="header" align="center">
    <img src="logo.svg" width="400px" />
    <h1>Harper</h1>
</div>

[![Harper Binaries](https://github.com/automattic/harper/actions/workflows/binaries.yml/badge.svg)](https://github.com/automattic/harper/actions/workflows/binaries.yml)
[![Checks](https://github.com/automattic/harper/actions/workflows/just_checks.yml/badge.svg)](https://github.com/automattic/harper/actions/workflows/just_checks.yml)
[![Crates.io](https://img.shields.io/crates/v/harper-ls)](https://crates.io/crates/harper-ls)
![NPM Version](https://img.shields.io/npm/v/harper.js)
![Downloads](https://img.shields.io/github/downloads/automattic/harper/total?label=Binary+Downloads)
![Obsidian Plugin Downloads](https://img.shields.io/github/downloads/automattic/harper-obsidian-plugin/total?label=Obsidian+Plugin+Downloads)

Harper is an English grammar checker designed to be _just right._
I created it after years of dealing with the shortcomings of the competition.

Grammarly was too expensive and too overbearing.
Its suggestions lacked context, and were often just plain _wrong_.
Not to mention: it's a privacy nightmare.
Everything you write with Grammarly is sent to their servers.
Their privacy policy claims they don't sell the data, but that doesn't mean they don't use it to train large language models and god knows what else.
Not only that, but the round-trip-time of the network request makes revising your work all the more tedious.

LanguageTool is great, if you have gigabytes of RAM to spare and are willing to download the ~16GB n-gram dataset.
Besides the memory requirements, I found LanguageTool too slow: it would take several seconds to lint even a moderate-size document.

That's why I created Harper: it is the grammar checker that fits my needs.
Not only does it take milliseconds to lint a document, take less than 1/50th of LanguageTool's memory footprint,
but it is also completely private.

Harper is even small enough to load via [WebAssembly.](https://writewithharper.com)

## Language Support

Harper currently only supports English, but the core is extensible to support other languages, so we welcome contributions that allow for other language support.

## Performance Issues

We consider long lint times bugs.
If you encounter any significant performance issues, please create an issue on the topic.

If you find a fix to any performance issue, we would appreciate the contribution.
Just please make sure to read [our contribution guidelines first.](https://writewithharper.com/docs/contributors/introduction)

## Links

- [Frequently Asked Questions](https://writewithharper.com/#faqs)
- [Obsidian Documentation](https://writewithharper.com/docs/integrations/obsidian)
- [`harper-ls` Documentation](https://writewithharper.com/docs/integrations/language-server)
- Supported Editors' Documentation
  - [Visual Studio Code](https://writewithharper.com/docs/integrations/visual-studio-code)
  - [Neovim](https://writewithharper.com/docs/integrations/neovim)
  - [Helix](https://writewithharper.com/docs/integrations/helix)
  - [Emacs](https://writewithharper.com/docs/integrations/emacs)
  - [Zed](https://writewithharper.com/docs/integrations/zed)
- [`harper.js` Documentation](https://writewithharper.com/docs/harperjs/introduction)
- [Official Discord Server](https://discord.com/invite/JBqcAaKrzQ)

## Huge Thanks

This project would not be possible without the hard work from those who [contribute](https://writewithharper.com/docs/contributors/introduction).

<a href="https://github.com/automattic/harper/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=automattic/harper" />
</a>

Harper's logo was designed by [Lukas Werner](https://lukaswerner.com/).

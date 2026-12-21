---
title: Harper Plus 第一批调研清单
description: 记录桌面端检查流程、输入法控制点、社区修复的冲突和 AI 模块的移植顺序。
---

# Harper Plus 第一批调研清单

基线为 [Automattic/harper 3.4.0 后的 master](https://github.com/Automattic/harper/commit/2d242eb1695b72121b0a03dc5e86ddedb9ecedbd)，与本仓库 `2d242eb1` 相同。
本批只做调研。下面的改动和测试均为建议。Rust 路径默认相对 `harper-desktop/src-tauri/src/`，前端相对 `harper-desktop/src/`。

## 桌面端现状

| 环节 | 文件和调用关系 |
| --- | --- |
| 两个进程 | Tauri 2 + SvelteKit 设置页和编辑器，Rust 原生浮层，无 SwiftUI。`main.rs::main` 分派到 `run_tauri` 或 `run_highlighter`。`highlighter_service/highlighter_process.rs::HighlighterProcess::spawn` 用同一可执行文件加 `highlighter` 参数启动子进程。主进程持有配置，子进程用标准输入输出传逐行 JSON。 |
| 采集 | `highlighter/window_manager.rs` 的 `WindowManagerApp::about_to_wait` 每轮检查可见性，正常约每 16 ms 调 `read_rect_updates`。`mac_broker/mod.rs::MacBroker::get_boxes` 找焦点、解析应用 ID、检查集成和窗口移动状态，激活辅助功能后遍历焦点树。 |
| 文本与坐标 | `mac_broker/accessibility_text.rs::RectCollector::enter_element` 通过 `text_handler/router.rs` 调 `read_text`。默认处理器读 AXValue，Discord 单独处理。`main.rs::run_highlighter` 中 `lint_text` 做防抖、构建 Document、调用 `organized_lints`、排除忽略项。`element_rect_for_text_range_with_fallback` 取范围矩形，`rect.rs` 的 `ActionableLint` 保存原文和建议写回回调。 |
| 下划线与弹窗 | `window_event` 收到重绘请求后调用 `highlighter/window.rs::Window::render` 和 `highlighter/render_state/mod.rs::RenderState::render`。`draw_highlight.rs::draw_highlight` 画线，`select_hit_lint` → `set_highlighted_lint` → `open_popup` 选中，`popup_layout.rs` 定位，`render_lint_card.rs::render_lint_card` 绘制 egui 卡片。`close_popup` 关闭。 |
| 写回 | `enter_element` 建立的回调调用 `RoutingTextHandler::write_text`。`mac_broker/text_handler/default.rs` 对快照应用建议后整段 `set_value`，`discord.rs` 专门处理 Discord。Chromium 富文本控件可能忽略整段写入。 |
| 设置 | `lib/client.ts` → `commands.rs::application_message_handler`，参照 `get_debounce_ms`、`set_debounce_ms`。子进程经 `communication/{message,client,server}.rs` 读写，`Server::handle_request` 处理，`main.rs::fetch_highlighter_config` 和 `apply_highlighter_config` 每秒同步。 |

`config/mod.rs` 的 `Config::folder_path` 在 `dirs::config_dir()` 下拼接固定目录，独立于 bundle ID。
`main_path` 指向 `~/Library/Application Support/harper-desktop/config.json`，`dictionary_path` 指向同目录 `dictionary.txt`。
`load_from_system` / `deserialize_main` 读取，`save_to_system` / `serialize_main` 显式列字段并另存词典。新增字段要同时更新新建、缺字段回退、读写和 IPC 快照。
本机只读核对到 `dialect = American`、`debounce_ms = 300`、33 项 `integrations`（`bundle_id`、`enabled`）。还有 `auto_enable_new_apps`、`lint_config`、`ignored_lints`、`weirpacks`、`onboarding_state`、`auto_update`、`last_update_check`、`highlighter_service_enabled`。
迁移前备份整个目录，用合成的 33 项样本验证往返。现有 `communication/mod.rs` 的写入测试会走真实保存路径，先隔离测试目录再跑本机桌面测试。

### 标识、更新和签名

- `harper-desktop/src-tauri/tauri.conf.json` 的 `identifier` 和 `mac_broker/mod.rs` 的 `BUNDLE_ID` 同为 `com.elijahpotter.harper-desktop`，后者用于识别自己。第三批已一起换成 `com.klaragraff.harper`。
- `main.rs::run_tauri` 注册 updater。`desktop_updater.rs` 的 `LATEST_VERSION_URL`、`latest_version` 查询官网版本，`start_auto_updates` / `check_and_install` 调用插件。更新时同时改版本查询及 `plugins.updater.endpoints`，指向自己 Releases 的版本清单，配置自己的 `pubkey` 并核对 `bundle.createUpdaterArtifacts`。验证旧版本可更新、签名不符会拒绝。
- 上游 `.buildkite/commands/build-desktop.sh` 注入 Apple 签名身份和更新签名环境，`justfile` 有 macOS 打包配方。后续仅用自己的 Developer ID Application、`--options runtime --timestamp` 和已有 notarytool 配置公证。无需注册 App ID 或加入钥匙串组。更新签名和系统签名分开，私钥、证书和密码均不得入库。

## 生效输入法

1. 在 `mac_broker/input_source.rs` 封装主线程 TIS。`TISCreateInputSourceList` 配合 `includeAllInstalled = false` 获取已启用的键盘输入源，按可选状态筛选、按源 ID 去重，用 `kTISPropertyLocalizedName` 显示名称。用 `TISCopyCurrentKeyboardInputSource` 返回的 `kTISPropertyInputSourceID` 判断。无法确定时暂停，非 macOS 保持原逻辑。
2. `config/mod.rs` 增加输入源 ID 列表。仅新建和旧配置缺字段时默认 `com.apple.keylayout.ABC`。显式空列表表示暂停。`lib/settings/pages/GeneralPage.svelte` 列出全部已启用源，新增源默认不选，空选显示暂停。监听 `kTISNotifyEnabledKeyboardInputSourcesChanged` 刷新列表。
3. 子进程在 `WindowManager::run_window_for_each_monitor` 运行期间持有分布式通知观察者，监听 `kTISNotifySelectedKeyboardInputSourceChanged`，退出时注销。用 winit `EventLoopProxy` 唤醒主线程重查当前源。设置保存后也要立即唤醒子进程并拉取新列表，可用只传失效信号的同机通知，保留每秒轮询兜底。现有 IPC 为子进程发起的请求和响应，不能直接插入推送帧。
4. `MacBroker::should_hide_overlay` 保留截图条件并加输入源判断。复用 `update_overlay_visibility` 清空 lints、关弹窗、撤销鼠标命中和待重绘、隐藏所有浮层。`get_boxes` 入口在读焦点前再判断，禁用时返回 `Some(Vec::new())`，`None` 会保留旧结果。重绘和点击在 `window_event` 消费已排队事件前复核。切回时立即重读，清除旧防抖缓存。
5. AI 排队、发送、接收及写回都复核输入源、应用和文本版本。切换时取消排队和在途任务，递增版本号丢弃旧回包。输入法与应用集成须同时允许检查，应用的 AI 开关只限制联网。不能靠英语检测过滤拼音。

## Twinsen81 的检查流程

[llm-prototype](https://github.com/Twinsen81/harper/blob/b8b04b6f6f77ad8e80aa4a9177d3ea9e038c3b1d/LLM_FORK.md) 的共同祖先是 `62d643cc`，本仓库独有 30 个提交，原型独有 42 个。`git merge-tree --write-tree 2d242eb1 b8b04b6f` 返回 0，无文本冲突。
双方都改过 `AGENTS.md`、`README.md`、根和桌面两份 `Cargo.lock`、桌面 `Cargo.toml`、`harper-ls/{Cargo.toml,src/config.rs}`。依赖和版本仍须复核，保留 3.4.0 基线。两个社区分支各自相对共同祖先的改动有 15 个同名路径，包括 README、桌面清单、IPC、配置、浮层和 AX。只分块移植。

- `harper-llm/src` 的 `checker.rs` 负责分句、分批、缓存、二次检查和 `outcome_to_lints`。`mask.rs` 保护代码和 URL 等，`prompt.rs` 与 `response.rs` 约定句子 ID、修正句及逐处说明。`check.rs` 的 `prepare`、`interpret`、`explained_fixes`、`change_of` 结合 `diff.rs` 和 `guards.rs` 对齐改动，拒绝数字、否定、引文等危险改写。保留 `THIRD_PARTY_NOTICES.md` 的 Margin MIT 声明。
- `checker.rs::complete` 直接 POST 到 OpenAI 兼容 `/v1/chat/completions`，只设 JSON 类型，无密钥头。抽出传输接口，由 Lantern 适配器提供文本。不要把 HTTP 或密钥写进语法核心。原型默认实验模式会压掉本地拼写检查，建议使用 `llm_worker.rs::merge_llm_lints` 的本地规则优先路径，保留用户词典和忽略项。评估二次请求成本。
- 设置沿 `config/llm.rs`、`commands.rs`、`communication/`、`lib/client.ts`、`LlmSettingsSection.svelte` 传递。浮层用 `main.rs`、`llm_worker.rs`、`debounce.rs`、`rect.rs`。内置编辑器另走 `EditorView.svelte` 和 `llmLinter.ts`。`fix_all.rs` 选无冲突改动、按行生成预览，`highlighter/render_state/fix_all_preview.rs` 和 `render_lint_card.rs` 展示，`mac_broker/text_handler/fix_all.rs` 写回。预览要能取消，原文或焦点变化立即作废。
- 排除 `llm_only.rs` 实验、启动预热、明文建议日志、禁用自动更新的代码、本地安装脚本及语言服务器改动。云服务会收到句子，不能沿用原型的本地隐私承诺。

### 原型差异文件全表

`git diff --name-only 2d242eb1...b8b04b6f` 共 109 个路径。三点比较只列原型引入的变化。

```text
AGENTS.md
CLAUDE.md
Cargo.lock
Cargo.toml
LLM_FORK.md
README.md
harper-core/src/linting/missing_preposition.rs
harper-desktop/src-tauri/Cargo.lock
harper-desktop/src-tauri/Cargo.toml
harper-desktop/src-tauri/src/commands.rs
harper-desktop/src-tauri/src/communication/client.rs
harper-desktop/src-tauri/src/communication/error.rs
harper-desktop/src-tauri/src/communication/message.rs
harper-desktop/src-tauri/src/communication/mod.rs
harper-desktop/src-tauri/src/communication/server.rs
harper-desktop/src-tauri/src/config/llm.rs
harper-desktop/src-tauri/src/config/mod.rs
harper-desktop/src-tauri/src/debounce.rs
harper-desktop/src-tauri/src/desktop_updater.rs
harper-desktop/src-tauri/src/fix_all.rs
harper-desktop/src-tauri/src/highlighter/mod.rs
harper-desktop/src-tauri/src/highlighter/render_state/draw_highlight.rs
harper-desktop/src-tauri/src/highlighter/render_state/fix_all_preview.rs
harper-desktop/src-tauri/src/highlighter/render_state/mod.rs
harper-desktop/src-tauri/src/highlighter/render_state/palette.rs
harper-desktop/src-tauri/src/highlighter/render_state/popup_layout.rs
harper-desktop/src-tauri/src/highlighter/render_state/render_lint_card.rs
harper-desktop/src-tauri/src/highlighter/underline_clicks.rs
harper-desktop/src-tauri/src/highlighter/window.rs
harper-desktop/src-tauri/src/highlighter/window_manager.rs
harper-desktop/src-tauri/src/highlighter_service/highlighter_process.rs
harper-desktop/src-tauri/src/highlighter_service/highlighter_worker.rs
harper-desktop/src-tauri/src/highlighter_service/log_file.rs
harper-desktop/src-tauri/src/highlighter_service/mod.rs
harper-desktop/src-tauri/src/highlighter_service/restart_policy.rs
harper-desktop/src-tauri/src/lint_kind_color.rs
harper-desktop/src-tauri/src/llm_only.rs
harper-desktop/src-tauri/src/llm_worker.rs
harper-desktop/src-tauri/src/log_text.rs
harper-desktop/src-tauri/src/mac_broker/accessibility_activation.rs
harper-desktop/src-tauri/src/mac_broker/accessibility_text.rs
harper-desktop/src-tauri/src/mac_broker/appearance.rs
harper-desktop/src-tauri/src/mac_broker/ax_cost.rs
harper-desktop/src-tauri/src/mac_broker/ax_walk.rs
harper-desktop/src-tauri/src/mac_broker/field_ids.rs
harper-desktop/src-tauri/src/mac_broker/focus_read.rs
harper-desktop/src-tauri/src/mac_broker/focused_target.rs
harper-desktop/src-tauri/src/mac_broker/input_state.rs
harper-desktop/src-tauri/src/mac_broker/mod.rs
harper-desktop/src-tauri/src/mac_broker/mouse_monitor.rs
harper-desktop/src-tauri/src/mac_broker/shown_target.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/default.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/discord.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/edit.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/fix_all.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/mod.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/router.rs
harper-desktop/src-tauri/src/mac_broker/text_handler/selection.rs
harper-desktop/src-tauri/src/main.rs
harper-desktop/src-tauri/src/os_broker.rs
harper-desktop/src-tauri/src/rect.rs
harper-desktop/src-tauri/src/suggestion_log/cleanup.rs
harper-desktop/src-tauri/src/suggestion_log/event.rs
harper-desktop/src-tauri/src/suggestion_log/mod.rs
harper-desktop/src-tauri/src/suggestion_log/sentence.rs
harper-desktop/src-tauri/src/suggestion_log/tracker.rs
harper-desktop/src-tauri/src/suggestion_log/writer.rs
harper-desktop/src-tauri/src/tray.rs
harper-desktop/src-tauri/src/typing_hold.rs
harper-desktop/src/app.css
harper-desktop/src/app.html
harper-desktop/src/lib/EditorView.svelte
harper-desktop/src/lib/client.ts
harper-desktop/src/lib/llmLinter.ts
harper-desktop/src/lib/settings/SettingsSidebar.svelte
harper-desktop/src/lib/settings/components/AppIcon.svelte
harper-desktop/src/lib/settings/components/LlmSettingsSection.svelte
harper-desktop/src/lib/settings/pages/GeneralPage.svelte
harper-desktop/src/lib/settings/pages/GettingStartedPage.svelte
harper-desktop/src/lib/settings/settings-data.ts
harper-desktop/src/lib/settings/settings.css
harper-desktop/src/lib/theme.ts
harper-desktop/src/routes/+page.svelte
harper-llm/Cargo.toml
harper-llm/README.md
harper-llm/THIRD_PARTY_NOTICES.md
harper-llm/eval/fixtures/clean.json
harper-llm/eval/fixtures/errors.json
harper-llm/eval/fixtures/markdown.json
harper-llm/examples/check.rs
harper-llm/examples/eval.rs
harper-llm/src/check.rs
harper-llm/src/checker.rs
harper-llm/src/config.rs
harper-llm/src/diff.rs
harper-llm/src/guards.rs
harper-llm/src/lib.rs
harper-llm/src/mask.rs
harper-llm/src/prompt.rs
harper-llm/src/response.rs
harper-ls/Cargo.toml
harper-ls/src/backend.rs
harper-ls/src/config.rs
harper-ls/src/document_state.rs
scripts/install-llm-harper.sh
scripts/suggestion-log-summary.py
scripts/test_suggestion_log_summary.py
scripts/testdata/suggestion-log/2026-12-07.jsonl
scripts/testdata/suggestion-log/2026-12-08.jsonl
```

## Lantern 可复用部分

按 [Lantern](https://github.com/OA-Creation/lantern/tree/995860cd51a1821239b97865a9585bd5bd20f270/src-tauri/src) `995860cd` 只读核对。以下路径相对其 `src-tauri/src/`。设计参考 `docs/impls/built-in-ai-model-catalog-and-routing.md` 的修订节和 `docs/impls/ai-failure-messages.md`。移植时保留两条 MIT 版权及完整许可文本，注明源文件和版本。

| 文件 | 直接依赖和需要的改动 |
| --- | --- |
| `ai/anthropic.rs` | `request_body`、`stream_chat` 依赖 reqwest、tokio、futures、serde_json、共享客户端、SSE、限流、usage、`grounding::chunk::estimate_tokens`、reasoning、continuation、Tauri AppHandle 和消息事件。提取文字请求及解析，保留 Messages、`anthropic-version`、`x-api-key` 和稳定 system 提示的 `cache_control`。去掉图像和续写，保留不支持 temperature 的模型判断。 |
| `ai/openai_compat.rs` | 同一套流、错误和消息依赖，另有 `ThinkTagSplitter`、角色映射、续写前缀和 usage 选项。保留 Bearer、Chat Completions、普通 JSON 与 SSE、空响应及截断检查，排除推理文本。两种适配器都把 `chunk_sink` 换成收集完整文本的回调，完成后才解析修改。 |
| `ai/provider_words.rs` | Tokio task-local、RefCell、serde_json、`ai::rejected_field`。复用 `capture`、`note`、`redact` 和长度限制。配合路由错误分类，只返回服务名、固定错误类别和操作提示，禁止记录原始回复、句子或凭据。 |
| `ai/rate_limit.rs` | Tokio watch、Notify、计时器、reqwest 头、sha2、Db、rusqlite、`time::now_ms`、AppError。提取 `acquire`、Permit、`observe_headers` 和取消、退避逻辑。按服务和模型在内存限流，去掉数据库记忆与阅读任务优先级。 |
| `ai/usage.rs` | Mutex、serde_json、时钟、Db、rusqlite。取 `merge_into` 和 `extract_tokens` 适配两家 token 字段，缓存用量分列，只累计数字。暂不带 SQL 汇总及阅读功能分类。 |
| `ai/model_check.rs` | 依赖 router 的 `AiProfileView`、模型列表、Secrets、Db、rusqlite 及错误类型。保留 `model_offered` 的名称比对和手动验证，改用 Harper 服务配置。列表不可用或缺项时允许手填，不导入定时扫描、SQL 缓存。 |
| `secrets.rs` | `Secrets` 实际是 rusqlite、文件权限、Arc/Mutex、路径检查和 AppError 组成的本地存储。只参考 get/set/delete 接口和保存失败回滚，不复制数据库、同步或迁移逻辑。 |
| `platform/keychain.rs` | 依赖 `credential_sync::{RecordStore,StoreError}`、core-foundation、security-framework 及其 sys 接口。改成 Harper 专用的本地通用密码，按服务名（建议 `com.klaragraff.harper.ai`）和独立账户精确读写。去掉云同步、数据保护钥匙串专用选项、全量枚举和同步协调。不使用 Lantern 的服务、记录或 access group，不添加 entitlement。用内存替身测试。 |

`ai/router.rs` 共 11,322 行。只取 `clean_api_key`、`stream_once` 的两种协议分发、`classify_error`、请求注册/取消/清理和 `models_endpoint` / `parse_model_ids`。`ai/mod.rs` 另取 `compat_endpoint`（已有版本段不重复加 v1）、共享客户端、超时、错误体限制及 `rejects_sampling_params`，按需取 `ai/sse.rs`。不移植多账户路由、OAuth、阅读任务、自动跨服务回退或模型目录。

默认选 `claude-haiku-5-5`，支持 OpenAI 兼容地址，换服务地址时不得沿用旧主机密钥。仅 Harper 的 Rust 端按需读钥匙串。设置仅展示是否已配置，密钥不进 JSON、日志或父子进程协议。默认启用 AI，允许逐应用关闭，未配置时仅用本地规则。设置页写明“开启后，在生效输入法下打的句子会发送到所选的 AI 服务”。

## harperSwift 修复核对

[eGlu-dot-app/harperSwift 的 master](https://github.com/eGlu-dot-app/harperSwift/tree/d083c2ea09bf08a0893d3bf16c8d9d4fbcdf2c2a) 与本仓库的共同祖先为 `64f35cd0`，落后 317 个提交，独有 54 个（含合并）。逐个检查非合并提交，以各自父提交为基线模拟独立 cherry-pick，没有叠加该 fork 的前置改动，也没有修改工作树。

```sh
git log --no-merges --oneline 2d242eb1..d083c2ea
git merge-tree --write-tree --name-only --merge-base=12ad90cb^ 2d242eb1 12ad90cb
```

下面 17 个 `fix` 提交**全部有冲突**。路径按前述 Rust 根目录简写，`Swift/` 表示 `harper-desktop/macos-popup/Sources/HarperPopup/`。缺少依赖文件也算冲突。

| 提交 | 修复 | 冲突位置及处置 |
| --- | --- | --- |
| `12ad90cb` | fix(desktop): apply suggestions in Chromium and Electron apps | 缺 `mac_broker/text_selection.rs`，Cargo 的 core-graphics `elcapitan` 特性可自动应用。移植到 `text_handler/` 并注册 Chrome 和 Claude。 |
| `24ac5b1d` | fix(desktop): respond to popup clicks right away | 缺 `highlighter/native_popup/{mod,mouse}.rs`，`highlighter/window_manager.rs` 事件循环冲突。只借鉴减少阻塞的做法。 |
| `f8c2f16a` | 隔离测试设置 | `config/mod.rs` 的路径逻辑不同。优先为测试注入独立临时目录，避免 IPC 测试覆写用户设置。 |
| `cbb57daf` | Dia 不报告词坐标时估算位置 | `mac_broker/{accessibility_text,text_selection}.rs`。仅在无有效几何数据时考虑单行估算，后置。 |
| `85e019fb` | 越界建议禁止操作 | `highlighter/native_popup/mod.rs` 和 Swift 测试 `Fixtures/popup.json`。在 Rust 写回前自行校验范围和快照。 |
| `328073db` | 修复新图标编译 | `justfile`、`harper-desktop/src-tauri/icons/README.md`。不取。 |
| `fcb11478` | 关闭 Clarity 时停止请求并保存禁用状态 | `clarity/{engine,mod,scheduler,settings}.rs`。不取，借鉴取消测试。 |
| `a46dc713` | 缩小 “to my defense” 规则范围 | `harper-core/src/linting/in_ones_defense.rs`。与桌面无关，另评估。 |
| `b679f213` | clang 运行库链接和原生请求漏回包 | `harper-desktop/src-tauri/build_swift.rs`、`native_ui/mod.rs`。不取。 |
| `1c65d104` | 编辑器状态、过期选区、光标与保存竞态 | `mac_broker/{accessibility_text,caret_tracker,text_selection}.rs`、`highlighter/native_popup/mod.rs`、`native_ui/{editor,mod,settings}.rs`，另有 Swift 窗口、编辑器、设置、引导和测试。只取选区失败保护。 |
| `19c4fd05` | 菜单快捷键及不可见词典输入框 | `Swift/App/{AppWindows,Components}.swift`、`Editor/EditorView.swift`、`Settings/SettingsLists.swift`。不取。 |
| `32795857` | WillGonna 误报及保存失败回滚 | `config/mod.rs`、`native_ui/{editor,mod,settings}.rs`。规则单独评估，设置保留回滚语义。 |
| `d65a9e19` | 辅助功能授权恢复及发布检查 | `main.rs`、`clarity/settings.rs`、`native_ui/settings.rs`、Swift 设置、引导和测试，另有 README、RELEASING 和发布脚本。后续独立核对。 |
| `b27f6cf5` | 显示检查服务已停止 | `Swift/Settings/SettingsView.swift`。需要时在 Svelte 实现。 |
| `4a8b05ef` | 修复设置窗口透明背景 | `Swift/App/Components.swift` 及编辑器、设置、引导视图。不取。 |
| `886dcae2` | macOS 13 前进和后退按钮 | `Swift/App/Components.swift`、`Swift/Settings/SettingsView.swift`。不取。 |
| `d04d1863` | 登录项显示应用名 | `native_ui/{ffi,mod,settings}.rs`。涉及更换启动机制，本批不取。 |

混在其他提交中的修正也要分开看。

| 提交 | 独立应用结果 |
| --- | --- |
| `f50c26c5` 保留格式、减少闪烁 | 冲突在 `mac_broker/{mod,accessibility_text}.rs`、`highlighter/{native_popup,render_state}/mod.rs` 和 Swift 弹窗。它新增了 `text_selection.rs`，是 Chromium 写回的前置参考。只取 UTF-16 转换、局部替换及快照验证。 |
| `5b92f5d7` 规则开关刷新 | 冲突在 `lib/client.ts`、`lib/settings/` 下的 SettingsApp、ClaritySettings、GeneralPage、GettingStartedPage 和 settings.css。新版界面需先复现。 |
| `c51203cf` 避免重复创建 linter | 冲突在 `main.rs`、`config/mod.rs`、`native_ui/editor.rs`。当前 `apply_highlighter_config` 已判断输入变化。 |
| `1ab826c5` 稳定签名以保留权限 | 冲突在 `harper-desktop/RELEASING.md` 和 `scripts/release-macos.sh`。不沿用其发布凭据或脚本。 |
| `9bf4466a` 同步 zstd 锁文件 | 无冲突但结果树与基线相同，空补丁，跳过。 |

Chromium 先确认焦点、原文和 UTF-16 选区，等待 AX 回读选区一致后再发送无修饰按键或 Delete。拒绝换行、回车及制表符，防止发送聊天消息。超时或用户继续输入时中止，不整段重写，不重试第二次。保留 Discord 专用路由。

弹窗延迟的原始原因是等待 Metal drawable 阻塞了后台窗口点击。该 fork 在鼠标停在原生弹窗且半秒无按键时暂停读取和画线。当前 egui 弹窗和下划线共享渲染路径，直接停画会让按钮也失效。先量点击到回调的延迟，只延后 AX 轮询，保留输入事件、必要的重绘和输入法切换通知。

## 第二批建议

先交付可独立验收的输入法开关、两项桌面修复和 AI 基础模块。每行一个 PR，行数估算含测试，目标不超过 500 行，超过 800 行必须拆开。新增文件名为建议。

| PR | 目标和估算行数 | 文件、顺序和冲突 |
| --- | --- | --- |
| 1 | 隔离测试配置，100–180 | `config/mod.rs`、`communication/mod.rs`。测试进程用临时目录，验证配置与词典均不出目录。其余桌面测试以此为前置。 |
| 2 | 列举输入源及判断，200–350 | `mac_broker/input_source.rs`、`mac_broker/mod.rs`、桌面 Cargo.toml。覆盖 ABC、微信输入法、未知源、空列表和新增源。 |
| 3 | 保存列表并同步，250–400 | `config/mod.rs`、`commands.rs`、`communication/{message,client,server}.rs`、`main.rs`。跟 1 串行，验证旧配置与空数组不同。 |
| 4 | 输入法设置，150–300 | `lib/client.ts`、`lib/settings/pages/GeneralPage.svelte` 和新组件，依赖 2、3。与 5 可并行。 |
| 5 | 切换即时停查和恢复，300–450 | `mac_broker/{input_source,mod}.rs`、`highlighter/window_manager.rs`、`main.rs`。接通知、隐藏、禁读和失效处理。依赖 2、3。 |
| 6 | 选区和原文保护，200–350 | `mac_broker/text_handler/selection.rs`、`accessibility_text.rs`。测试 emoji、越界、编辑后快照失效。与 4、5 分文件。 |
| 7 | Chrome 和 Claude 局部写回，250–450 | `text_handler/{chromium,mod,router}.rs`、桌面 Cargo.toml。接 6，等 2 的依赖变动落地，保留 Discord 路由。 |
| 8 | 弹窗点击响应，120–250 | `highlighter/window_manager.rs`、`render_state/mod.rs`。跟 5 串行，先量延迟，避免暂停 egui 事件。 |
| 9 | AI 语法核心起步，300–450 | 根 Cargo.toml、Cargo.lock、`harper-llm/{Cargo.toml,THIRD_PARTY_NOTICES.md,src/lib.rs,src/mask.rs}`。可与 2–8 并行。 |
| 10 | Harper 专有密钥存取，200–350 | 桌面 `secrets.rs`、`platform/keychain.rs`、Cargo.toml、NOTICE 和 MIT 许可。与 2、7 错开清单及锁文件改动，先用替身测试。 |

### 后续依赖

- 语法核心从 9 继续，`diff.rs`、`guards.rs`、提示与响应、逐处原因、`checker.rs` 的调度与缓存各自分 PR。按模块分开测试，每份约 200–450 行。
- 服务端从 10 继续，先公共 HTTP、SSE 与错误，再分别做 Anthropic 和 OpenAI 兼容适配器。每种协议将组包和解析拆开，用模拟服务覆盖请求头、响应、超时、取消和 429。限流、用量与模型验证独立提交。每份约 200–400 行。
- 两线汇合后，依次做设置及逐应用开关、`llm_worker.rs` 与输入法联动、逐处原因、Fix all 计算、预览 UI、确认写回和内置编辑器。每份约 250–450 行，`main.rs`、IPC、`render_state` 和 `text_handler` 分别跟 3、5、7、8 串行。签名和更新独立交付。
- Linux PR 检查继续跑。macOS 编译与测试经 `mac-ci-turn --build`，有界面验收只在隔离虚拟机做。验证微信拼音不标线、ABC 下本地错词可见、取消后清空、切回恢复、AI 对 “Yesterday we go to the office.” 提议 “went” 并解释原因。再测 Chrome 和 Claude 实际写回及预览取消。

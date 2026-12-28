/** The Chinese text of the settings window, by its English text. */
export const zh: Record<string, string> = {
	// Shared
	Settings: '设置',
	'Settings sections': '设置分类',
	'Loading settings...': '正在加载设置……',
	Retry: '重试',
	'Unable to load onboarding state: {error}': '无法读取引导进度：{error}',
	'Remove {name}': '移除 {name}',
	Cancel: '取消',
	Add: '添加',

	// Sections
	General: '通用',
	Writing: '写作',
	Dictionary: '词典',
	Shortcuts: '快捷键',
	Rules: '规则',
	Weirpacks: '规则包',
	Integrations: '应用',
	About: '关于',

	// Display language
	'Display language (界面语言)': '界面语言（Display language）',
	'The language of settings, popups and the menu bar menu. It does not change how Harper checks your text.':
		'设置窗口、弹窗和菜单栏菜单使用的语言，不影响 Harper 怎样检查文字。',
	'Show Harper in:': '显示语言：',
	'Unable to save the display language: {error}': '无法保存界面语言：{error}',

	// General
	'Launch Harper at startup': '登录时启动 Harper',
	'Harper will start silently when you log in.': '登录电脑后 Harper 在后台启动，不弹出窗口。',
	'Loading startup setting...': '正在读取登录启动设置……',
	'Saving startup setting...': '正在保存登录启动设置……',
	'Unable to load startup setting: {error}': '无法读取登录启动设置：{error}',
	'Unable to save startup setting: {error}': '无法保存登录启动设置：{error}',
	'Automatically check for updates': '自动检查更新',
	'Harper will check for new versions daily.': 'Harper 每天检查一次新版本。',
	'Current version: {current} · Latest version: {latest}':
		'当前版本：{current} · 最新版本：{latest}',
	'loading...': '读取中……',
	unavailable: '无法获取',
	'Checking...': '正在检查……',
	'Check for updates': '检查更新',
	'Checking for updates...': '正在检查更新……',
	'Harper is up to date.': 'Harper 已是最新版本。',
	'This is a test build. Install a release to get updates.':
		'这是测试版，不会自动更新。要更新请安装正式版。',
	'Unable to check for updates: {error}': '无法检查更新：{error}',
	'Loading update setting...': '正在读取更新设置……',
	'Saving update setting...': '正在保存更新设置……',
	'Unable to load update setting: {error}': '无法读取更新设置：{error}',
	'Unable to save update setting: {error}': '无法保存更新设置：{error}',
	'Update installed.': '更新已安装。',
	'Restarting Harper…': '正在重启 Harper……',
	'Restart Harper': '重启 Harper',
	'to finish.': '后生效。',
	'Restart Onboarding from the Beginning': '重新开始使用引导',
	'Useful to give Harper accessibility permission again or to learn how Harper works.':
		'需要重新授予辅助功能权限，或想了解 Harper 怎么用时，可以再走一遍。',
	'Restart onboarding': '重新开始引导',
	Language: '检查语言',
	'Choose the dialect Harper uses to check spelling and grammar.':
		'选择 Harper 检查拼写和语法时采用哪种英语。',
	'English dialect:': '英语类型：',
	'American English': '美式英语',
	'British English': '英式英语',
	'Canadian English': '加拿大英语',
	'Australian English': '澳大利亚英语',
	'Indian English': '印度英语',
	'Loading dialect...': '正在读取英语类型……',
	'Saving dialect...': '正在保存英语类型……',
	'Unable to load dialect: {error}': '无法读取英语类型：{error}',
	'Unable to save dialect: {error}': '无法保存英语类型：{error}',
	'Choose how long Harper waits after text changes before checking it. Use 0 ms for immediate checking.':
		'文字改动后，等多久再检查。填 0 表示立即检查。',
	'Debounce delay:': '等待时间：',
	'Loading debounce delay...': '正在读取等待时间……',
	'Saving debounce delay...': '正在保存等待时间……',
	'Debounce delay must be a non-negative whole number.': '等待时间必须是 0 或更大的整数。',
	'Unable to load debounce delay: {error}': '无法读取等待时间：{error}',
	'Unable to save debounce delay: {error}': '无法保存等待时间：{error}',

	// Input sources
	'Input sources (输入法)': '输入法',
	'Harper checks your text only when you use an input source (输入法) that you select here.':
		'只有正在使用这里勾选的输入法时，Harper 才检查文字。',
	'Loading input sources (输入法)…': '正在读取输入法……',
	'Checking is paused (暂停). Select an input source (输入法) to start again.':
		'检查已暂停。勾选一个输入法即可恢复。',
	'Unable to load input source (输入法) settings: {error}': '无法读取输入法设置：{error}',
	'Unable to save input source (输入法) settings: {error}': '无法保存输入法设置：{error}',

	// Dictionary
	'User Dictionary': '个人词典',
	"This is your place to keep words that are personal to you. People, places, and things that might not be in standard English go here. Any words in this list won't be corrected by Harper.":
		'把你自己常用的词放在这里，例如人名、地名和标准英语里没有的名称。Harper 不会把这些词标成错误。',
	'Loading dictionary...': '正在读取词典……',
	'Saving dictionary...': '正在保存词典……',
	'Add a word...': '添加单词……',
	'Search {count} words': '在 {count} 个单词中搜索',
	'{shown} of {total}': '{shown} / {total}',
	'No matching words.': '没有匹配的单词。',
	'Import from file...': '从文件导入……',
	'Export dictionary': '导出词典',
	'Clear all': '全部清空',
	'Unable to load dictionary: {error}': '无法读取词典：{error}',
	'Unable to save dictionary: {error}': '无法保存词典：{error}',
	'Unable to add dictionary word: {error}': '无法添加单词：{error}',
	'Unable to import dictionary: {error}': '无法导入词典：{error}',
	'Unable to export dictionary: {error}': '无法导出词典：{error}',

	// Integrations
	'Selected apps': '已选应用',
	'Harper will only watch the apps you enable here.': 'Harper 只检查在这里打开的应用。',
	'Loading integrations...': '正在读取应用列表……',
	'Saving integrations...': '正在保存应用列表……',
	'No configured app integrations.': '还没有添加应用。',
	Local: '本地',
	'Enable local checking for {name}': '为 {name} 打开本地检查',
	'Enable AI checking for {name}': '为 {name} 打开 AI 检查',
	'Add application...': '添加应用……',
	'Choose any app from your Applications folder.': '可以选择“应用程序”文件夹里的任何应用。',
	'New apps': '新应用',
	'Enable new apps automatically': '自动打开新应用',
	'Automatically add and enable new apps when Harper encounters them. Disabled apps stay disabled; removed apps can be added again.':
		'Harper 遇到新应用时，自动加入列表并打开检查。已关闭的应用保持关闭；移除过的应用可能会再次加入。',
	'Loading automatic app enablement...': '正在读取自动打开设置……',
	'Saving automatic app enablement...': '正在保存自动打开设置……',
	'Unable to load automatic app enablement: {error}': '无法读取自动打开设置：{error}',
	'Unable to save automatic app enablement: {error}': '无法保存自动打开设置：{error}',
	'Unable to load integrations: {error}': '无法读取应用列表：{error}',
	'Unable to update integration: {error}': '无法更改这个应用：{error}',
	'Unable to update AI setting: {error}': '无法更改 AI 设置：{error}',
	'Unable to remove integration: {error}': '无法移除应用：{error}',
	'Unable to add integration: {error}': '无法添加应用：{error}',
	'Close application picker': '关闭应用选择窗口',
	'Choose an application': '选择应用',
	'Add application': '添加应用',
	'Enter the app bundle ID Harper should watch.': '输入要检查的应用的标识符（bundle ID）。',
	'Search for an app...': '搜索应用……',
	'Searching...': '正在搜索……',
	'That application is already configured.': '这个应用已经在列表里。',
	'No matching apps found. Try typing the bundle ID directly (e.g., com.apple.TextEdit)':
		'没有找到匹配的应用。可以直接输入标识符（bundle ID），例如 com.apple.TextEdit。',
	'Search for an app by name, or enter the bundle ID directly.':
		'按名称搜索应用，或直接输入标识符（bundle ID）。',

	// Rules
	'{count} Rules Available': '共 {count} 条规则',
	'{enabled} enabled, {customized} customized.':
		'已启用 {enabled} 条，自行调整过 {customized} 条。',
	'Loading lint config...': '正在读取规则设置……',
	'Saving lint config...': '正在保存规则设置……',
	'Unable to save lint config: {error}': '无法保存规则设置：{error}',
	'Search rules...': '搜索规则……',
	'Clear search': '清除搜索',
	'Reset to defaults': '恢复默认',
	'Disable all': '全部停用',
	'Enable all': '全部启用',
	'{count} rules match "{query}" across {groups} groups.':
		'“{query}”匹配到 {count} 条规则，分布在 {groups} 个分组。',
	'{count} rules, {enabled} enabled': '{count} 条规则，已启用 {enabled} 条',
	Default: '默认',
	Enabled: '已启用',
	Disabled: '已停用',
	Mixed: '不一致',
	Customized: '已调整',
	'Harper rule from the curated rule catalog.': 'Harper 自带的规则。',
	'Harper rule option from the curated rule catalog.': 'Harper 自带的规则选项。',
	'Ungrouped Rules': '未分组规则',
	"Rules from the app's current lint configuration that are not assigned to a category.":
		'当前设置里没有归入任何分组的规则。',
	'Proper Nouns': '专有名词',
	'Checks names of places, organizations, products, and other proper nouns that should keep their standard capitalization.':
		'检查地名、机构名、产品名等专有名词的标准大小写。',
	Initialisms: '首字母缩写',
	'Covers abbreviated forms and initialisms that should use the expected letter casing or punctuation.':
		'检查缩写的大小写和标点。',
	'Closed Compounds': '连写复合词',
	'Flags compound words that should be written as a single closed form instead of split apart.':
		'标出应该连写成一个词、却被拆开的复合词。',
	'Phrase Corrections': '短语纠正',
	'Collects common phrase-level fixes where a standard expression is preferred over a mistaken variant.':
		'把常见的错误短语改成标准说法。',
	'Capitalization and Case': '大小写',
	'Catches capitalization and casing issues in titles, sentences, brands, and other case-sensitive text.':
		'检查标题、句首、品牌名等处的大小写。',
	'Punctuation and Spacing': '标点和空格',
	'Handles punctuation marks, apostrophes, quotation marks, commas, and spacing conventions.':
		'检查标点、撇号、引号、逗号和空格。',
	'Numbers and Units': '数字和单位',
	'Checks how numbers, dates, times, decades, and measurement units are written.':
		'检查数字、日期、时间、年代和计量单位的写法。',
	'Pronouns and Possession': '代词和所有格',
	'Focuses on pronouns, contractions, possessives, and related agreement problems.':
		'检查代词、缩约形式、所有格和相关的一致问题。',
	'Compounds and Hyphenation': '复合词和连字符',
	'Covers hyphenation and multi-word compounds that should be open, closed, or hyphenated.':
		'检查复合词应该分写、连写还是用连字符。',
	'Spelling and Orthography': '拼写',
	'Flags misspellings, orthographic inconsistencies, and word forms that are spelled the wrong way.':
		'标出拼错的词、前后不一致的拼法和错误的词形。',
	'Style and Redundancy': '文风和重复',
	'Highlights wordy, repetitive, or overly weak phrasing that can usually be tightened up.':
		'标出啰嗦、重复或语气太弱、可以写得更简洁的地方。',
	'Grammar and Agreement': '语法和一致',
	'Catches grammar issues involving agreement, articles, prepositions, verb forms, and sentence structure.':
		'检查主谓一致、冠词、介词、动词形式和句子结构。',
	'Word Choice and Usage': '用词',
	'Suggests more standard or idiomatic wording when a phrase is technically understandable but poorly chosen.':
		'意思能懂但用词不当时，建议更标准、更地道的说法。',
	'Regionalisms and Dialect': '地区用法',
	'Groups dialect-sensitive wording and regional usage that may not fit the selected audience.':
		'检查可能不适合所选英语类型的地区用法。',
	Miscellaneous: '其他',
	'A catch-all for rules that do not fit neatly into the other categories but are still useful to surface.':
		'不属于以上分组、但仍然有用的规则。',
	'Word Confusions': '易混词',
	'Catches common word confusions where similar-sounding or similar-looking words are mistakenly used in place of each other.':
		'检查因为读音或拼写相近而用错的词。',

	// Weirpacks
	'Custom rules and dictionaries for the editor and system-wide highlighter.':
		'给编辑器和各应用里的检查添加自定义规则和词典。',
	'Read the Weir documentation.': '查看 Weir 说明（英文）。',
	'Drop to install': '松开即可安装',
	'Install a Weirpack': '安装规则包',
	'Drag .weirpack files here, or click to browse. Multiple files are OK.':
		'把 .weirpack 文件拖到这里，或点击选择。可以一次选多个。',
	'Choose files...': '选择文件……',
	'Loading packs...': '正在读取规则包……',
	'{installed} packs installed, {active} active, {rules} extra rules.':
		'已安装 {installed} 个规则包，启用 {active} 个，增加 {rules} 条规则。',
	'Installed packs': '已安装的规则包',
	'Pack name': '规则包名称',
	'Rename pack': '重命名规则包',
	'v{version} - {rules} rules - {size} - added {date}':
		'v{version} - {rules} 条规则 - {size} - 添加于 {date}',
	'Toggle {name}': '启用或停用 {name}',
	'No custom Weirpacks installed.': '还没有安装规则包。',
	'Select a .weirpack file.': '请选择 .weirpack 文件。',
	'Packs installed. Enabled packs apply to the editor and highlighter.':
		'规则包已安装。启用的规则包会用于编辑器和各应用里的检查。',
	'Pack renamed.': '规则包已重命名。',
	'Pack removed.': '规则包已移除。',
	'Pack updated.': '规则包已更新。',

	// About
	'Version {version}': '版本 {version}',
	unknown: '未知',
	'An open-source (开源) grammar checker. Its rules run on your device (设备). If AI checking is on and you save an API key (密钥) or choose a model on your Mac, Harper also sends sentences from the text you are editing to your AI service. No accounts, no telemetry.':
		'开源的英语语法检查工具，自带规则在你的设备上运行。打开 AI 检查，并保存 API 密钥或选了在这台 Mac 上运行的模型后，Harper 还会把你正在编辑的句子发给你选的 AI 服务。不需要账号，不收集使用数据。',
	'Release notes': '更新说明',
	'Source on GitHub': 'GitHub 源代码',
	'Report an issue': '反馈问题',
	'Harper is free software released under the Apache 2.0 license.':
		'Harper 是自由软件，按 Apache 2.0 许可发布。',

	// Getting started
	Back: '上一步',
	Next: '下一步',
	Welcome: '欢迎',
	'Before you can start writing with Harper, we need to do a little housekeeping.\n\nDon’t worry, this should only take a minute.':
		'开始使用 Harper 之前，需要先做几项简单的准备。\n\n不用担心，一分钟左右就好。',
	'You control what leaves your device': '哪些内容离开你的设备，由你决定',
	'Harper’s own rules run on your device (设备). AI checking sends sentences to your AI service only after you add an API key (密钥) or choose a model on your Mac. To check and fix your writing in other apps, Harper needs Accessibility (辅助功能) permission (权限).':
		'Harper 自带的规则在你的设备上运行。只有添加了 API 密钥，或选了在这台 Mac 上运行的模型，AI 检查才会把句子发给你选的 AI 服务。要在其他应用里检查和修改文字，Harper 需要“辅助功能”权限。',
	'Enable TextEdit': '打开“文本编辑”',
	'The Harper community is constantly adding support for new text editors. If we haven’t marked a text editor as “supported” already, you can override this option yourself.\n\nLet’s try that now. Go ahead and enable “TextEdit”. Once you do, Harper will start checking your grammar in that app.':
		'Harper 社区在不断支持更多的编辑器。还没有标为“支持”的应用，你也可以自己打开。\n\n现在来试一下：打开“文本编辑”（TextEdit），Harper 就会开始检查你在里面写的英语。',
	'Try Harper': '试用 Harper',
	'Now that you’ve enabled TextEdit, go ahead and open it. Write something like, “This is an test.”\n\nYou should see Harper jump in to fix that mistake.':
		'现在打开“文本编辑”，输入一句英语，例如 “This is an test.”\n\nHarper 会标出其中的错误并给出改法。',
	Ready: '准备好了',
	'Okay! Now we’re ready to go.\n\nDon’t let your dreams be dreams. Write anything, anywhere and Harper will be there to catch your mistakes.':
		'设置完成，可以开始了。\n\n在打开了检查的应用里放心写，Harper 会帮你找出错误。',
	'Starting Harper...': '正在启动 Harper……',
	'Retry Starting Harper': '重新启动检查',
	'Unable to start Harper: {error}': '无法启动 Harper：{error}',
	'The Harper service did not start. Please try again.': 'Harper 的检查服务没有启动，请重试。',
	'Open System Settings (or use the button below).': '打开“系统设置”（也可以点下面的按钮）。',
	'Go to': '进入',
	'Privacy & Security → Device Control and Data Access':
		'隐私与安全性 → 辅助功能（Device Control and Data Access）',
	'and enable {app}.': '打开 {app} 的开关。',
	'Come back here to continue.': '回到这里继续。',
	'Open System Settings': '打开“系统设置”',
	'Permission granted': '已获得权限',
	'Waiting for permission…': '正在等待授权……',
	'Permission check unavailable': '无法检查权限',
	'Checking permission…': '正在检查权限……',
	'Having trouble?': '遇到问题？',
	'If you’ve already granted permission and Harper isn’t detecting it, try restarting Harper. If that doesn’t help, remove {app} from the permission list and add it again.':
		'如果已经授权但 Harper 没有识别到，请重启 Harper。仍然不行的话，把 {app} 从权限列表里移除，再重新添加。',
	'Unable to set up Accessibility: {error}': '无法设置辅助功能权限：{error}',
	'Unable to open System Settings: {error}': '无法打开“系统设置”：{error}',
	'Loading integration state...': '正在读取应用设置……',
	'Enabling TextEdit...': '正在打开“文本编辑”的检查……',
	'TextEdit enabled. Harper will check your writing in this app.':
		'已打开。Harper 会检查你在“文本编辑”里写的文字。',
	'Retry Loading Integrations': '重新读取应用列表',
	'Enabling...': '正在打开……',
	'Unable to enable TextEdit: {error}': '无法打开“文本编辑”的检查：{error}',
	'Launching...': '正在启动……',
	'Launch TextEdit': '启动“文本编辑”',
	'Unable to launch TextEdit: {error}': '无法启动“文本编辑”：{error}',
	'Finishing...': '正在完成……',
	'Let’s go': '开始使用',
	'Unable to save onboarding progress: {error}. Please try again.':
		'无法保存引导进度：{error}。请重试。',
	'Unable to complete onboarding: {error}': '无法完成引导：{error}',
	'Unable to restart Harper: {error}. If needed, quit Harper and open the installed application again.':
		'无法重启 Harper：{error}。必要时请退出 Harper，再重新打开。',

	// AI checking
	'Check grammar with AI': '用 AI 检查语法',
	'AI checking': 'AI 检查',
	'Harper sends sentences to this service only while you use a selected input source.':
		'只在你勾选的输入法下，把句子发给下面选的服务。',
	Service: '服务',
	'Key saved': '密钥已保存',
	'No key': '未填密钥',
	'Runs on this Mac': '在这台 Mac 上运行',
	Custom: '自定义',
	'A relay or your own server': '中转站或自己的服务',
	'Harper still uses {current}. It switches to {name} after you add a key and choose a model.':
		'现在仍用 {current}。{name} 填好密钥、选好模型后才切换。',
	'Harper still uses {current}. It switches after you choose a model.':
		'现在仍用 {current}。选好模型后才切换。',
	'Harper still uses {current}. It switches after you add an address and a key, and choose a model.':
		'现在仍用 {current}。填好地址和密钥、选好模型后才切换。',
	'No key is saved. Harper uses only its own rules on this Mac.':
		'没有密钥。现在只用 Harper 自带的规则检查。',
	'API type': '接口',
	'OpenAI-compatible': 'OpenAI 兼容',
	'Anthropic-compatible': 'Anthropic 兼容',
	Address: '地址',
	'API key': '密钥',
	'No key needed': '不用密钥',
	Saved: '已保存',
	Replace: '更换',
	Delete: '删除',
	'Paste your key': '粘贴密钥',
	'Kept in Harper’s own keychain item.': '存在 Harper 自己的钥匙串条目里。',
	'If you change the address, add a key for the new one.': '换地址后，要重新填这个地址的密钥。',
	'Saved when you paste it. Then Harper gets the models.': '粘贴后自动保存，并获取模型。',
	'Get a key': '去拿密钥',
	Model: '模型',
	'Model: {model}': '模型：{model}',
	'Choose a model': '请选择模型',
	'Search models': '搜索模型',
	'Not listed? Enter a model name': '列表里没有？手动填写模型名',
	'Replace the key to get models': '换好密钥后重新获取',
	'Add a key to get models': '填好密钥后自动获取',
	'Getting models…': '正在获取模型…',
	'Model name': '模型名',
	'For example, {model}': '例如 {model}',
	Use: '使用',
	'No models': '没有模型',
	'Try again': '再试一次',
	Refresh: '重新获取',
	'This service does not list its models. Enter a model name.':
		'这个服务不提供模型列表。请填写模型名。',
	'Harper could not find {name}. Open it, then click Refresh.':
		'没找到 {name}。请先打开它，再点“重新获取”。',
	'{name} has no models yet. Download one, then click Refresh.':
		'{name} 里还没有模型。请先下载一个，再点“重新获取”。',
	'Your model has not changed.': '仍在用上面这个模型。',
	'The service does not list {model}. It may have a new name, or it may be gone. Keep it or choose another.':
		'服务的列表里没有 {model}，可能已改名或下线。你可以继续用，也可以另选。',
	'1 model found': '已获取 1 个模型',
	'{count} models found': '已获取 {count} 个模型',
	'just now': '刚刚',
	'{minutes} min ago': '{minutes} 分钟前',
	'Thinking level': '推理强度',
	'Choose a model first': '选好模型后显示',
	'Getting levels…': '正在获取档位…',
	'This model has no thinking levels.': '这个模型不能调推理强度。',
	Off: '关闭',
	On: '开启',
	Minimal: '最低',
	Low: '低',
	Medium: '中',
	High: '高',
	'Extra high': '超高',
	Max: '最高',
	Recommended: '推荐',
	'{model} does not accept {level}. Harper changed it back to Default. Checking continues.':
		'{model} 不接受“{level}”，已改回“跟随默认”。检查没有中断。',
	'More thinking is slower and costs more. Levels come from {name}.':
		'想得越多，越慢，也越贵。这些档位由 {name} 提供。',
	'This service does not say which levels it supports. Default is the safest choice.':
		'这个服务没说明支持哪些档位。先用“跟随默认”最稳。',
	'Testing…': '正在测试…',
	Test: '测试',
	'Works · {seconds} s': '可用 · {seconds} 秒',
	'Sends one sample sentence, never your own text.': '只发一句示例英文，不发你写的内容。',
	'Enter a correct address. Use HTTPS, or HTTP for a service on this Mac.':
		'地址不对。请用 HTTPS；在这台 Mac 上运行的服务可以用 HTTP。',
	'{name} did not accept this key. Use another key.': '{name} 不接受这把密钥。请换一把。',
	'{name} needs a key.': '{name} 需要密钥。',
	'{name} denied access. Check that your account can use this model.':
		'{name} 拒绝访问。请检查你的账号能不能用这个模型。',
	'{name} rejected the request. Check the address and the model name.':
		'{name} 拒绝了请求。请检查地址和模型名。',
	'You reached a limit of {name}. Try again later, or check your balance.':
		'{name} 的用量到上限了。请稍后再试，或检查余额。',
	'Harper could not reach {name}. Check your network.': '没连上 {name}，请检查网络。',
	'{name} took too long to answer. Try again later.': '{name} 太久没有回应。请稍后再试。',
	'Harper could not read the answer of {name}. Try another model.':
		'读不懂 {name} 的回答。请换一个模型试试。',
	'{name} is not working now. Try again later.': '{name} 现在出了故障。请稍后再试。',
	'Unable to load AI settings: {error}': '无法读取 AI 设置：{error}',
	'Unable to save AI settings: {error}': '无法保存 AI 设置：{error}',
	'Unable to save the key: {error}': '无法保存密钥：{error}',
	'Unable to delete the key: {error}': '无法删除密钥：{error}',
	'Harper could not read the keys in its keychain item.': '无法读取 Harper 钥匙串条目里的密钥。',
	'Local service': '本地服务',
	'Cloud and other computers': '云端和其他电脑',
	'Add a service': '添加服务',
	Connect: '连接',
	'Connecting…': '正在连接…',
	'Harper could not connect to this address. Start your local service, then try again.':
		'连不上这个地址。请先打开你的本地服务，再试一次。',
	'Its address is enough. Any app and any model works if it is compatible with OpenAI or Anthropic, such as llama.cpp, LM Studio, Ollama or Splash.':
		'填它的地址就行。只要和 OpenAI 或 Anthropic 的接口兼容，用什么软件、什么模型都可以，例如 llama.cpp、LM Studio、Ollama、Splash。',
	'Looking for services on this Mac…': '正在这台 Mac 上查找…',
	'Running on this Mac now. Click to add:': '正在这台 Mac 上运行的，点一下就能加：',
	'No running service found. You can still enter an address.':
		'没有找到正在运行的服务。你也可以自己填地址。',
	'Search again': '重新查找',
	'Needs a key': '要密钥',
	'1 model': '1 个模型',
	'{count} models': '{count} 个模型',
	'Add {name}': '添加 {name}',
	'Your sentences leave this Mac': '句子会离开这台 Mac',
	'Other service': '其他服务',
	'A relay, or another computer at home': '中转站，或家里另一台电脑',
	'A new service is off. Turn it on when it is ready.': '新加的服务先是关闭的，设好后自己打开。',
	Name: '名称',
	'Your choice. Harper uses this name in its messages and menu.':
		'自己起。提示和菜单里都用这个名字。',
	'The address that your local service shows. It can run in any app.':
		'填本地服务自己显示的地址。用什么软件运行都可以。',
	'For most local services, choose “OpenAI-compatible”.': '大多数本地服务选“OpenAI 兼容”。',
	'This Mac': '这台 Mac',
	'No key needed. Add one only if the service asks for it.': '不用密钥，需要时才填',
	'No models found. Download one and click Refresh, or enter a model name.':
		'没有找到模型。请先下载一个，再点“重新获取”；也可以自己填模型名。',
	'Harper could not find {name}. Open it, then try again.':
		'“{name}”没有打开。请先打开它，再试一次。',
	'{name} took too long to answer. Try again, or choose a smaller model.':
		'{name} 太久没有回应。请再试一次，或换一个小一点的模型。',
	'{name} could not run this model. This Mac may not have enough free memory. Try a smaller model.':
		'{name} 运行不了这个模型，可能是这台 Mac 的内存不够。请换一个小一点的模型。',
	'You can also enter a name.': '也可以自己填名字。',
	'Enter a correct address first': '先填正确的地址',
	'thinking off': '推理关闭',
	'Model runs on': '模型在哪',
	'Another place': '别的地方',
	'If this address passes sentences on to another computer, choose “Another place”. The service then moves to the group below.':
		'如果这个地址会把句子转给别的电脑，请选“别的地方”。它会移到下面一组。',
	'{name} says that this model runs in another place.': '{name} 表示这个模型在别的地方运行。',
	'Move up': '上移',
	'Move down': '下移',
	'Delete this service': '删除这个服务',
	'Delete it': '确定删除',
	'Delete it and its key': '确定删除，密钥也会删掉',
	'A local model answers sooner with thinking off.': '关闭推理，本地模型回答更快。',
	'Harper sends sentences to the services that are on, only while you use a selected input source.':
		'Harper 只在你勾选的输入法下，把句子交给下面打开的服务。',
	'AI checking is off. Harper sends nothing.': 'AI 检查已关闭，不会发送任何句子。',
	'No service is on. Harper uses only its own rules.': '没有打开任何服务。Harper 只用自己的规则。',
	'Only local services. Harper never changes to the cloud.': '只用本地服务，不会改用云端。',
	'If none of them works, Harper uses only its own rules.': '它们都不行时，Harper 只用自己的规则。',
	'Order now:': '现在的顺序：',
	'Harper uses the next one only if the one before fails.': '前面的不行，才换下一个。',
	'Sentences may leave this Mac and go to {names}.': '句子可能会离开这台 Mac，发给 {names}。',
	'Sentences leave this Mac and go to {names}.': '句子会离开这台 Mac，发给 {names}。',
	'Runs on this Mac. Always first, from top to bottom.':
		'在这台 Mac 上运行。总是先用，从上往下试。',
	'All off. They get no sentences.': '都没有打开，不会收到句子。',
	'Only if the ones above fail. May cost money.': '上面的都不行时才用，可能收费。',
	'From top to bottom. May cost money.': '从上往下试，可能收费。',
	'thinking on': '推理开启',
	'thinking minimal': '推理最低',
	'thinking low': '推理低',
	'thinking medium': '推理中',
	'thinking high': '推理高',
	'thinking extra high': '推理超高',
	'thinking max': '推理最高',
	'No model yet': '还没有模型',
	'Add a key first': '先填密钥',
	'Test passed': '测试可用',
	'Test failed': '测试没通过',
	'Use {name}': '使用 {name}',
	'Settings of {name}': '{name} 的设置',
	'The address is on this Mac, but the model runs in another place. Your sentences leave this Mac.':
		'地址在这台 Mac 上，但模型在别的地方运行，你的句子会离开这台 Mac。',
	'You can add the same service twice, with different models.':
		'同一个服务也可以加两次，用不同的模型。',
	'Turned off': '已关闭',
	'Last answer': '上次由它回答',
	'Not running': '没有打开',
	'Cannot connect': '连不上',
	'Too slow': '回答太慢',
	'Key does not work': '密钥不能用',
	'Does not have this model': '没有这个模型',
	'No credit left': '没有额度了',
	'At its usage limit': '用得太多，被限制了',
	'Refused the request': '拒绝了请求',
	'Unreadable answers': '回答读不懂',
	'Has an error': '出错了',
	'Runs in another place': '模型在别的地方运行',
	'“{name}”: {problem}': '“{name}”{problem}',
	'Harper now uses {name}.': '现在改用 {name}。',
	'Sentences go to {name} and may cost money.': '句子会发给 {name}，可能收费。',
	'When it is open, Harper changes back by itself.': '它打开后，Harper 会自己换回来。',
	'When this is solved, Harper changes back by itself.': '问题解决后，Harper 会自己换回来。',
	'Try now': '现在再试',
	'The model of {name} is still the old one. You closed its settings before Harper knew where {model} runs. Choose it again.':
		'{name} 还在用原来的模型。Harper 还没查到 {model} 在哪里运行，你就关上了它的设置。请再选一次。',
};

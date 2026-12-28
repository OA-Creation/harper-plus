//! The Chinese text of the popup, the "Fix all" preview and the menu bar menu. The English text
//! stays where it is used and is also the key here.

use crate::ui_language::UiLanguage;
use std::cell::Cell;

thread_local! {
    static CURRENT: Cell<UiLanguage> = const { Cell::new(UiLanguage::English) };
}

/// Sets the language of [`tr`] and [`tr_with`] on this thread, which must be the one that draws.
pub fn set_language(language: UiLanguage) {
    CURRENT.set(language);
}

/// Translates a text of the interface. Text without a translation stays in English.
pub fn tr(text: &str) -> &str {
    tr_in(CURRENT.get(), text)
}

pub fn tr_in(language: UiLanguage, text: &str) -> &str {
    match language {
        UiLanguage::English => text,
        UiLanguage::Chinese => chinese(text).unwrap_or(text),
    }
}

/// Translates a text and replaces each `{name}` with its value.
pub fn tr_with(text: &str, values: &[(&str, &str)]) -> String {
    fill(tr(text), values)
}

pub fn fill(mut rest: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::new();
    while let Some(start) = rest.find('{') {
        filled.push_str(&rest[..start]);
        rest = &rest[start..];
        let value = values
            .iter()
            .find_map(|(name, value)| Some((*value, rest.strip_prefix(&format!("{{{name}}}"))?)));
        let (value, after) = value.unwrap_or_else(|| rest.split_at(1));
        filled.push_str(value);
        rest = after;
    }
    filled + rest
}

fn chinese(text: &str) -> Option<&'static str> {
    Some(match text {
        // Menu bar
        "Toggle Service" => "开始或暂停检查",
        "Show Formal and Casual Versions" => "显示书面和口语说法",
        "Open Editor" => "打开编辑器",
        "Settings" => "设置",
        "Report Issue" => "反馈问题",
        "Quit" => "退出",
        "AI uses {name}" => "AI 正在用 {name}",
        "“{name}” is not running" => "“{name}”没有打开",
        "Cannot connect to “{name}”" => "连不上“{name}”",
        "“{name}” is too slow" => "“{name}”回答太慢",
        "The key of “{name}” does not work" => "“{name}”的密钥不能用",
        "“{name}” does not have this model" => "“{name}”没有这个模型",
        "“{name}” has no credit left" => "“{name}”没有额度了",
        "“{name}” is at its usage limit" => "“{name}”用得太多，被限制了",
        "“{name}” refused the request" => "“{name}”拒绝了请求",
        "Harper cannot read the answers of “{name}”" => "“{name}”的回答读不懂",
        "“{name}” has an error" => "“{name}”出错了",
        "“{name}” runs its model in another place" => "“{name}”的模型在别的地方运行",

        // Popup
        "Tip" => "小提示",
        "No replacements" => "没有建议的改法",
        "No replacements for \"{word}\"" => "“{word}”没有建议的改法",
        "See all {count} places" => "看全部 {count} 处修改",
        "See all the fixes before Harper makes them" => "修改前先看全部改动",
        "Go to Harper settings" => "打开 Harper 设置",
        "Click to go to Harper settings" => "点击打开 Harper 设置",
        "Close" => "关闭",
        "From {name}" => "来自 {name}",
        "From {name} (cloud)" => "来自 {name}（云端）",
        "Dismiss" => "忽略",
        "Ignore this lint" => "不再提示这一处",
        "Add word to user dictionary" => "把这个词加入个人词典",
        "Disable this rule" => "停用这条规则",
        "Disable the rule that produced this lint" => "以后不再用这条规则检查",
        "Replace" => "替换",
        "Insert After" => "在后面插入",
        "Remove" => "删除",
        "Click to replace \"{old}\" with \"{new}\"" => "点击把“{old}”改成“{new}”",
        "Click to insert \"{new}\" after \"{old}\"" => "点击在“{old}”后面插入“{new}”",
        "Click to remove \"{old}\"" => "点击删除“{old}”",
        "Harper stopped because it could not confirm (确认) a change. Some changes may already be made. Check your text." => {
            "Harper 无法确认修改是否成功，已经停下。部分修改可能已经写入，请检查你的文字。"
        }

        "Nothing was changed. Your text has a picture or a file, and this fix could remove it. Please make the change yourself." => {
            "没有修改，原文没动。文字里有图片或文件，这样改可能会弄丢它们，请自己手动改。"
        }

        // "Fix all" preview
        "Make all {count} changes" => "全部修改 {count} 处",
        "Make {count} of {all} changes" => "修改选中的 {count} 处",
        "Make the ticked changes" => "只改打勾的",
        "Scroll down for more" => "往下滚看其余",
        "Select none" => "全不选",
        "Select all" => "全选",
        "Click to include or leave out this change" => "点击选中或去掉这一处",
        "Cancel" => "取消",
        "Change nothing" => "不做任何修改",
        "Make {count} changes now" => "先改这 {count} 处",
        "The AI check is still running. New changes appear here. Sentences left: {count}" => {
            "AI 还在检查 {count} 句，新的修改会自己加进来。"
        }
        "The AI check did not finish. Some changes may be missing. Try again later." => {
            "AI 检查没有完成，下面的修改可能不全。请稍后再试。"
        }
        "Found {count} so far" => "已找到 {count} 处",
        "{count} in all, {open} for you to check" => "共 {count} 处，{open} 处要你看",
        "New" => "新",
        "Not changed automatically: {count}" => "这 {count} 处不会自动改",
        "There is more than one fix. Pick one to add it." => "有几种改法，选一个就加入修改。",
        "There is no ready fix. Change it yourself." => "没有现成的改法，要自己改。",
        "Nothing to fix automatically" => "没有可以自动修复的错误",
        "1 change" => "共 1 处修改",
        "{count} changes" => "共 {count} 处修改",
        "added" => "加上",
        "removed" => "删除",
        "a space" => "空格",
        "{count} spaces" => "{count} 个空格",

        // Strip with the other versions of a sentence
        "Formal" => "书面",
        "Casual" => "口语",
        "Two other ways to say this sentence" => "光标这句的另外两种说法",
        "Another way to say this sentence" => "光标这句的另一种说法",
        "At the cursor: {sentence}" => "光标这句：{sentence}",
        "Use this" => "换成这句",
        "Replace the sentence at the cursor with this version" => "把光标这句换成这种说法",
        "Not replaced. Your text is unchanged. Did the text, the app or the input source change?" => {
            "没有换，原文没动。可能是文字、应用或输入法刚变过。"
        }
        "Show this version" => "看这一种说法",
        "Fold" => "收起",
        "Fold it in this app. Nothing is sent while it is folded." => {
            "在这个应用里收起。收起时不发给 AI。"
        }
        "Show other ways to say the sentence at the cursor" => "看光标这句的另外两种说法",
        "Thinking of a formal and a casual version…" => "正在想书面和口语的说法……",
        "Could not get the two versions. Corrections still work." => {
            "两种说法没有拿到。改错不受影响。"
        }
        "Try again" => "再试一次",
        "Ask the AI service once more" => "再问一次 AI",
        "This sentence is already natural. No need to change it." => "这句已经很自然，不用换。",

        // Kinds of errors
        "Agreement" => "一致",
        "BoundaryError" => "分词",
        "Capitalization" => "大小写",
        "Eggcorn" => "音近误用",
        "Enhancement" => "润色",
        "Formatting" => "格式",
        "Grammar" => "语法",
        "Malapropism" => "近音词误用",
        "Miscellaneous" => "其他",
        "Nonstandard" => "不标准用法",
        "Punctuation" => "标点",
        "Readability" => "可读性",
        "Redundancy" => "多余",
        "Regionalism" => "地区用法",
        "Repetition" => "重复",
        "Spelling" => "拼写",
        "Style" => "文风",
        "Typo" => "笔误",
        "Usage" => "用法",
        "Word Choice" => "用词",
        "Word Order" => "词序",

        // Tips
        "Add names and technical terms in Settings → Dictionary." => {
            "人名和专业词可以在设置 → 词典里添加。"
        }
        "Use Dismiss to ignore a suggestion without disabling its rule." => {
            "点“忽略”只会跳过这一处，不会停用规则。"
        }
        "Disable an unwanted rule from the suggestion popup. Re-enable it in Settings → Rules." => {
            "不需要的规则可以在弹窗里停用，以后在设置 → 规则里重新启用。"
        }
        "Choose your English dialect in Settings → General." => "在设置 → 通用里选择英语类型。",
        "Want fewer interruptions? Try a 300 ms checking delay in Settings → General." => {
            "想少被打断，可以在设置 → 通用里把等待时间设为 300 毫秒。"
        }
        "Choose which apps Harper checks in Settings → Integrations." => {
            "在设置 → 应用里选择 Harper 检查哪些应用。"
        }
        "Use the settings button in this popup to open Harper’s preferences." => {
            "点弹窗里的设置按钮，可以打开 Harper 设置。"
        }
        "Harper’s own rules run on your device. If AI checking is on and set up, your sentences also go to the AI service you chose." => {
            "Harper 自带的规则在你的设备上运行。打开并设置好 AI 检查后，句子还会发给你选的 AI 服务。"
        }
        "Read a sentence aloud to catch awkward phrasing." => {
            "把句子读出来，更容易发现不通顺的地方。"
        }
        "Use consistent terminology so readers can follow your ideas." => {
            "同一个概念用同一个词，读者更容易看懂。"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint_kind_color::LINT_KINDS;

    #[test]
    fn every_error_kind_has_a_chinese_name() {
        for kind in LINT_KINDS {
            assert!(chinese(&kind.to_string()).is_some(), "{kind}");
        }
    }

    #[test]
    fn values_are_filled_in_once_in_both_languages() {
        let text = "Click to replace \"{old}\" with \"{new}\"";
        let values = [("old", "{new} {"), ("new", "their")];
        set_language(UiLanguage::English);
        assert_eq!(
            tr_with(text, &values),
            "Click to replace \"{new} {\" with \"their\""
        );
        set_language(UiLanguage::Chinese);
        assert_eq!(tr_with(text, &values), "点击把“{new} {”改成“their”");
        assert_eq!(tr("New upstream text"), "New upstream text");
    }
}

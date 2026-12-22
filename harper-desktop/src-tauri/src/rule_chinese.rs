//! One Chinese sentence for each of the most common rules of Harper. Their own messages are only
//! in English.

const THERE: &str = "there 是“那里”或“有”，their 是“他们的”，they're 是 they are 的缩写。";
const COMPARATIVE: &str = "better、best 这类词本身就是比较级或最高级，前面不再加 more 或 most。";
const LONG_TIME: &str = "“很久”是 a long time；along 是另一个词，表示“沿着”。";
const AFTER_DESPITE: &str =
    "despite 是介词，后面接名词或动词 -ing 形式；要接完整的句子，用 although。";
const NO_AFTER_NOT: &str = "前面已经有 not，后面用 any，不再用 no。";

/// Rules that are not here have no Chinese sentence. Each sentence must be true for everything that
/// its rule flags, so check it against the source and the tests of the rule.
const RULES: &[(&str, &str)] = &[
    // Spelling, capital letters, spaces and punctuation
    (
        "CapitalizePersonalPronouns",
        "表示“我”的 I 永远大写，I'm、I've 这类缩写也一样。",
    ),
    ("CommaFixes", "英文用半角逗号，逗号前面不空格，后面空一格。"),
    (
        "DiscourseMarkers",
        "however、for example 这类词语放在句首时，后面要加逗号。",
    ),
    ("LongSentences", "这句话超过 40 个词，拆成几句会更好读。"),
    (
        "MergeWords",
        "这两段应该连成一个词，中间不空格；如果是缩写，要用撇号连起来。",
    ),
    ("Months", "英文月份的首字母要大写。"),
    (
        "OrthographicConsistency",
        "这个词的大小写和词典里的写法不一样。",
    ),
    ("QuoteSpacing", "引号和外面的词之间要有空格。"),
    (
        "RepeatedWords",
        "同一个词连着写了两次：可能多打了一个，也可能其中一个该是别的词。",
    ),
    ("SentenceCapitalization", "句子的第一个字母要大写。"),
    ("Spaces", "空格多了：词和词之间只空一格，句末标点前不空格。"),
    (
        "SpellCheck",
        "词典里没有这个写法：可能拼错了，也可能是人名、新词或其他地区的拼法。",
    ),
    ("SplitWords", "这里可能少了一个空格，像是两个词连在了一起。"),
    ("UnclosedQuotes", "引号要成对，这里少了另一半。"),
    (
        "WrongApostrophe",
        "这里要用撇号（'），不是分号、反引号这类符号。",
    ),
    // One word or two
    ("AllReady", "already 是“已经”，all ready 是“全都准备好了”。"),
    ("CompoundNouns", "这两个词合起来是一个名词，要连着写。"),
    ("EveryTime", "every time 是两个词，要分开写。"),
    (
        "Everyday",
        "every day 是“每天”，everyday 是形容词“日常的”。",
    ),
    ("Nowadays", "nowadays 表示“如今”，是一个词，结尾有 s。"),
    (
        "PhrasalVerbAsCompoundNoun",
        "这类词连着写是名词，作动词时要分开写，例如 set up。",
    ),
    // Words that look or sound alike
    ("Cant", "can't 是 cannot 的缩写，撇号不能省。"),
    (
        "ItsContraction",
        "its 是“它的”；表示 it is 或 it has 要写 it's。",
    ),
    (
        "ItsPossessive",
        "it's 是 it is 或 it has 的缩写；“它的”是 its，没有撇号。",
    ),
    (
        "LetsConfusion",
        "let's 就是 let us，用来提议“我们一起做”；lets 是“允许、让”。",
    ),
    (
        "Lots",
        "“很多”是 a lot 或 lots，不写 a lots 或 lot's；a lot's 是 a lot is/has 的缩写。",
    ),
    (
        "NounVerbConfusion",
        "这个词的名词和动词写法不同，例如 advice 是名词，advise 是动词。",
    ),
    (
        "PassedPast",
        "past 是“经过、过去的”，passed 是动词 pass 的过去式和过去分词。",
    ),
    ("PossessiveYour", "“你的”是 your；想说“你是”，用 you're。"),
    (
        "PronounContraction",
        "you're 是 you are，your 是“你的”；we're 是 we are，were 是 be 的过去式。",
    ),
    ("QuiteQuiet", "quite 是“相当”，quiet 是“安静的”。"),
    ("Respond", "respond 是动词“回应”，response 是名词。"),
    (
        "TheDifferenceBetween",
        "difference 是名词“区别”，different 是形容词“不同的”。",
    ),
    ("TheirToThere", THERE),
    ("TheirToTheyre", THERE),
    ("ThereOwn", THERE),
    ("ThereToTheir", THERE),
    ("TheyreToTheir", THERE),
    ("ThenThan", "than 用来比较，then 是“然后、那时”。"),
    ("ThatThan", "和别的东西比较时用 than，不用 that。"),
    ("ThingThink", "think 是动词“想”，thing 是名词“东西”。"),
    (
        "ToLoseTooLoose",
        "lose 是“丢、输”，loose 是“松的”；to lose 是“去丢、去输”，too loose 是“太松”。",
    ),
    (
        "ToTwoToo",
        "too 是“也”或“太”；to 是介词，或放在动词原形前面。",
    ),
    (
        "WereWhere",
        "were 是 be 的过去式，where 是“哪里、在……的地方”。",
    ),
    (
        "WorseOrWorst",
        "worse 是比较级“更差”，worst 是最高级“最差”。",
    ),
    (
        "YourPredicateAdjective",
        "“你很……”用 you're（you are）；your 是“你的”。",
    ),
    // Verb forms and agreement
    ("BeAgree", "agree 本身就是动词，前面不加 be 动词。"),
    ("DidPast", "did 已经表示过去，后面的动词用原形。"),
    (
        "DoubleModal",
        "can、will、should 这类情态动词不能两个连用，只留一个。",
    ),
    ("IAmAgreement", "主语 I 配 am，不配 are。"),
    (
        "IfWouldve",
        "if 后面假设过去没发生的事，用 had 加过去分词，不用 would have。",
    ),
    (
        "InflectedVerbAfterTo",
        "这里的 to 后面接动词原形，动词不加 -s 或 -ed。",
    ),
    (
        "LookingForwardTo",
        "look forward to 的 to 是介词，后面的动词用 -ing 形式。",
    ),
    (
        "MissingTo",
        "want、need、ready 这类词后面接动词时，中间要加 to。",
    ),
    (
        "ModalBeAdjective",
        "can、will、should 这类情态动词后面接形容词或过去分词时，中间要有 be。",
    ),
    (
        "ModalOf",
        "would、could、should 后面是 have，不是 of；两个词读快了很像。",
    ),
    (
        "NotOnlyInversion",
        "not only 引出句子时要倒装，be 动词放到主语前面。",
    ),
    ("Payed", "pay 的过去式是 paid，overpay 的是 overpaid。"),
    (
        "ProgressiveNeedsBe",
        "正在做用 be 加 -ing，一直在做用 have been 加 -ing，have 不能直接加 -ing。",
    ),
    (
        "PronounInflectionBe",
        "he、she、it 用 is 或 was，we、you、they 用 are 或 were，I 用 am 或 was。",
    ),
    (
        "PronounVerbAgreement",
        "一般现在时：he、she、it 后面的动词用第三人称单数，I、you、we、they 后面用原形。",
    ),
    (
        "RegularIrregulars",
        "这个词的变化有特殊写法，不能直接加 -s、-ed、-er 或 -est。",
    ),
    (
        "SimplePastToPastParticiple",
        "完成时（have 加动词）和被动（be 加动词）用过去分词，不用过去式。",
    ),
    ("SingleBe", "两个 be 动词连着用了，只留一个。"),
    ("SupposedTo", "“应该”是 be supposed to，结尾的 d 不能省。"),
    (
        "ThereIsAgreement",
        "there is/was 后面接单数或不可数名词，there are/were 后面接复数。",
    ),
    (
        "UseToUsedTo",
        "be 或 get 后面要写 used to，结尾的 d 不能省。",
    ),
    ("WillNonLemma", "will 和 shall 后面的动词用原形。"),
    (
        "WishCould",
        "wish 后面说的是难以实现的愿望，用 could，不用 can。",
    ),
    ("WorthToDo", "worth 后面的动词用 -ing 形式，不用 to。"),
    // Nouns, articles and pronouns
    ("AdvantageOf", "“利用”是 take advantage of，of 不能省。"),
    (
        "AnA",
        "后面的词以元音开头用 an，以辅音开头用 a；看读音，不看字母。",
    ),
    (
        "AnAnother",
        "another 本身就是 an 加 other，前面不再加 a 或 an。",
    ),
    (
        "EachOthersPossessive",
        "“彼此的”是 each other's，撇号在 s 前面。",
    ),
    (
        "FewUnitsOfTimeAgo",
        "“几天前”这类说法用 a few；few 不加 a 表示“几乎没有”。",
    ),
    ("ForALongTime", LONG_TIME),
    ("ALongTime", LONG_TIME),
    (
        "FriendOfMe",
        "friend of、enemy of 后面用 mine、yours 这类词，不用 me、you。",
    ),
    ("InAHurry", "“匆忙”是 in a hurry，a 不能省。"),
    ("InDetail", "“详细地”是 in detail，detail 用单数。"),
    ("LongTimeAgo", "“很久以前”是 a long time ago，a 不能省。"),
    (
        "MassNouns",
        "这是不可数名词：没有复数，前面也不直接用 a、many、each 这类词。",
    ),
    (
        "MissingDeterminer",
        "单数可数名词前面通常要有 a、an、the 这类词。",
    ),
    ("MostOfTheTimes", "“大部分时候”里的 time 不可数，不加 s。"),
    (
        "OneOfTheSingular",
        "one of the 是“其中之一”，后面用复数名词。",
    ),
    ("SomeOfThe", "some 后面接 the 时，中间要加 of。"),
    (
        "TheAnother",
        "the 和 another 不能连用：“另外那个”用 the other，“再一个”用 another。",
    ),
    ("TheMy", "the 和 my、your 这类词不能连用，只留一个。"),
    (
        "TheyToThem",
        "they 作主语；放在动词或介词后面作宾语时用 them。",
    ),
    // Fixed combinations
    ("AfterLater", "after 和 later 意思重复，只留一个。"),
    (
        "AllowTo",
        "allow 后面先说允许谁，再接 to；不说是谁时，动词用 -ing 形式。",
    ),
    (
        "ArriveTo",
        "arrive 后面用 at 或 in，不用 to：小地点用 at，城市和国家用 in。",
    ),
    ("AskNoPreposition", "ask、tell 后面直接接人，不加 to。"),
    ("AwareOf", "“意识到”是 aware of，介词用 of。"),
    ("DependOf", "“取决于、依靠”是 depend on，介词用 on。"),
    ("DespiteItIs", AFTER_DESPITE),
    (
        "DespiteOf",
        "“尽管”是 despite 或 in spite of，despite 后面不加 of。",
    ),
    ("DespiteSubject", AFTER_DESPITE),
    ("Discuss", "discuss 后面直接接讨论的内容，不加 about。"),
    ("DoMistake", "“犯错”是 make a mistake，不用 do。"),
    (
        "ExplainMe",
        "explain 后面不能直接接听的人，要加 to，例如 explain to me。",
    ),
    ("GoodAt", "擅长或不擅长某事是 good at、bad at，介词用 at。"),
    (
        "HowItLooksLike",
        "how 和 like 不能同时用：例如 how it looks，或 what it looks like。",
    ),
    ("InterestedIn", "“对……感兴趣”是 interested in，介词用 in。"),
    ("LastNight", "“昨晚”是 last night，不说 yesterday night。"),
    ("LetToDo", "let 后面接人，再直接接动词原形，不加 to。"),
    (
        "LookForwardTo",
        "“期待”是 look forward to，不用 forwards，也不用 for。",
    ),
    (
        "OpenTheLight",
        "打开电灯、电视这类电器用 turn on 或 switch on，不用 open。",
    ),
    (
        "QuantifierNeedsOf",
        "a lot 和 a couple 后面接名词时，中间要加 of。",
    ),
    ("QuiteMany", "“相当多”是 quite a few，不说 quite many。"),
    (
        "ResponsibleFor",
        "“对……负责”是 responsible for，介词用 for。",
    ),
    (
        "SeemsLikeAdjective",
        "look、feel、sound 这类词后面直接接形容词，不加 like。",
    ),
    ("SimilarLike", "“和……相似”是 similar to，不用 like。"),
    (
        "SinceDuration",
        "since 后面接起点，例如 two days ago；说一段时长用 for。",
    ),
    (
        "TakeALookTo",
        "take a look、have a look 后面接看的东西时用 at，不用 to。",
    ),
    ("TakeCareOf", "“照顾、处理”是 take care of，介词用 of。"),
    ("TakeMedicine", "“吃药”用 take 或 swallow，不用 eat。"),
    // Said twice or too informal
    ("AdjectiveDoubleDegree", COMPARATIVE),
    ("DoubleNegative", NO_AFTER_NOT),
    (
        "Gonna",
        "gonna 是 going to 的口语写法，已经含 to，后面不再加 to 或 a；正式写作不用。",
    ),
    (
        "Gotta",
        "gotta 是 got to 的口语写法，已经含 to，后面不再加 to 或 a；正式写作不用。",
    ),
    ("HaveNegNoAny", NO_AFTER_NOT),
    ("MoreBetter", COMPARATIVE),
    (
        "SufficientEnough",
        "sufficient 和 enough 都是“足够”，只留一个。",
    ),
    ("Unless", "unless 本身就是“除非”，后面不再加 if。"),
    (
        "VeryLess",
        "very、too 这类词不能修饰 less：“少得多”是 much less，“很少”是 very little 或 very few。",
    ),
    (
        "Wanna",
        "wanna 是 want to 的口语写法，已经含 to，后面不再加 to 或 a；正式写作不用。",
    ),
];

/// The Chinese sentence for the rule with this name.
pub fn rule_chinese(rule_name: &str) -> Option<&'static str> {
    RULES
        .iter()
        .find(|(name, _)| *name == rule_name)
        .map(|(_, chinese)| *chinese)
}

/// The message of a rule with its Chinese sentence, if it has one, on the next line.
pub fn message_with_chinese(rule_name: &str, message: &str) -> String {
    match rule_chinese(rule_name) {
        Some(chinese) => format!("{message}\n{chinese}"),
        None => message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use harper_core::{
        Dialect,
        linting::{FlatConfig, LintGroup},
        spell::FstDictionary,
    };

    use super::*;

    #[test]
    fn every_rule_is_an_enabled_rule_of_harper() {
        let group = LintGroup::new_curated(FstDictionary::curated(), Dialect::American);
        let enabled = FlatConfig::new_curated();
        let missing: Vec<_> = RULES
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !group.contains_key(name) || !enabled.is_rule_enabled(name))
            .collect();
        assert!(
            missing.is_empty(),
            "Harper renamed, removed or turned off these rules: {missing:?}"
        );
    }

    #[test]
    fn no_rule_is_listed_twice() {
        let names: HashSet<_> = RULES.iter().map(|(name, _)| name).collect();
        assert_eq!(names.len(), RULES.len());
    }

    #[test]
    fn a_rule_without_a_sentence_keeps_its_message() {
        assert_eq!(message_with_chinese("NoSuchRule", "Message."), "Message.");
        assert_eq!(
            message_with_chinese("LastNight", "Message."),
            "Message.\n“昨晚”是 last night，不说 yesterday night。"
        );
    }
}

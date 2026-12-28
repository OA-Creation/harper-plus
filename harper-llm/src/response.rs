//! Parses the model's answer.

use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;

/// One changed sentence, as the model returns it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Fix {
    /// The 1-based sentence id from the user prompt.
    /// Some models (Qwen3.5 9B) write it as a string: `"id":"1"`.
    #[serde(deserialize_with = "number_or_string")]
    pub id: usize,
    /// The full corrected sentence (still masked).
    pub text: String,
    #[serde(default, deserialize_with = "text_or_empty")]
    pub kind: String,
    #[serde(default, deserialize_with = "text_or_empty")]
    pub why: String,
    /// The single changes in the sentence, each with its own reason (prompt version 4).
    /// Older answers and some models do not have them.
    #[serde(default, deserialize_with = "valid_changes")]
    pub changes: Vec<Change>,
}

/// One change inside a corrected sentence, as the model describes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "RawChange")]
pub struct Change {
    /// The words of the original sentence that the change replaces (still masked).
    pub old: String,
    /// The words that replace them (still masked).
    pub new: String,
    pub kind: String,
    /// The reason in English, then the Chinese one on its own line when the model gave it.
    pub why: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawChange {
    #[serde(deserialize_with = "text_or_empty")]
    old: String,
    #[serde(deserialize_with = "text_or_empty")]
    new: String,
    #[serde(deserialize_with = "text_or_empty")]
    kind: String,
    #[serde(deserialize_with = "text_or_empty")]
    why: String,
    #[serde(deserialize_with = "text_or_empty")]
    zh: String,
}

impl From<RawChange> for Change {
    fn from(raw: RawChange) -> Self {
        let zh = raw.zh.trim();
        let mut why = raw.why.trim().to_owned();
        if !why.is_empty() && !zh.is_empty() {
            why = format!("{why}\n{zh}");
        }
        Self {
            old: raw.old,
            new: raw.new,
            kind: raw.kind,
            why,
        }
    }
}

/// What the model answered for one batch.
#[derive(Debug)]
pub struct Answer {
    pub fixes: Vec<Fix>,
    /// The answer stopped early, so a sentence without a fix is not known to be correct.
    pub cut_off: bool,
}

/// Reads a `usize` that is written as a JSON number or as a string with a number.
fn number_or_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(usize),
        Text(String),
    }

    match Id::deserialize(deserializer)? {
        Id::Number(number) => Ok(number),
        Id::Text(text) => text.trim().parse().map_err(serde::de::Error::custom),
    }
}

/// Reads an optional text. An unexpected value such as `null` must not lose the fix.
fn text_or_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_str().unwrap_or_default().to_owned())
}

/// Reads the changes that have the right form. A correction without its change has no reason, and
/// is then not shown.
fn valid_changes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Change>, D::Error> {
    Ok(valid_items(&Value::deserialize(deserializer)?))
}

/// The items of a JSON list that have the right form.
fn valid_items<T: DeserializeOwned>(list: &Value) -> Vec<T> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| T::deserialize(item).ok())
        .collect()
}

/// Parses the assistant text returned by the transport.
///
/// Models do not always answer with only one JSON object, even without a schema:
/// - The JSON can be inside a code fence or after a "thinking" block.
/// - Gemma 4 sometimes corrects itself in the answer ("Wait, I need to correct the error.")
///   and writes a second JSON object. The last object with a `fixes` list is the final answer.
/// - `{}` and `[]` mean that nothing needs fixing.
/// - Sometimes one fix in the list is not valid JSON (`"why="...`) or has no usable text. Then
///   the other fixes are kept: the parser reads each fix object on its own.
/// - The answer can stop in the middle of the list, at the output limit of the service. Then the
///   finished fixes are kept, and [`Answer::cut_off`] is set.
///
/// An empty answer is an error, not "no fixes": Margin found that "thinking" tokens can
/// use the whole output budget, and the empty answer then looked like a correct text.
pub fn parse_answer(content: &str) -> Result<Answer> {
    if content.trim().is_empty() {
        bail!("The LLM answer is empty. Turn off \"thinking\" or increase the output limit.");
    }

    let (objects, cut_off) = json_objects(content);

    if let Some(fixes) = objects.iter().rev().find_map(|object| object.get("fixes")) {
        let valid = valid_items(fixes);
        if valid.is_empty() && fixes.as_array().is_none_or(|fixes| !fixes.is_empty()) {
            bail!("Invalid fix format.");
        }
        // A correction of this answer can follow and stop early.
        return Ok(Answer {
            fixes: valid,
            cut_off,
        });
    }
    // After `{}`, a correction of this answer can follow and stop early.
    if !cut_off
        && objects
            .iter()
            .any(|object| object.as_object().is_some_and(|map| map.is_empty()))
        || is_empty_list(content)
    {
        return Ok(Answer {
            fixes: Vec::new(),
            cut_off: false,
        });
    }

    // The `fixes` object was not valid JSON. `json_objects` then found the fix objects inside it.
    let fixes: Vec<Fix> = objects
        .into_iter()
        .filter_map(|object| serde_json::from_value(object).ok())
        .collect();
    if cut_off || !fixes.is_empty() {
        return Ok(Answer { fixes, cut_off });
    }

    bail!("The LLM answer has no JSON object with fixes.")
}

/// Whether the answer is only an empty JSON list, maybe inside a code fence.
fn is_empty_list(content: &str) -> bool {
    let trimmed = content.trim();
    let trimmed = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|rest| rest.strip_suffix("```"))
        .unwrap_or(trimmed);

    trimmed.trim() == "[]"
}

/// Finds the top-level JSON objects in free text, in order, and whether the text ends inside one.
/// When an object is not valid JSON, the search continues inside it.
///
/// An object with a mistake in it cannot tell whether it ends, so the brackets outside the found
/// objects are counted too. The text of a broken fix is counted as well, so a single bracket in it
/// can give a wrong result.
pub fn json_objects(content: &str) -> (Vec<Value>, bool) {
    let open_brackets = |text: &str| -> isize {
        text.chars()
            .map(|c| match c {
                '{' | '[' => 1,
                '}' | ']' => -1,
                _ => 0,
            })
            .sum()
    };
    let mut objects = Vec::new();
    let mut cut_off = false;
    let mut open = 0;
    let mut position = 0;

    while let Some(offset) = content[position..].find('{') {
        let start = position + offset;
        open += open_brackets(&content[position..start]);
        let mut stream = serde_json::Deserializer::from_str(&content[start..]).into_iter::<Value>();

        match stream.next() {
            Some(Ok(value)) => {
                position = start + stream.byte_offset();
                if value.get("fixes").is_some() {
                    open = 0;
                }
                // Inside a broken object, `{}` is a part of its text, not an answer.
                if open <= 0 || value.as_object().is_none_or(|map| !map.is_empty()) {
                    objects.push(value);
                }
            }
            result => {
                cut_off |= matches!(result, Some(Err(error)) if error.is_eof());
                open += 1;
                position = start + 1;
            }
        }
    }
    open += open_brackets(&content[position..]);

    (objects, cut_off || open > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_fixes(content: &str) -> Result<Vec<Fix>> {
        let answer = parse_answer(content)?;
        assert!(!answer.cut_off);
        Ok(answer.fixes)
    }

    #[test]
    fn an_answer_that_stops_early_keeps_its_finished_fixes() {
        let content = r#"{"fixes":[{"id":1,"text":"A b.","changes":[{"old":"a","new":"A","why":"One."}]},{"id":3,"text":"E f.","changes":[{"old":"e","new":"E","why":"Three."}]}]}"#;
        let second = content.find(r#",{"id":3"#).unwrap();
        for end in [second, second + 20, content.len() - 6] {
            let answer = parse_answer(&content[..end]).unwrap();
            assert!(answer.cut_off);
            assert_eq!(answer.fixes.len(), 1);
            assert_eq!(answer.fixes[0].id, 1);
        }
        let answer = parse_answer(&content[..30]).unwrap();
        assert!(answer.cut_off && answer.fixes.is_empty());

        let correction = format!(
            "{{\"fixes\":[]}}\nWait, I missed one.\n{}",
            &content[..second]
        );
        assert!(parse_answer(&correction).unwrap().cut_off);

        // The unfinished fix can contain text that looks like an answer without fixes.
        for text in [
            "Use {} here.",
            "Use { } here.",
            r#"Use {\"fixes\":[]} here."#,
            "Use [] here.",
        ] {
            for (start, finished) in [
                (content[..second].to_owned() + ",", 1),
                (content[..10].to_owned(), 0),
            ] {
                for rest in ["", r#"","changes":[{"old":"a","new":"b","why":"c"}"#] {
                    let answer =
                        parse_answer(&format!(r#"{start}{{"id":3,"text":"{text}{rest}"#)).unwrap();
                    assert!(answer.cut_off, "{text}");
                    assert_eq!(answer.fixes.len(), finished, "{text}");
                }
            }
        }
    }

    #[test]
    fn a_broken_fix_does_not_hide_that_the_answer_stops_early() {
        let broken = r#"{"id":1,"text":"A {} b.","why="One.","changes":[{"old":"a"}]}"#;
        let good = r#"{"id":2,"text":"C d.","why":"Two."}"#;
        let ids = |answer: &Answer| answer.fixes.iter().map(|fix| fix.id).collect::<Vec<_>>();

        for (end, expected) in [
            (format!("{broken},{good}"), vec![2]),
            (format!("{broken},{good},"), vec![2]),
            (format!("{good},{}", &broken[..40]), vec![2]),
            (format!("{good},{broken}"), vec![2]),
            (broken.to_owned(), vec![]),
        ] {
            let answer = parse_answer(&format!(r#"{{"fixes":[{end}"#)).unwrap();
            assert!(answer.cut_off, "{end}");
            assert_eq!(ids(&answer), expected, "{end}");
        }

        // A bracket in the reasoning before a complete answer does not count.
        let complete = format!(r#"<think>[0, 1) {{</think>{{"fixes":[{good}]}}"#);
        assert!(!parse_answer(&complete).unwrap().cut_off);
    }

    #[test]
    fn parses_fixes() {
        let fixes = parse_fixes(
            r#"{"fixes":[{"id":2,"text":"We were late.","kind":"grammar","why":"Agreement."}]}"#,
        )
        .unwrap();

        assert_eq!(
            fixes,
            vec![Fix {
                id: 2,
                text: "We were late.".to_owned(),
                kind: "grammar".to_owned(),
                why: "Agreement.".to_owned(),
                changes: Vec::new(),
            }]
        );
    }

    #[test]
    fn parses_the_changes_of_a_fix() {
        let fixes = parse_fixes(
            r#"{"fixes":[{"id":1,"text":"We were late.","kind":"grammar","why":"Agreement.","changes":[{"old":"was","new":"were","kind":"grammar","why":"Plural subject."}]}]}"#,
        )
        .unwrap();

        assert_eq!(
            fixes[0].changes,
            vec![Change {
                old: "was".to_owned(),
                new: "were".to_owned(),
                kind: "grammar".to_owned(),
                why: "Plural subject.".to_owned(),
            }]
        );
    }

    #[test]
    fn puts_the_chinese_reason_on_its_own_line() {
        let why = |change: &str| {
            let content = format!(r#"{{"fixes":[{{"id":1,"text":"A.","changes":[{change}]}}]}}"#);
            parse_fixes(&content).unwrap()[0].changes[0].why.clone()
        };

        assert_eq!(
            why(r#"{"why":"\"We\" is plural (复数).","zh":" 主语 we 是复数。"}"#),
            "\"We\" is plural (复数).\n主语 we 是复数。"
        );
        assert_eq!(why(r#"{"why":"Agreement."}"#), "Agreement.");
        assert_eq!(why(r#"{"why":"Agreement.","zh":null}"#), "Agreement.");
        // Without an English reason, the fix must still count as unexplained.
        assert_eq!(why(r#"{"zh":"主谓一致。"}"#), "");
    }

    #[test]
    fn parses_an_answer_inside_other_text() {
        let fixes = parse_fixes(
            "<think>ok</think>\n```json\n{\"fixes\":[{\"id\":1,\"text\":\"A.\"}]}\n```",
        )
        .unwrap();

        assert_eq!(fixes[0].id, 1);
        assert_eq!(fixes[0].kind, "");
    }

    #[test]
    fn parses_no_fixes() {
        assert!(parse_fixes(r#"{"fixes":[]}"#).unwrap().is_empty());
        assert!(parse_fixes("```json\n{}\n```").unwrap().is_empty());
    }

    #[test]
    fn uses_the_last_answer_when_the_model_corrects_itself() {
        let content = "```json\n{\"fixes\":[{\"id\":1,\"text\":\"faster then\"}]}\n```\n\n\
                       Wait, I need to correct the error. Use {braces} carefully.\n\n\
                       ```json\n{\"fixes\":[{\"id\":1,\"text\":\"faster than\"}]}\n```";

        let fixes = parse_fixes(content).unwrap();

        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].text, "faster than");
    }

    #[test]
    fn parses_an_id_written_as_a_string() {
        let fixes =
            parse_fixes(r#"{"fixes":[{"id":"2","text":"A b.","kind":"grammar","why":"x"}]}"#)
                .unwrap();

        assert_eq!(fixes[0].id, 2);
    }

    #[test]
    fn parses_an_empty_list() {
        assert!(parse_fixes("[]").unwrap().is_empty());
        assert!(parse_fixes("```json\n[]\n```").unwrap().is_empty());
    }

    #[test]
    fn keeps_the_valid_fixes_when_one_fix_is_broken() {
        let content = r#"{"fixes":[{"id":1,"text":"A b.","kind":"grammar","why":"One."},{"id":2,"text":"C d.","kind":"grammar","why="Broken."},{"id":3,"text":"E f.","kind":"word","why":"Three."}]}"#;

        let fixes = parse_fixes(content).unwrap();

        assert_eq!(
            fixes.iter().map(|fix| fix.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
    }

    #[test]
    fn empty_braces_in_a_broken_fix_do_not_mean_no_fixes() {
        for text in ["Use {} here.", "Use { } here."] {
            let broken = format!(r#"{{"id":1,"text":"{text}","why="One."}}"#);
            let good = r#"{"id":2,"text":"C d.","why":"Two."}"#;

            for list in [format!("{broken},{good}"), format!("{good},{broken}")] {
                let fixes = parse_fixes(&format!(r#"{{"fixes":[{list}]}}"#)).unwrap();
                assert_eq!(fixes.len(), 1, "{list}");
                assert_eq!(fixes[0].id, 2, "{list}");
            }
            assert!(parse_fixes(&format!(r#"{{"fixes":[{broken}]}}"#)).is_err());
        }

        assert!(
            parse_fixes("<think>[1] is fine.</think>{}\nNo errors.")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_unexpected_value_loses_only_its_own_fix() {
        let content = r#"{"fixes":[
            {"id":1,"text":"A b.","kind":null,"why":null},
            {"id":2,"text":"C d.","changes":[{"old":"c","new":"C","kind":null,"why":"Two."}]},
            {"id":3,"text":"E f.","changes":null},
            {"id":4,"text":null},
            {"id":5,"text":"G h.","why":"Five."}]}"#;

        let fixes = parse_fixes(content).unwrap();

        assert_eq!(
            fixes.iter().map(|fix| fix.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 5]
        );
        assert_eq!(fixes[1].changes[0].why, "Two.");
    }

    #[test]
    fn empty_or_broken_answers_are_errors() {
        assert!(parse_fixes("").is_err());
        assert!(parse_fixes("All sentences are fine.").is_err());
        assert!(parse_fixes("not json").is_err());
        assert!(parse_fixes(r#"{"fixes":null}"#).is_err());
        assert!(parse_fixes(r#"{"fixes":[{"id":1,"text":null}]}"#).is_err());
    }
}

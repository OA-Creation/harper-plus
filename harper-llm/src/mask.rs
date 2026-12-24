//! Protected spans are replaced with `⟦n⟧` before a sentence goes to the model,
//! and restored afterwards. The model cannot damage them, and it does not see
//! code or URLs that could confuse it.
//!
//! Ported from Margin's `mask.ts` (MIT, see `THIRD_PARTY_NOTICES.md`), with these changes:
//! - The Rust `regex` crate has no lookaround or backreferences, so the inline code,
//!   math and link patterns are written differently.
//! - Chat syntax (`@mention`, `#channel`, `:emoji:`), hosts without a scheme and the content
//!   of literal HTML elements are also protected.

use pulldown_cmark::{Event, Parser, Tag};
use std::{ops::Range, sync::LazyLock};

use regex::Regex;

/// A sentence with protected spans replaced by placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Masked {
    pub text: String,
    /// The original text of each placeholder, by index.
    pub originals: Vec<String>,
}

// Each pattern runs on its own, so a match of one pattern cannot hide a match of another.
// Rust's `\b` counts Chinese characters as word characters, so URL patterns do not start with it.
static PROTECTED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    // A URL runs to the next space or unpaired angle bracket, without trailing punctuation.
    let rest = r#"(?:[^\s<>]|<[^\s<>]*>)*(?:[^\s<>.,;:!?'"]|<[^\s<>]*>)"#;
    // Not in the middle of a word. Chinese characters and `_` may come directly before.
    let start = r"(?:(?-u:\b)|_)";
    let host = r"(?:[\p{L}\p{N}][\p{L}\p{N}_-]*\.)+";
    // Endings of a bare host. English words that often follow a missing space ("home.So",
    // "me.It") are left out, and those that are also common words must be lowercase.
    let known = "com|org|net|edu|gov|mil|int|io|ai|co|uk|cn|jp|de|fr|eu|ru|nl|ca|au|nz|ch|se|es\
                 |hk|tw|kr|sg|xyz|biz|local|internal|corp|lan|onion|(?-i:app|dev|info|cloud|online\
                 |site|shop|store|tech|link)|xn--[a-z0-9-]+";
    let ip = r"\d{1,3}(?:\.\d{1,3}){3}";

    [
        r"\[\[[^\]]*\]\]".to_owned(),                     // wiki link
        r"\[\^[^\]]+\]".to_owned(),                       // footnote reference
        r"\$[^\s$](?:[^$\n]*[^\s$])?\$".to_owned(),       // inline math
        r"(?i)<[a-z][a-z0-9+.-]*:[^>\s]+>".to_owned(),    // autolink
        r"(?s)<!--.*?(?:-->|\z)".to_owned(),              // HTML comment
        r"</?[a-zA-Z][\w:-]*(?:\s[^<>]*)?/?>".to_owned(), // HTML tag
        // HTML tag with angle brackets inside quoted attributes
        r#"<[a-zA-Z][\w:-]*\s(?:[^<>"']|"[^"]*"|'[^']*')*>"#.to_owned(),
        // HTML tag that is cut off inside an attribute
        r#"<[a-zA-Z][\w:-]*\s[^<>]*=\s*["'][^<>]*\z"#.to_owned(),
        format!("(?i)[a-z][a-z0-9+.-]*://{rest}"), // URL with any scheme
        format!(r"(?i){start}(?:mailto|tel|sms|magnet|urn|data|javascript|blob):{rest}"),
        format!(r"(?i){start}www\d*\.[^\s<>.]{rest}"),
        // Bare host with a known ending. The path is optional.
        format!(r"(?i){host}(?:{known})(?:(?-u:\b)|_)(?:\.?[:/?#\\]{rest})?"),
        // Any other host needs a port or a path
        format!(r"(?i){host}(?:\p{{L}}{{2,}})\.?(?::\d|[/?#\\]){rest}"),
        format!(r"(?i)(?:localhost|{ip})(?::\d|[/?#\\]){rest}"),
        // Host without a dot, and IPv6
        format!(r"(?i){start}[a-z][a-z0-9_-]*:\d{{2,5}}[/?#\\]{rest}"),
        format!(r"(?i)\[[0-9a-f.]*:[0-9a-f.]*:[0-9a-f:.]*(?:%\w+)?\](?::\d|[/?#\\]){rest}"),
        ip.to_owned(),
        format!(r"[^\s<>@]+:[^\s<>@]+@{rest}"), // user:password@host
        format!(r"[\w.+-]+@[\w.-]+:{rest}"),    // git@host:path
        r"\b[\w.+-]+@[\w-]+(?:\.[\w-]+)+\b".to_owned(), // email
        r"@\w(?:[\w.-]*\w)?".to_owned(),        // chat mention
        r"#\w(?:[\w-]*\w)?".to_owned(),         // chat channel
        r":[a-z][a-z0-9_+-]*:".to_owned(),      // chat emoji code
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).unwrap())
    .collect()
});

/// Tags of HTML elements whose content is literal text, not prose.
static LITERAL_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)<(/?)(code|pre|samp|tt|xmp|listing|script|style|textarea)(?:[\s/][^>]*)?(?:>|\z)",
    )
    .unwrap()
});

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"⟦(\d+)⟧").unwrap());

/// Literal HTML elements with their content. Tags inside Markdown code (`code_spans`) are only
/// mentions, unless a real closing tag follows. An element without an end runs to the end of
/// the text, unless it starts inside another element. Elements can overlap.
fn literal_elements(text: &str, code_spans: &[Range<usize>]) -> Vec<Range<usize>> {
    let tags: Vec<_> = LITERAL_TAG
        .captures_iter(text)
        .map(|captures| {
            let range = captures.get(0).unwrap().range();
            let is_mention = code_spans.iter().any(|span| span.contains(&range.start));
            let is_close = !captures[1].is_empty();
            (range, is_close, captures[2].to_lowercase(), is_mention)
        })
        .collect();

    let mut elements = Vec::new();
    let mut covered = 0;
    for (i, (open, is_close, name, is_mention)) in tags.iter().enumerate() {
        if *is_close {
            continue;
        }
        let mut depth = 1;
        let end = tags[i + 1..]
            .iter()
            .filter(|(_, _, other, is_mention)| other == name && !is_mention)
            .find_map(|(tag, is_close, ..)| {
                depth = if *is_close { depth - 1 } else { depth + 1 };
                (depth == 0).then_some(tag.end)
            });
        let end = match end {
            Some(end) => end,
            None if !is_mention && open.start >= covered => text.len(),
            None => continue,
        };
        covered = covered.max(end);
        elements.push(open.start..end);
    }
    elements
}

/// Byte ranges to protect before splitting a document into model requests.
pub fn protected_ranges(text: &str) -> Vec<Range<usize>> {
    let mut code_spans = Vec::new();
    let mut ranges: Vec<_> = PROTECTED
        .iter()
        .flat_map(|pattern| pattern.find_iter(text).map(|m| m.range()))
        .collect();
    for (event, span) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Code(_) | Event::Start(Tag::CodeBlock(_)) => code_spans.push(span),
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => ranges.push(span),
            _ => {}
        }
    }
    ranges.extend(literal_elements(text, &code_spans));
    ranges.extend(code_spans);
    ranges.sort_unstable_by_key(|span| span.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in ranges {
        if let Some(previous) = merged.last_mut()
            && previous.end > span.start
        {
            previous.end = previous.end.max(span.end);
        } else {
            merged.push(span);
        }
    }
    merged
}

/// Whether protected content may have started in `text` without its end, which is still to be
/// written: code, a link, math, a tag, or an address or password as the last word.
pub fn may_be_cut_off(text: &str) -> bool {
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[`\[]|<[a-zA-Z/!]|\$[^\s\d]").unwrap());
    let masked = mask(text).text;
    let last_word = masked.split_whitespace().last().unwrap_or_default();
    // Another protected span, like the one from `$A` to `$B`, can hide an open backtick.
    text.matches('`').count() % 2 == 1
        || OPEN.is_match(&masked)
        || last_word.contains(char::is_alphabetic)
            && last_word
                .trim_end_matches(|c: char| c.is_ascii_punctuation())
                .contains([':', '/', '@', '.', '=', '\\', '⟦'])
}

/// Replaces protected spans with numbered placeholders.
pub fn mask(text: &str) -> Masked {
    let mut originals = Vec::new();
    let mut masked = String::with_capacity(text.len());
    let mut last = 0;
    for span in protected_ranges(text) {
        masked.push_str(&text[last..span.start]);
        masked.push_str(&format!("⟦{}⟧", originals.len()));
        last = span.end;
        originals.push(text[span].to_owned());
    }
    masked.push_str(&text[last..]);
    Masked {
        text: masked,
        originals,
    }
}

/// Restores the placeholders. Every placeholder must appear exactly once and in its
/// original order. Otherwise the model damaged protected content, and this returns `None`.
pub fn unmask(text: &str, originals: &[String]) -> Option<String> {
    let seen: Vec<usize> = PLACEHOLDER
        .captures_iter(text)
        .map(|captures| captures[1].parse().unwrap_or(usize::MAX))
        .collect();

    if seen.len() != originals.len() || seen.iter().enumerate().any(|(i, n)| *n != i) {
        return None;
    }

    Some(
        PLACEHOLDER
            .replace_all(text, |captures: &regex::Captures| {
                originals[captures[1].parse::<usize>().unwrap()].clone()
            })
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked_text(text: &str) -> String {
        mask(text).text
    }

    #[test]
    fn masks_code_urls_and_emails() {
        assert_eq!(
            masked_text("Run `pnpm test` and email ops@example.com or see https://x.dev/a."),
            "Run ⟦0⟧ and email ⟦1⟧ or see ⟦2⟧."
        );
    }

    #[test]
    fn masks_entire_link() {
        let masked = mask("See [the guide](https://example.com/guide) when your ready.");

        assert_eq!(masked.text, "See ⟦0⟧ when your ready.");
        assert_eq!(
            masked.originals,
            vec!["[the guide](https://example.com/guide)"]
        );
    }

    #[test]
    fn masks_protected_content_inside_link_labels() {
        let text = "See [`example` or a@example.org](https://example.org).";
        let result = mask(text);
        assert_eq!(result.text, "See ⟦0⟧.");
        assert_eq!(
            unmask(&result.text, &result.originals).as_deref(),
            Some(text)
        );
    }

    #[test]
    fn masks_chat_syntax() {
        assert_eq!(
            masked_text("@anna.k posted in #dev-team :tada: at 10:30."),
            "⟦0⟧ posted in ⟦1⟧ ⟦2⟧ at 10:30."
        );
    }

    #[test]
    fn does_not_mask_prices_or_plain_text() {
        assert_eq!(
            masked_text("It costs $5 and $10 in C#."),
            "It costs $5 and $10 in C#."
        );
    }

    #[test]
    fn masks_math_wiki_links_and_html() {
        assert_eq!(
            masked_text("The formula $E = mc^2$ is in [[Notes]] and <kbd>Ctrl</kbd>."),
            "The formula ⟦0⟧ is in ⟦1⟧ and ⟦2⟧Ctrl⟦3⟧."
        );
    }

    #[test]
    fn round_trip_restores_the_original() {
        let text = "Use the [settings page](https://example.com/a_b-c?x=1&y=2) to change `you're` password.";
        let masked = mask(text);

        assert_eq!(unmask(&masked.text, &masked.originals).unwrap(), text);
    }

    #[test]
    fn unmask_rejects_missing_repeated_or_reordered_placeholders() {
        let originals = vec!["a".to_owned(), "b".to_owned()];

        assert!(unmask("only ⟦0⟧", &originals).is_none());
        assert!(unmask("⟦0⟧ ⟦0⟧ ⟦1⟧", &originals).is_none());
        assert!(unmask("⟦1⟧ ⟦0⟧", &originals).is_none());
        assert_eq!(unmask("⟦0⟧ and ⟦1⟧", &originals).unwrap(), "a and b");
    }

    #[test]
    fn hides_urls_and_hosts() {
        for secret in [
            "www.example.org/a?key=DEMO",
            "WWW.Example.ORG/DEMO",
            "ftp://example.org/DEMO",
            "HTTPS://EXAMPLE.ORG/DEMO",
            "sftp://demo:DEMO@example.org",
            "slack://channel?team=DEMO",
            "file:///srv/DEMO.txt",
            "mailto:demo@example.org?subject=DEMO",
            "tel:+15550100",
            "data:text/plain;base64,DEMO",
            "example.org",
            "Docs.Example.Com",
            "example.org/a(b)?key=DEMO",
            "example.zz/DEMO",
            "https://example.org/<id>/DEMO",
            "example.org\\DEMO",
            "example.org./DEMO",
            "example.zz:8080/DEMO",
            "wiki.example.internal",
            "localhost:3000/?key=DEMO",
            "192.0.2.10",
            "192.0.2.10:8080/DEMO",
            "wiki:8080/DEMO",
            "example:3000/?key=DEMO",
            "[2001:db8::192]:8080/DEMO",
            "[2001:db8::192]/DEMO",
            "demo:DEMO@example.org/DEMO",
            "git@example.org:DEMO/repo.git",
            "git@example.zz:DEMO/repo.git",
        ] {
            assert_eq!(
                masked_text(&format!("Visible {secret}, then more.")),
                "Visible ⟦0⟧, then more.",
                "{secret}"
            );
            for text in [
                format!("请看{secret} now."),
                format!("See _{secret}_ now."),
                format!("See $5 {secret}$x now."),
                format!("One.\n{secret}\nTwo."),
            ] {
                let result = mask(&text);
                for part in ["DEMO", "example", "192", "15550100", "localhost"] {
                    assert!(
                        !result.text.to_lowercase().contains(&part.to_lowercase()),
                        "{text}: {}",
                        result.text
                    );
                }
                assert_eq!(unmask(&result.text, &result.originals).unwrap(), text);
            }
        }
    }

    #[test]
    fn does_not_cut_words_before_urls() {
        assert_eq!(
            masked_text("Our hotel:https://example.org/x and metadata:www.example.org is up."),
            "Our hotel⟦0⟧ and metadata:⟦1⟧ is up."
        );
    }

    #[test]
    fn hides_literal_html_elements() {
        for hidden in [
            "<pre>DEMO</pre>",
            "<PRE class=\"a>b\">\nDEMO\n\nDEMO\n</Pre >",
            "<pre>DEMO<pre>DEMO</pre>DEMO</pre>",
            "<pre><code>DEMO</code> DEMO</pre>",
            "<code>DEMO<code>DEMO</code>DEMO</code>",
            "<pre><code>DEMO</pre>DEMO</code>",
            "<code><pre>DEMO</code>DEMO</pre>",
            "<pre><code>DEMO</pre>",
            "<samp>DEMO</samp>",
            "<script>DEMO</script>",
            "<style>DEMO</style>",
            "<textarea>DEMO</textarea>",
            "<!-- DEMO > DEMO -->",
            "<a title=\"a > b\" href='/DEMO'>",
        ] {
            assert_eq!(
                masked_text(&format!("Visible {hidden} text.")),
                "Visible ⟦0⟧ text.",
                "{hidden}"
            );
        }
        for hidden in [
            "<pre>DEMO. DEMO",
            "<pre class=\"DEMO",
            "<pre>DEMO<pre>DEMO</pre> DEMO",
            "<!-- DEMO",
            "<a href=\"/DEMO",
        ] {
            assert_eq!(masked_text(&format!("Visible {hidden}")), "Visible ⟦0⟧");
        }
        assert!(!masked_text("It`s <code>DEMO` DEMO</code> here.").contains("DEMO"));
    }

    #[test]
    fn keeps_prose_around_tag_names_in_code_spans() {
        assert_eq!(
            masked_text("Use `<pre>` for blocks and `</pre>` after. He go <pre>x</pre> home."),
            "Use ⟦0⟧ for blocks and ⟦1⟧ after. He go ⟦2⟧ home."
        );
    }

    #[test]
    fn does_not_mask_ordinary_english() {
        for text in [
            "I went home.So I sleep, e.g. at 10:30 a.m. and/or later.",
            "He is here.It are late.In the U.S. we was happy.",
            "Node.js and main.rs is files, version 3.4.1000 cost 1.5/2.",
            "The data: it show a < b and c > d, awww... nice.",
            "Note:this are wrong; the code is pre-made (see tel: 5).",
            "I read the file.complete it later.",
            "Awww.That is so cute, from 10:30/11:00 or [10:30]/[11:00] or 上午10:30/11:00.",
        ] {
            assert_eq!(masked_text(text), text);
        }
    }
}

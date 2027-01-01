use std::hash::{DefaultHasher, Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::{
    Document, FatToken,
    linting::{Lint, LintKind, Suggestion},
};

/// A location-agnostic structure that attempts to captures the context and content that a [`Lint`]
/// occurred.
#[derive(Debug, Hash, Serialize, Deserialize)]
pub struct LintContext {
    pub lint_kind: LintKind,
    pub suggestions: Vec<Suggestion>,
    pub message: String,
    pub priority: u8,
    pub tokens: Vec<FatToken>,
}

/// The default hasher, but with the values of a 64-bit computer also in WebAssembly, so that a lint
/// ignored in the editor is ignored in other apps too.
#[derive(Default)]
struct SameOnEveryPlatform(DefaultHasher);

impl Hasher for SameOnEveryPlatform {
    fn finish(&self) -> u64 {
        self.0.finish()
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.write(bytes);
    }

    fn write_usize(&mut self, i: usize) {
        self.0.write_u64(i as u64);
    }

    fn write_isize(&mut self, i: isize) {
        self.0.write_i64(i as i64);
    }
}

impl LintContext {
    pub fn from_lint(lint: &Lint, document: &Document) -> Self {
        let Lint {
            lint_kind,
            suggestions,
            message,
            priority,
            ..
        } = lint.clone();

        let problem_tokens = document.token_indices_intersecting(lint.span);
        let prequel_tokens = lint
            .span
            .with_len(2)
            .pulled_by(2)
            .map(|v| document.token_indices_intersecting(v))
            .unwrap_or_default();
        let sequel_tokens = document.token_indices_intersecting(lint.span.with_len(2).pushed_by(2));

        let tokens = prequel_tokens
            .into_iter()
            .chain(problem_tokens)
            .chain(sequel_tokens)
            .flat_map(|idx| document.get_token(idx))
            .map(|t| t.to_fat(document.get_source()))
            .collect();

        Self {
            lint_kind,
            suggestions,
            message,
            priority,
            tokens,
        }
    }

    pub fn default_hash(&self) -> u64 {
        let mut hasher = SameOnEveryPlatform::default();
        self.hash(&mut hasher);

        hasher.finish()
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{Hash, Hasher};

    use super::{LintContext, SameOnEveryPlatform};
    use crate::{
        FatToken, TokenKind,
        linting::{LintKind, Suggestion},
    };

    /// People have saved these hashes, so they must never change.
    #[test]
    fn saved_hashes_stay_valid() {
        let context = LintContext {
            lint_kind: LintKind::Spelling,
            suggestions: vec![
                Suggestion::ReplaceWith("test".chars().collect()),
                Suggestion::Remove,
            ],
            message: "Did you mean “test”?".to_owned(),
            priority: 63,
            tokens: vec![FatToken {
                content: "tset".chars().collect(),
                kind: TokenKind::Space(1),
            }],
        };
        assert_eq!(context.default_hash(), 7872378323339925447);
    }

    #[test]
    fn hash_does_not_depend_on_the_size_of_a_pointer() {
        let hash = |value: &dyn Fn(&mut SameOnEveryPlatform)| {
            let mut hasher = SameOnEveryPlatform::default();
            value(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&|h| 7usize.hash(h)), hash(&|h| 7u64.hash(h)));
        assert_eq!(hash(&|h| (-7isize).hash(h)), hash(&|h| (-7i64).hash(h)));
    }
}

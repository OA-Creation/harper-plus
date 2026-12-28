//! Grammar checking adapted from Twinsen81/harper at b8b04b6f (Apache-2.0).

mod config;
pub mod diff;
pub mod guards;
pub mod mask;
pub mod prompt;
pub mod response;
pub use config::LlmConfig;
pub mod check;
pub use check::{Outcome, Prepared, SentenceFix, interpret, prepare};
pub mod checker;
pub use checker::{
    AnswerCutOff, LLM_ORIGIN_TAG, LlmChecker, LlmTransport, Lookup, Sentence, batches,
    outcome_to_lints, sentences,
};
pub mod fix_all;
pub mod rewrite;
pub use rewrite::{Rewrite, RewriteOutcome, Rewriter};
pub mod cursor_sentence;
pub use cursor_sentence::{CursorSentence, sentence_at_cursor};

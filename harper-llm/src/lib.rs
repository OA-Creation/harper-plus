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

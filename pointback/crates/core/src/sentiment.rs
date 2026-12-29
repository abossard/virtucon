//! Word-list matching on the person's remarks. No models, no interpretation:
//! every result carries the words that produced it.

use crate::model::{Cue, Sentiment};

pub fn sentiment(_text: &str) -> Sentiment {
    todo!()
}

/// Self-corrections, tentative wording, emphasis and questions.
pub fn cues(_text: &str) -> Vec<Cue> {
    todo!()
}

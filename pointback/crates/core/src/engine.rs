//! Turns input into a recorded session and live feedback.

use crate::config::Config;
use crate::model::Session;
use crate::platform::{Input, Platform};
use std::path::Path;

pub struct Engine {
    config: Config,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn handle(&mut self, _now_unix_ms: u64, _input: Input, _platform: &mut dyn Platform) {
        todo!()
    }

    pub fn is_recording(&self) -> bool {
        todo!()
    }

    pub fn session(&self) -> Option<&Session> {
        todo!()
    }

    /// Folder of the newest finished session.
    pub fn last_bundle(&self) -> Option<&Path> {
        todo!()
    }
}

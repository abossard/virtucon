//! Platform-independent part of Pointback.
//!
//! The app records facts about a review session. It does not interpret them;
//! the receiving agent does.

pub mod bundle;
pub mod config;
pub mod context;
pub mod engine;
pub mod fake;
pub mod geom;
pub mod gesture;
pub mod handoff;
pub mod model;
pub mod platform;
pub mod render;
pub mod select;
pub mod sentiment;
pub mod trajectory;

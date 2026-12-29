//! Small, blocking terminal prompts for native command clients.
//!
//! The caller selects the destination. Use stderr for human feedback when
//! stdout carries command output. Redirected writers get plain lines with
//! no cursor operations. Output never starts a thread or reads stdin.
mod choice;
mod edit;
mod keys;
mod output;
pub use keys::{keyboard, Keys};
pub use output::{Kind, Output};

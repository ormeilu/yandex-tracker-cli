//! What the tool writes down for itself between runs.
//!
//! Not configuration: nobody declares these, and deleting them loses nothing a
//! command cannot rebuild, or nothing more than a running timer. They live
//! beside the config file, because they belong to the same account and nobody
//! should have to learn a second place to look, but they are read and written
//! by the tool alone. Each one opens from the config file's path and saves back
//! to where it came from, so callers never handle a path of their own.

pub mod cache;
pub mod timers;

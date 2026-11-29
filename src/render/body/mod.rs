//! The body of an issue, a comment or a page: text somebody else wrote.
//!
//! Three things happen to it on the way out, in this order of importance. It
//! is fenced as untrusted, because it may hold instructions aimed at whatever
//! reads it. Its markdown is drawn for a person and left as written for a pipe.
//! And the pictures it points at are drawn where it points at them, when the
//! terminal can draw. Never edited: mangling someone's text is a worse failure
//! than the one fencing prevents.

pub mod image;
pub mod markdown;
pub mod untrusted;

//! Changing a thread after it was created.

use serde::{Deserialize, Serialize};

/// `PATCH /api/threads/{thread}`: gives the thread a title of the person's
/// choosing. It is never replaced by one taken from a message afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameThread {
    pub title: String,
}

//! ThunderGit's Git engine.
//!
//! Reading is done with gix (history, refs, commits, blobs): no process and no parsing, which
//! is what makes big repositories fast. Writing goes through the system's `git`, so the user's
//! configuration, hooks, credential helpers, SSH and GPG behave exactly as in a terminal.
//! Nothing here knows about the interface.

pub mod askpass;
pub mod blame;
pub mod cli;
pub mod conflict;
pub mod detect;
pub mod diff;
pub mod error;
pub mod graph;
pub mod log;
pub mod model;
pub mod ops;
pub mod progress;
pub mod read;
pub mod session;
pub mod stats;
pub mod status;
pub mod watch;

pub use cli::Git;
pub use error::GitError;
pub use model::*;
pub use session::{RepoCmd, RepoEvt, RepoSession};

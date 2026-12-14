//! Shared parts of cmr: data directory, config, project naming, privacy
//! (tags and redaction), modes, prompts, the XML parser, queue payloads and
//! the context builder. Used by the hooks, the worker and the CLI.

pub mod config;
pub mod context;
pub mod jobs;
pub mod mode;
pub mod parser;
pub mod paths;
pub mod privacy;
pub mod project;
pub mod prompts;
pub mod runtime;

pub use config::Config;
pub use mode::Mode;
pub use paths::DataDir;

/// Set in the environment of a `claude -p` run by the worker. Hooks that see
/// it exit at once, so the observer's own session is never recorded.
pub const INTERNAL_ENV: &str = "CMR_INTERNAL";

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The text of a caught panic, for the log.
pub fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown".into()
    }
}

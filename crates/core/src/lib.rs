//! `hocos-core`: JSON value model, tool contract, registry, validation, security
//! policy, routing, execution engine (with chaining/batch/plan) and interfaces'
//! shared building blocks. No external dependencies.

pub const BRAND: &str = "hocos";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod engine;
pub mod error;
pub mod json;
pub mod registry;
pub mod router;
pub mod security;
pub mod tool;
pub mod util;
pub mod validate;

pub use engine::{CallOptions, Engine};
pub use error::{ErrorCode, ToolError};
pub use json::{obj, Number, Value};
pub use registry::Registry;
pub use security::{CancelToken, Ctx, Policy};
pub use tool::{Handler, Param, ParamType, Permission, Permissions, Tool};

/// Text banner used by `--version` and MCP `serverInfo`.
pub fn version_line() -> String {
    format!("{} {}", BRAND, VERSION)
}

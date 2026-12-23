//! Normalized error model shared by every tool and interface.

use crate::json::{obj, Value};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    InvalidInput,
    NotFound,
    PermissionDenied,
    LimitExceeded,
    Timeout,
    Cancelled,
    Unsupported,
    Io,
    Parse,
    Conflict,
    Network,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidInput => "invalid_input",
            ErrorCode::NotFound => "not_found",
            ErrorCode::PermissionDenied => "permission_denied",
            ErrorCode::LimitExceeded => "limit_exceeded",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Cancelled => "cancelled",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Io => "io_error",
            ErrorCode::Parse => "parse_error",
            ErrorCode::Conflict => "conflict",
            ErrorCode::Network => "network_error",
            ErrorCode::Internal => "internal",
        }
    }
    pub fn http_status(self) -> u16 {
        match self {
            ErrorCode::InvalidInput | ErrorCode::Parse => 400,
            ErrorCode::NotFound => 404,
            ErrorCode::PermissionDenied => 403,
            ErrorCode::Conflict => 409,
            ErrorCode::Timeout => 408,
            ErrorCode::LimitExceeded => 413,
            ErrorCode::Unsupported => 501,
            ErrorCode::Cancelled => 499,
            ErrorCode::Network => 502,
            ErrorCode::Io | ErrorCode::Internal => 500,
        }
    }
}

/// The one error type tools return. Every field is optional except code/message,
/// and the extra fields make errors self-describing for AI callers.
#[derive(Clone, Debug)]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
    pub param: Option<String>,
    pub hint: Option<String>,
    pub details: Option<Value>,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ToolError { code, message: message.into(), param: None, hint: None, details: None }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
    pub fn invalid_param(param: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message).with_param(param)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }
    pub fn permission_denied(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::PermissionDenied, message)
    }
    pub fn limit(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::LimitExceeded, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unsupported, message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Io, message)
    }
    pub fn parse(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Parse, message)
    }
    pub fn network(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Network, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }
    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "operation was cancelled")
    }
    pub fn timeout(ms: u64) -> Self {
        Self::new(ErrorCode::Timeout, format!("operation exceeded the {} ms time limit", ms))
            .with_hint("raise --timeout-ms or simplify the operation")
    }
    pub fn with_param(mut self, param: &str) -> Self {
        self.param = Some(param.to_string());
        self
    }
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = code;
        self
    }
    /// Standard error object (without envelope).
    pub fn to_value(&self) -> Value {
        let mut pairs: Vec<(&str, Value)> = vec![
            ("code", Value::from(self.code.as_str())),
            ("message", Value::from(self.message.as_str())),
        ];
        if let Some(p) = &self.param {
            pairs.push(("param", Value::from(p.as_str())));
        }
        if let Some(h) = &self.hint {
            pairs.push(("hint", Value::from(h.as_str())));
        }
        if let Some(d) = &self.details {
            pairs.push(("details", d.clone()));
        }
        obj(pairs)
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)?;
        if let Some(p) = &self.param {
            write!(f, " (param '{}')", p)?;
        }
        if let Some(h) = &self.hint {
            write!(f, " — hint: {}", h)?;
        }
        Ok(())
    }
}

impl std::error::Error for ToolError {}

impl From<std::io::Error> for ToolError {
    fn from(e: std::io::Error) -> Self {
        let code = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            std::io::ErrorKind::TimedOut => ErrorCode::Timeout,
            _ => ErrorCode::Io,
        };
        ToolError::new(code, e.to_string())
    }
}

use serde_json::Value;
use std::io::{self, ErrorKind};

#[derive(Debug)]
pub struct Error(
    pub u8,
    pub &'static str,
    pub &'static str,
    pub Option<Value>,
);
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub const INVALID: Self = Self(
        3,
        "CONFIG_INVALID",
        "The OPX Connect configuration could not be parsed or violates schema v1.",
        None,
    );
    pub const VERSION: Self = Self(
        3,
        "SCHEMA_UNSUPPORTED",
        "Unsupported configuration schema version.",
        None,
    );
    pub const MISSING: Self = Self(
        3,
        "CONFIG_MISSING",
        "Configuration is incomplete. Run opx-connect init.",
        None,
    );
    pub const ACCESS: Self = Self(
        6,
        "UNSAFE_PATH",
        "Unsafe path, ownership or permissions.",
        None,
    );
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            ErrorKind::PermissionDenied => Self::ACCESS,
            ErrorKind::NotFound => Self::MISSING,
            _ => Self(3, "CONFIG_IO", "Local configuration I/O failed.", None),
        }
    }
}

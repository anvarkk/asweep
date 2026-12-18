use thiserror::Error;

/// Library-level error type with stable machine-readable codes.
#[derive(Debug, Error)]
pub enum AsweepError {
    #[error("харнесс не найден: {0}")]
    HarnessNotFound(String),
    #[error("сессия не найдена: {0}")]
    SessionNotFound(String),
    #[error("у харнесса `{0}` нет сессий")]
    NoSessions(String),
    #[error("ошибка конфига: {0}")]
    Config(String),
    #[error("ошибка адаптера ({id}): {message}")]
    Adapter { id: String, message: String },
    #[error("прогон ещё активен: {0}")]
    ActiveRun(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
}

impl AsweepError {
    /// Stable error code for the JSON envelope (§5.4).
    pub fn code(&self) -> &'static str {
        match self {
            Self::HarnessNotFound(_) => "HARNESS_NOT_FOUND",
            Self::SessionNotFound(_) => "SESSION_NOT_FOUND",
            Self::NoSessions(_) => "NO_SESSIONS",
            Self::Config(_) => "CONFIG_INVALID",
            Self::Adapter { .. } => "ADAPTER_ERROR",
            Self::ActiveRun(_) => "ACTIVE_RUN",
            Self::Io(_) => "IO_ERROR",
            Self::Json(_) => "JSON_ERROR",
            Self::Other(_) => "ERROR",
        }
    }

    /// Process exit code (§5.5): runtime errors are 1.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::HarnessNotFound(_) | Self::SessionNotFound(_) | Self::NoSessions(_) => 1,
            _ => 1,
        }
    }

    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

pub type Result<T> = std::result::Result<T, AsweepError>;

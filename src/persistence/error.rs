use std::fmt;

#[derive(Debug)]
pub enum PersistenceError {
    Api(String),
    Http { status: u16, message: String },
}

impl PersistenceError {
    pub fn api(msg: impl Into<String>) -> Self {
        PersistenceError::Api(msg.into())
    }
}

impl fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistenceError::Api(msg) => write!(f, "persistence API error: {msg}"),
            PersistenceError::Http { status, message } => write!(f, "persistence API returned {status}: {message}"),
        }
    }
}

impl std::error::Error for PersistenceError {}

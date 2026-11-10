use std::fmt;

use crate::Diagnostic;

/// A failed provider or file system call.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// A failure Escadre can explain, shown as this diagnostic.
    Diagnostic(Box<Diagnostic>),
    /// Any other failure, shown as its message.
    Message(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The diagnostic to show for this error: a `Diagnostic` as is, a `Message` as an error with `code`.
    pub fn into_diagnostic(self, code: &str) -> Diagnostic {
        match self {
            Error::Diagnostic(diagnostic) => *diagnostic,
            Error::Message(message) => Diagnostic::error(code, message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Diagnostic(diagnostic) => f.write_str(&diagnostic.message),
            Error::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl From<Diagnostic> for Error {
    fn from(diagnostic: Diagnostic) -> Self {
        Error::Diagnostic(Box::new(diagnostic))
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Message(error.to_string())
    }
}

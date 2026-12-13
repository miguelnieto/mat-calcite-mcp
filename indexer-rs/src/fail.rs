//! Errors. An unsupported dump is one MAT's own parser can still index (the caller hands it over); a bad one is an
//! error either way.

use std::fmt;

#[derive(Debug)]
pub enum Fail {
    /// Something this indexer does not reproduce of MAT's parser; MAT's own parser should index the dump.
    Unsupported(String),
    /// A malformed or truncated dump, or an I/O error.
    Bad(String),
    /// Not enough memory or disk to index the dump, found before the work that needs them.
    NoRoom(String),
}

pub type Res<T> = Result<T, Fail>;

pub fn bad(msg: impl Into<String>) -> Fail {
    Fail::Bad(msg.into())
}

pub fn unsupported(msg: impl Into<String>) -> Fail {
    Fail::Unsupported(msg.into())
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fail::Unsupported(m) => write!(f, "unsupported: {m}"),
            Fail::Bad(m) => write!(f, "error: {m}"),
            Fail::NoRoom(m) => write!(f, "not enough room: {m}"),
        }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Bad(format!("I/O error: {e}"))
    }
}

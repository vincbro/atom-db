use std::fmt;

/// Index of a database in the schema's directory.
///
/// The router assigns it when it registers a database and never reuses it.
/// It is a `u32` on the wire and in the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DatabaseId(pub usize);

impl fmt::Display for DatabaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// How a client reaches one physical database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Database {
    pub name: Box<str>,
    pub url: Box<str>,
}

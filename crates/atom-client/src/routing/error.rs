use std::result;

use atom_core::Version;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("version {offered:?} is not newer than the installed {installed:?}")]
    NotNewer {
        installed: Version,
        offered: Version,
    },
}

pub type Result<T> = result::Result<T, Error>;

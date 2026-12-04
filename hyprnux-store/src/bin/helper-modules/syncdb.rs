//! The helper's part of `src/backend/pacman/syncdb/`: reading a database
//! by descriptor, the records it gives, one package's details (the keyring
//! pre-step's entry) and the local database read from a folder the helper
//! opened. The app's sync indexes and its own entry points to the local
//! database (`local_root.rs`) are not part of the helper.

#[path = "../../backend/pacman/syncdb/desc.rs"]
mod desc;
#[path = "../../backend/pacman/syncdb/local.rs"]
mod local;
#[path = "../../backend/pacman/syncdb/read.rs"]
mod read;
#[path = "../../backend/pacman/syncdb/record.rs"]
mod record;

pub use local::LocalIndex;
pub use read::{read_database_in, read_helper_package};
pub use record::*;

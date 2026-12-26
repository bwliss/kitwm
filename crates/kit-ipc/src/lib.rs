//! Kit's IPC socket and command grammar.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

mod protocol;
mod server;

pub use protocol::{Command, Request};
pub use server::{EventBus, Message, Server};

#[must_use]
pub fn socket_path() -> Option<std::path::PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::PathBuf::from(runtime).join(format!("kit-{}.sock", std::process::id())))
}

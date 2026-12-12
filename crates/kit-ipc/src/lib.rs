//! Kit's IPC socket and command grammar.
//!
//! The wire format follows mango: one request line per connection and one
//! newline-terminated JSON response. The server runs on its own thread so a
//! slow client cannot stall the compositor; parsed requests are delivered to
//! the calloop loop through a channel, and the loop sends the response back.
//!
//! Watch clients are a later phase. They need a broadcast path from the
//! compositor; the request parser already recognises them.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

mod protocol;
mod server;

pub use protocol::{Command, Request};
pub use server::{EventBus, Message, Server};

/// The socket path for this process.
///
/// Mango uses `mango-<pid>.sock`; Kit uses `kit-<pid>.sock` so both can run
/// side by side. The path is exported as `KIT_INSTANCE_SIGNATURE`.
#[must_use]
pub fn socket_path() -> Option<std::path::PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::PathBuf::from(runtime).join(format!("kit-{}.sock", std::process::id())))
}

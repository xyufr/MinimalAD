//! The named pipe between the MinimalAD service and its windows: protocol, server and client.
//!
//! One request per connection: the client writes one line of JSON, the service answers with one line and closes.
//! Names, pipe and JSON are those of the C# version, so either side may still be an old one.

pub mod client;
mod pipe;
pub mod protocol;
pub mod server;

pub use client::{ClientError, MinimalAdClient};
pub use protocol::{IpcRequest, IpcResponse, pipe_name};
pub use server::{LogLevel, Server};

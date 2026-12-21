//! The library of the desktop companion: everything that needs no window.

mod abort_on_drop;
pub mod atomic_file;
pub mod channel;
pub mod grpc;
mod http;
mod json_file;
mod local_access;
pub mod log_file;
pub mod login;
pub mod protocol;
pub mod runtime;
pub mod settings;
#[cfg(test)]
mod test_support;
mod text_file;
mod tls;
pub mod update;

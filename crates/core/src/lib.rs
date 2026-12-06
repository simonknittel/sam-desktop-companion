//! The library of the desktop companion: everything that needs no window.

pub mod atomic_file;
pub mod channel;
pub mod grpc;
mod http;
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

//! The StreamXT servers: who you are, the REST API, and the realtime socket.

pub mod api;
pub mod credentials;
pub mod socketio;

pub use credentials::Credentials;

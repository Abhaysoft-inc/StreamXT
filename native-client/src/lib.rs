//! StreamXT native client. See ARCHITECTURE.md for how the layers fit together.

pub mod activity;
pub mod audio;
pub mod backend;
pub mod broadcast;
pub mod model;
pub mod platform;
pub mod settings;

pub mod studio;

/// Picks rustls's crypto provider for the whole process. Our dependencies enable both
/// `ring` and `aws-lc-rs`, and then rustls refuses to choose: the first TLS/DTLS handshake
/// panics inside a background task (the WebRTC call to a guest just hangs). Safe to call
/// more than once.
pub fn install_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

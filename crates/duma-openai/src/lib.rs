//! Realtime speech-to-text over a WebSocket.

pub mod transcribe;
mod ulaw;

/// Pins rustls to the `ring` crypto provider. Call once at startup: if another dependency ever enables
/// `aws-lc-rs` too, rustls would otherwise panic on the first TLS connection.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

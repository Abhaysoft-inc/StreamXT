//! Taking the studio's picture and sound to the viewers: choose an encoder, run FFmpeg, and
//! deliver its output to the ingest server or an RTMP destination (and a local recording).
//!
//! - [`encoder`]: pipelines and FFmpeg command lines
//! - [`probe`]: which pipeline actually works on this machine (and benchmarks)
//! - [`transport`]: FLV tag parsing and the send queue
//! - [`session`]: one live stream or recording from start to stop

pub mod encoder;
pub mod probe;
pub mod session;
pub mod transport;

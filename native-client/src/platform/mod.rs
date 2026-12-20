//! The edges of the app: everything that talks to the operating system or to an external tool.
//! Nothing here knows what a studio or a stream is.

pub mod display;
pub mod ffmpeg;
pub mod paths;
pub mod secrets;
pub mod timing;

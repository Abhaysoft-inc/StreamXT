//! Where pictures come from: local cameras and a shared screen (both are FFmpeg child processes).

pub mod camera;
mod capture;
pub mod screen;

pub use camera::{CameraFeed, list_cameras};
pub use screen::ScreenFeed;

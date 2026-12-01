pub mod client;
pub mod headless;
pub mod protocol;
pub mod util;

pub use backend::{InputEvent, OutputEvent, OutputInfo};
pub use client::{Client, DISPLAY, Event, Id, Value};
pub use headless::{Compositor, Options};
pub use util::*;

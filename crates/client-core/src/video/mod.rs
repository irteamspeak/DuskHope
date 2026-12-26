//! Sharing the screen, and seeing what others share. Only on DuskHope servers.

mod chip;
#[cfg(not(target_os = "android"))]
mod listen;
mod picture;
#[cfg(not(target_os = "android"))]
mod screen;
#[cfg(all(test, not(target_os = "android")))]
pub use screen::pretend;
#[cfg(not(target_os = "android"))]
mod share;
mod watch;

#[cfg(not(target_os = "android"))]
pub use listen::possible as sound_possible;
pub use picture::Frame;
#[cfg(not(target_os = "android"))]
pub use screen::{sources, Source, SourceKind};
#[cfg(not(target_os = "android"))]
pub use share::{Share, ShareStatus};
pub use watch::{Watch, WatchStatus};

use std::time::Duration;

use duskhope_protocol::video::ALIVE_SECS;

/// The server says something more often than this.
const SILENCE: Duration = Duration::from_secs(3 * ALIVE_SECS);
/// Between two tries to get back after the connection was lost.
const PAUSE: Duration = Duration::from_secs(1);
/// How often to try.
const TRIES: u32 = 60;

/// Why there is no connection.
pub enum NoWay {
    /// The server said no.
    Refused(String),
    Lost,
}

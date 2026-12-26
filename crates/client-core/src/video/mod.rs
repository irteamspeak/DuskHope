//! Sharing the screen, and seeing what others share. Only on DuskHope servers.

mod chip;
mod listen;
mod picture;
mod screen;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub use screen::pretend;
mod share;
mod watch;

pub use listen::possible as sound_possible;
pub use picture::Frame;
#[cfg(target_os = "android")]
pub use screen::phone;
pub use screen::{sources, Source, SourceKind};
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

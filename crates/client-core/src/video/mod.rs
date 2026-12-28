//! Sharing the screen or a camera, and seeing what others share. A DuskHope server passes
//! it on; on TeamSpeak 6 it goes straight from one to the other.

#[cfg(not(target_os = "android"))]
mod camera;
mod chip;
mod direct;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub use direct::LOSS;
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
pub use screen::{cameras, previews, sources, CAMERAS, Source, SourceKind};
pub use share::{Share, ShareStatus};
pub use watch::{Watch, WatchStatus};

use std::{sync::Arc, time::Duration};

use duskhope_protocol::video::ALIVE_SECS;
use parking_lot::Mutex;

use crate::{
    dusk::{Door, Place},
    ts_streams::Hub,
};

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

/// How pictures get to the others.
pub enum Way {
    Server { door: Arc<Door>, place: Arc<Mutex<Place>> },
    Direct(Arc<Hub>),
}

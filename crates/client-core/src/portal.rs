//! The portal of a Linux desktop: how apps ask for what Wayland does not simply let them have.

use ashpd::{zbus::Connection, AppID};

/// The name of our `.desktop` file, by which desktops know the app and remember what it may do.
pub const APP_ID: &str = "VoiceTeam.DuskHope";

/// Whether apps have to ask the desktop.
pub fn wayland() -> bool {
    // The X server that Wayland desktops start for older apps shows only those.
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland")
}

/// A connection of our own. The one that `ashpd` shares stops working with the runtime that made it.
pub async fn connect() -> Result<Connection, ashpd::Error> {
    let connection = Connection::session().await?;
    // Must come first. Older portals don't have it, and find out what they can by themselves.
    if let Ok(id) = APP_ID.parse::<AppID>() {
        if let Err(e) = ashpd::register_host_app_with_connection(connection.clone(), id).await {
            tracing::debug!("portal does not take our name: {e}");
        }
    }
    Ok(connection)
}

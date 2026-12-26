//! On Wayland, no app sees the screen by itself. The desktop asks the user what to share, through its portal,
//! and gives us the pictures of that with PipeWire.

mod pipewire;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use ashpd::desktop::{
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    Session,
};
use futures::StreamExt;

use self::pipewire::Stream;
use super::{Capture, Image, Opener, Source, SourceKind, CANCELLED, GONE};

pub fn sources() -> Vec<Source> {
    vec![Source { kind: SourceKind::Asks, name: String::new(), id: 0 }]
}

/// What the user allowed, until this is dropped.
struct Allowed {
    /// Taken only when this is dropped.
    desktop: Option<(Screencast, Arc<Session<Screencast>>)>,
    node: u32,
    closed: Arc<AtomicBool>,
    rt: tokio::runtime::Runtime,
}

fn failed(e: ashpd::Error) -> String {
    use ashpd::desktop::ResponseError;
    if let ashpd::Error::Response(ResponseError::Cancelled) = e {
        return CANCELLED.into();
    }
    tracing::warn!("portal: {e}");
    "this desktop does not let apps share the screen".into()
}

/// Waits for the user.
pub fn ask() -> Result<Box<dyn Opener>, String> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("portal").enable_all().build().map_err(|e| e.to_string())?;
    let (portal, session, node) = rt
        .block_on(async {
            let portal = Screencast::with_connection(crate::portal::connect().await?).await?;
            let session = portal.create_session(Default::default()).await?;
            let mut what = SelectSourcesOptions::default().set_sources(SourceType::MONITOR | SourceType::WINDOW);
            // Not every desktop can put it into the picture.
            if portal.available_cursor_modes().await.is_ok_and(|m| m.contains(CursorMode::EMBEDDED)) {
                what = what.set_cursor_mode(CursorMode::EMBEDDED);
            }
            portal.select_sources(&session, what).await?.response()?;
            let streams = portal.start(&session, None, Default::default()).await?.response()?;
            let node = streams.streams().first().ok_or(ashpd::Error::NoResponse)?.pipe_wire_node_id();
            Ok((portal, Arc::new(session), node))
        })
        .map_err(failed)?;
    let closed = Arc::new(AtomicBool::new(false));
    let (to, of) = (closed.clone(), session.clone());
    rt.spawn(async move {
        // The desktop has a button of its own to stop.
        if let Ok(mut ends) = of.receive_closed().await {
            ends.next().await;
            to.store(true, Ordering::Relaxed);
        }
    });
    Ok(Box::new(Allowed { desktop: Some((portal, session)), node, closed, rt }))
}

impl Opener for Allowed {
    fn open(&mut self) -> Result<Box<dyn Capture>, String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(GONE.into());
        }
        let (portal, session) = self.desktop.as_ref().ok_or(GONE)?;
        let connection = self.rt.block_on(portal.open_pipe_wire_remote(session, Default::default())).map_err(failed)?;
        Ok(Box::new(Shown { stream: Stream::new(connection, self.node)?, closed: self.closed.clone() }))
    }
}

impl Drop for Allowed {
    fn drop(&mut self) {
        let desktop = self.desktop.take();
        self.rt.block_on(async move {
            let Some((_portal, session)) = desktop else { return };
            // Otherwise the desktop goes on to say that the screen is shared.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), session.close()).await;
        });
    }
}

struct Shown {
    stream: Stream,
    closed: Arc<AtomicBool>,
}

impl Capture for Shown {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(GONE.into());
        }
        self.stream.grab(image)
    }
}

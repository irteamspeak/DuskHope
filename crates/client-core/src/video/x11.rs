use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        composite::{self, ConnectionExt as _, Redirect},
        randr::ConnectionExt as _,
        shm::{self, ConnectionExt as _},
        xfixes::{self, ConnectionExt as _},
        xproto::{AtomEnum, ConnectionExt as _, ImageFormat, ImageOrder, MapState, Window},
    },
    rust_connection::RustConnection,
};

use super::{Capture, Image, Source, SourceKind, GONE};

type Result<T, E = String> = std::result::Result<T, E>;

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("X11: {e}");
    "the screen can't be captured".into()
}

fn connect() -> Result<(RustConnection, Window)> {
    // The X server that Wayland desktops start for older apps shows only those.
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") {
        return Err("sharing does not work on Wayland yet, only on X11".into());
    }
    let (conn, screen) = x11rb::connect(None).map_err(failed)?;
    let root = conn.setup().roots[screen].root;
    Ok((conn, root))
}

fn atom(conn: &RustConnection, name: &str) -> Result<u32> {
    Ok(conn.intern_atom(false, name.as_bytes()).map_err(failed)?.reply().map_err(failed)?.atom)
}

fn numbers(conn: &RustConnection, window: Window, property: u32) -> Vec<u32> {
    let reply = conn.get_property(false, window, property, AtomEnum::ANY, 0, 4096).ok().and_then(|c| c.reply().ok());
    reply.and_then(|r| r.value32().map(Iterator::collect)).unwrap_or_default()
}

fn text(conn: &RustConnection, window: Window, property: u32) -> String {
    let reply = conn.get_property(false, window, property, AtomEnum::ANY, 0, 256).ok().and_then(|c| c.reply().ok());
    reply.map(|r| String::from_utf8_lossy(&r.value).trim().to_string()).unwrap_or_default()
}

pub fn sources() -> Result<Vec<Source>> {
    let (conn, root) = connect()?;
    let monitors = conn.randr_get_monitors(root, true).map_err(failed)?.reply().map_err(failed)?.monitors;
    let mut found = Vec::new();
    for m in monitors {
        let name = conn.get_atom_name(m.name).ok().and_then(|c| c.reply().ok()).map_or(String::new(), |r| String::from_utf8_lossy(&r.name).into_owned());
        found.push(Source { kind: SourceKind::Screen, name: format!("{name} {}×{}", m.width, m.height).trim().into(), id: m.name.into() });
    }
    let (list, title, pid) = (atom(&conn, "_NET_CLIENT_LIST_STACKING")?, atom(&conn, "_NET_WM_NAME")?, atom(&conn, "_NET_WM_PID")?);
    // The ones in front first.
    for w in numbers(&conn, root, list).into_iter().rev() {
        if numbers(&conn, w, pid).first() == Some(&std::process::id()) {
            continue;
        }
        let name = Some(text(&conn, w, title)).filter(|t| !t.is_empty()).unwrap_or_else(|| text(&conn, w, AtomEnum::WM_NAME.into()));
        if !name.is_empty() {
            found.push(Source { kind: SourceKind::Window, name, id: w.into() });
        }
    }
    Ok(found)
}

/// Memory that the X server writes to.
struct Memory {
    segment: shm::Seg,
    at: *mut u8,
    len: usize,
}

impl Memory {
    fn new(conn: &RustConnection, len: usize) -> Option<Self> {
        use std::os::fd::AsRawFd;
        conn.extension_information(shm::X11_EXTENSION_NAME).ok()??;
        let version = conn.shm_query_version().ok()?.reply().ok()?;
        if (version.major_version, version.minor_version) < (1, 2) {
            return None;
        }
        let segment = conn.generate_id().ok()?;
        let fd = conn.shm_create_segment(segment, len.try_into().ok()?, false).ok()?.reply().ok()?.shm_fd;
        // SAFETY: a new mapping of a file of that length, which nothing else refers to.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            let _ = conn.shm_detach(segment);
            return None;
        }
        Some(Self { segment, at: at.cast(), len })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: mapped until we are dropped. The server writes only while it answers a request of ours,
        // for which we wait.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: ours, and nobody has a reference any more.
        unsafe { libc::munmap(self.at.cast(), self.len) };
    }
}

/// A part of something to take pictures of.
#[derive(Clone, Copy, PartialEq)]
struct Area {
    of: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    /// Where its corner is on the screen.
    on_screen: (i32, i32),
}

struct Pixmap {
    id: u32,
    /// The window that is a child of the root, and how large it was.
    top: Window,
    size: (u16, u16),
}

struct X11 {
    conn: RustConnection,
    root: Window,
    source: Source,
    memory: Option<Memory>,
    pixmap: Option<Pixmap>,
    /// The last picture, without the cursor.
    last: Vec<u8>,
    area: Option<Area>,
    /// Which cursor, and where.
    cursor: Option<(u32, i32, i32)>,
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>> {
    let (conn, root) = connect()?;
    if conn.setup().image_byte_order != ImageOrder::LSB_FIRST {
        return Err(failed("unknown order of colours"));
    }
    conn.xfixes_query_version(5, 0).map_err(failed)?.reply().map_err(failed)?;
    if source.kind == SourceKind::Window {
        conn.composite_query_version(0, 4).map_err(failed)?.reply().map_err(failed)?;
    }
    Ok(Box::new(X11 { conn, root, source: source.clone(), memory: None, pixmap: None, last: Vec::new(), area: None, cursor: None }))
}

impl X11 {
    /// `None` while there is nothing to see of it.
    fn find(&mut self) -> Result<Option<Area>> {
        let id = self.source.id as u32;
        if self.source.kind == SourceKind::Screen {
            let monitors = self.conn.randr_get_monitors(self.root, true).map_err(failed)?.reply().map_err(failed)?.monitors;
            let m = monitors.iter().find(|m| m.name == id).ok_or("the screen is not there any more")?;
            return Ok(Some(Area { of: self.root, x: m.x, y: m.y, width: m.width, height: m.height, on_screen: (m.x.into(), m.y.into()) }));
        }
        let conn = &self.conn;
        let ours = conn.get_geometry(id).map_err(failed)?.reply().map_err(|_| GONE)?;
        if conn.get_window_attributes(id).map_err(failed)?.reply().map_err(|_| GONE)?.map_state != MapState::VIEWABLE {
            return Ok(None);
        }
        // The frame around it is what the desktop keeps a picture of, also where other windows cover it.
        let mut top = id;
        loop {
            let parent = conn.query_tree(top).map_err(failed)?.reply().map_err(|_| GONE)?.parent;
            if parent == self.root || parent == x11rb::NONE {
                break;
            }
            top = parent;
        }
        let frame = conn.get_geometry(top).map_err(failed)?.reply().map_err(|_| GONE)?;
        let size = (frame.width, frame.height);
        // Every size has a new picture.
        if !self.pixmap.as_ref().is_some_and(|p| p.top == top && p.size == size) {
            if let Some(old) = self.pixmap.take() {
                let _ = conn.free_pixmap(old.id);
            }
            let pixmap = conn.generate_id().map_err(failed)?;
            conn.composite_redirect_window(top, Redirect::AUTOMATIC).map_err(failed)?.check().map_err(failed)?;
            if composite::name_window_pixmap(conn, top, pixmap).map_err(failed)?.check().is_err() {
                return Ok(None); // it went away or changed just now
            }
            self.pixmap = Some(Pixmap { id: pixmap, top, size });
        }
        let Some(pixmap) = &self.pixmap else { return Ok(None) };
        let border = i32::from(frame.border_width);
        let inside = conn.translate_coordinates(id, top, 0, 0).map_err(failed)?.reply().map_err(|_| GONE)?;
        let on_screen = conn.translate_coordinates(id, self.root, 0, 0).map_err(failed)?.reply().map_err(|_| GONE)?;
        let (x, y) = ((i32::from(inside.dst_x) + border).max(0), (i32::from(inside.dst_y) + border).max(0));
        let (width, height) = (i32::from(ours.width).min(i32::from(size.0) + 2 * border - x), i32::from(ours.height).min(i32::from(size.1) + 2 * border - y));
        if width < 16 || height < 16 {
            return Ok(None);
        }
        Ok(Some(Area {
            of: pixmap.id,
            x: x as i16,
            y: y as i16,
            width: width as u16,
            height: height as u16,
            on_screen: (on_screen.dst_x.into(), on_screen.dst_y.into()),
        }))
    }

    /// Takes a picture into `last`; whether it is another one than before.
    fn take(&mut self, a: Area) -> Result<bool> {
        let len = usize::from(a.width) * usize::from(a.height) * 4;
        if self.last.len() != len {
            self.last = Vec::new(); // another size is another picture
            if let Some(m) = self.memory.take() {
                let _ = self.conn.shm_detach(m.segment);
            }
            self.memory = Memory::new(&self.conn, len);
        }
        let plain;
        let (bytes, depth) = match &self.memory {
            Some(m) => {
                let ask = self.conn.shm_get_image(a.of, a.x, a.y, a.width, a.height, !0, ImageFormat::Z_PIXMAP.into(), m.segment, 0);
                (m.bytes(), ask.map_err(failed)?.reply().map_err(failed)?.depth)
            }
            // Not on this computer, or an old one.
            None => {
                plain = self.conn.get_image(ImageFormat::Z_PIXMAP, a.of, a.x, a.y, a.width, a.height, !0).map_err(failed)?.reply().map_err(failed)?;
                (&plain.data[..], plain.depth)
            }
        };
        if !matches!(depth, 24 | 32) || bytes.len() < len {
            return Err(failed(format!("pictures of depth {depth}")));
        }
        let changed = self.last != bytes[..len];
        if changed {
            self.last.clear();
            self.last.extend_from_slice(&bytes[..len]);
        }
        Ok(changed)
    }
}

impl Capture for X11 {
    fn grab(&mut self, image: &mut Image) -> Result<bool> {
        let Some(area) = self.find()? else { return Ok(false) };
        let mut changed = self.area.replace(area).is_none_or(|a| (a.width, a.height) != (area.width, area.height));
        match self.take(area) {
            Ok(c) => changed |= c,
            // A window changes its size whenever it wants to; the next picture will be right.
            Err(e) if self.source.kind == SourceKind::Window => {
                tracing::debug!("missed a picture: {e}");
                if let Some(old) = self.pixmap.take() {
                    let _ = self.conn.free_pixmap(old.id);
                }
                return Ok(false);
            }
            Err(e) => return Err(e),
        }
        let cursor = xfixes::get_cursor_image(&self.conn).map_err(failed)?.reply().map_err(failed)?;
        let (x, y) = (i32::from(cursor.x) - i32::from(cursor.xhot) - area.on_screen.0, i32::from(cursor.y) - i32::from(cursor.yhot) - area.on_screen.1);
        let (w, h) = (i32::from(cursor.width), i32::from(cursor.height));
        let seen = x < area.width.into() && y < area.height.into() && x + w > 0 && y + h > 0;
        let now = seen.then_some((cursor.cursor_serial, x, y));
        changed |= std::mem::replace(&mut self.cursor, now) != now;
        if !changed {
            return Ok(false);
        }
        image.resize(area.width.into(), area.height.into());
        image.bgra.copy_from_slice(&self.last);
        if seen {
            draw(image, (x, y), w as usize, &cursor.cursor_image);
        }
        Ok(true)
    }
}

/// Over the picture; the colours of a cursor are already multiplied with how opaque they are.
fn draw(image: &mut Image, (x, y): (i32, i32), width: usize, cursor: &[u32]) {
    for (row, pixels) in cursor.chunks_exact(width.max(1)).enumerate() {
        let Some(to) = usize::try_from(y + row as i32).ok().filter(|r| *r < image.height) else { continue };
        for (col, argb) in pixels.iter().enumerate() {
            let Some(at) = usize::try_from(x + col as i32).ok().filter(|c| *c < image.width) else { continue };
            let see_through = 255 - (argb >> 24);
            for (i, p) in image.bgra[(to * image.width + at) * 4..][..3].iter_mut().enumerate() {
                *p = ((argb >> (8 * i) & 255) + (u32::from(*p) * see_through + 127) / 255).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_covers_what_is_below_it() {
        let mut i = Image::default();
        i.resize(3, 2);
        i.bgra.fill(100);
        // Opaque red, nothing, half white; the last ones are outside.
        draw(&mut i, (1, 1), 3, &[0xffff_0000, 0x8080_8080, 0xffff_ffff, 0xffff_ffff, 0xffff_ffff, 0xffff_ffff]);
        let at = |x: usize, y: usize| i.bgra[(y * 3 + x) * 4..][..3].to_vec();
        assert_eq!(at(1, 1), [0, 0, 255]);
        assert_eq!(at(2, 1), [178, 178, 178]);
        assert_eq!((at(0, 0), at(0, 1)), (vec![100; 3], vec![100; 3]));
        draw(&mut i, (-1, -1), 2, &[0, 0, 0, 0xff00_0000]);
        assert_eq!(i.bgra[..3], [0, 0, 0]);
    }
}

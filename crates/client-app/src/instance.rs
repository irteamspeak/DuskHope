//! Opening the app again, or a link, goes to the window that is already there. The running app waits on
//! a port of this computer, and its number is in a file that only this user can read.

use std::{
    hash::{BuildHasher, Hasher, RandomState},
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use eframe::egui;

use crate::invite;

/// Longer than any link worth opening.
const MAX_LINE: u64 = 4096;
const HELLO: &str = "DuskHope";

/// Somebody opened the app again, so the window should come to the front.
static WANTED: AtomicBool = AtomicBool::new(false);

pub fn wanted() -> bool {
    WANTED.swap(false, Ordering::Relaxed)
}

fn path() -> PathBuf {
    duskhope_client_core::config_dir().join("running")
}

/// Let a running app do it. False if there is none.
pub fn hand_over(link: &str) -> bool {
    let ask = || -> Option<bool> {
        let running = std::fs::read_to_string(path()).ok()?;
        let (port, secret) = running.trim().split_once(' ')?;
        let to = (Ipv4Addr::LOCALHOST, port.parse().ok()?).into();
        let mut s = TcpStream::connect_timeout(&to, Duration::from_millis(500)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        s.write_all(format!("{secret}\n{}\n", link.replace(['\r', '\n'], "")).as_bytes()).ok()?;
        let mut answer = String::new();
        s.take(64).read_to_string(&mut answer).ok()?;
        Some(answer == HELLO)
    };
    ask().unwrap_or(false)
}

/// Take in what later starts of the app hand over.
pub fn listen(ctx: egui::Context) {
    let start = || -> std::io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let random = || RandomState::new().build_hasher().finish();
        let secret = format!("{:016x}{:016x}", random(), random());
        let mut options = std::fs::File::options();
        options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::fs::create_dir_all(duskhope_client_core::config_dir())?;
        options.open(path())?.write_all(format!("{} {secret}", listener.local_addr()?.port()).as_bytes())?;
        std::thread::Builder::new().name("instance".into()).spawn(move || {
            for s in listener.incoming().flatten() {
                if let Some(link) = receive(s, &secret) {
                    if !link.is_empty() {
                        invite::opened(&link);
                    }
                    WANTED.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                }
            }
        })?;
        Ok(())
    };
    if let Err(e) = start() {
        tracing::warn!("links will open a new window: {e}");
    }
}

/// The next start is on its own, although this one may still be here for a moment.
pub fn forget() {
    let _ = std::fs::remove_file(path());
}

fn receive(mut s: TcpStream, secret: &str) -> Option<String> {
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let mut lines = BufReader::new((&s).take(MAX_LINE)).lines();
    if lines.next()?.ok()? != secret {
        return None;
    }
    let link = lines.next()?.ok()?;
    s.write_all(HELLO.as_bytes()).ok()?;
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_takes_links_from_who_knows_the_secret() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ask = |text: &str| {
            let mut s = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            s.write_all(text.as_bytes()).unwrap();
            let got = receive(listener.accept().unwrap().0, "secret");
            let mut answer = String::new();
            let _ = s.read_to_string(&mut answer);
            (got, answer)
        };
        assert_eq!(ask("secret\nduskhope://x\n"), (Some("duskhope://x".into()), HELLO.into()));
        assert_eq!(ask("secret\n\n"), (Some(String::new()), HELLO.into()));
        assert_eq!(ask("GET / HTTP/1.1\r\n\r\n"), (None, String::new()));
    }
}

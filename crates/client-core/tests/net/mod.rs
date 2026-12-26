//! A real server, and a network that can fail.
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn server(port: u16, dir: &Path) -> Guard {
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let at = format!("127.0.0.1:{port}");
    let files = dir.join("f");
    let args = ["--open", "--bind", &at, "--files-dir", files.to_str().unwrap(), "--tls-dir", dir.to_str().unwrap()];
    let g = Guard(Command::new(bin).args(args).spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    let started = Instant::now();
    while TcpStream::connect(&at).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    g
}

/// Stands between a client and the server.
#[derive(Clone, Default)]
pub struct Network(Arc<Mutex<Vec<Wire>>>);

struct Wire {
    client: TcpStream,
    works: Arc<Mutex<bool>>,
}

impl Network {
    pub fn new(port: u16, to: u16) -> Self {
        let net = Self::default();
        let tcp = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let wires = net.0.clone();
        std::thread::spawn(move || {
            for client in tcp.incoming().flatten() {
                let Ok(server) = TcpStream::connect(("127.0.0.1", to)) else { continue };
                let works = Arc::new(Mutex::new(true));
                for (mut from, mut to) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client.try_clone().unwrap())] {
                    let works = works.clone();
                    std::thread::spawn(move || {
                        let mut buf = [0; 4096];
                        while let Ok(n @ 1..) = from.read(&mut buf) {
                            if *works.lock().unwrap() && to.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                        // Whoever is behind a broken network does not learn that it is over.
                        if *works.lock().unwrap() {
                            let _ = to.shutdown(Shutdown::Both);
                        } else {
                            std::thread::sleep(Duration::from_secs(60));
                        }
                    });
                }
                wires.lock().unwrap().push(Wire { client, works });
            }
        });
        // Voice, for one client at a time.
        let (inside, outside) = (UdpSocket::bind(("127.0.0.1", port)).unwrap(), Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
        outside.connect(("127.0.0.1", to)).unwrap();
        std::thread::spawn(move || {
            let last = Arc::new(Mutex::new(None));
            let (back, to_client, l) = (outside.clone(), inside.try_clone().unwrap(), last.clone());
            std::thread::spawn(move || loop {
                let mut buf = [0; 1500];
                if let (Ok(n), Some(at)) = (back.recv(&mut buf), *l.lock().unwrap()) {
                    let _ = to_client.send_to(&buf[..n], at);
                }
            });
            loop {
                let mut buf = [0; 1500];
                if let Ok((n, at)) = inside.recv_from(&mut buf) {
                    *last.lock().unwrap() = Some(at);
                    let _ = outside.send(&buf[..n]);
                }
            }
        });
        net
    }

    /// Nothing gets through any more. With `noticed`, the client's system says so.
    pub fn fail(&self, noticed: bool) {
        for w in self.0.lock().unwrap().drain(..) {
            *w.works.lock().unwrap() = false;
            if noticed {
                let _ = w.client.shutdown(Shutdown::Both);
            }
        }
    }
}

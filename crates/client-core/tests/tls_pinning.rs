//! Real server process + real Client: first-use pinning, reconnect, and changed-cert refusal.
use std::{path::{Path, PathBuf}, process::{Child, Command}, time::Duration};

use duskhope_client_core::{Client, TlsTrust};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait(); // or the next connection may still reach it
    }
}

fn server(port: u16, tls_dir: &Path) -> Guard {
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let g = Guard(
        Command::new(bin)
            .args(["--open", "--bind", &format!("127.0.0.1:{port}"), "--files-dir", tls_dir.join("f").to_str().unwrap(), "--tls-dir", tls_dir.to_str().unwrap()])
            .spawn()
            .expect("server binary (run `cargo build -p duskhope-server` first)"),
    );
    let started = std::time::Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    g
}

#[test]
fn tofu_pinning() {
    let dir = std::env::temp_dir().join(format!("duskhope-tls-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let kh = dir.join("known_hosts");
    std::env::set_var("DUSKHOPE_KNOWN_HOSTS", &kh);
    let tls_dir = dir.join("tls");
    let addr = "127.0.0.1:47880";

    let s = server(47880, &tls_dir);
    let c = Client::connect(addr, "a", "", None, || {}).unwrap();
    assert!(matches!(c.tls_trust, TlsTrust::NewlyPinned(_)));
    drop(c);
    let c = Client::connect(addr, "a", "", None, || {}).unwrap();
    assert!(matches!(c.tls_trust, TlsTrust::Pinned(_)));
    drop(c);
    drop(s);

    // Server comes back with a different certificate: must be refused.
    std::fs::remove_dir_all(&tls_dir).unwrap();
    let _s = server(47880, &tls_dir);
    let err = Client::connect(addr, "a", "", None, || {}).err().expect("changed cert must be refused");
    assert!(format!("{err:#}").contains("changed"), "{err:#}");
}

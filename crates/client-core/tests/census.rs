//! How many people are on a DuskHope server, asked from outside: `cargo build -p duskhope-server` first.
//! On its own, because where the known servers are is set for the whole process.
use std::{process::{Child, Command}, time::{Duration, Instant}};

use duskhope_client_core::{pulse, Client, Pulse, ServerKind};

struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_server_counts_people_for_those_who_may_come_in() {
    let dir = std::env::temp_dir().join(format!("duskhope-census-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    let addr = "127.0.0.1:27913";
    let ask = |password: &str| pulse(ServerKind::Dusk, addr, password);
    assert_eq!(ask("secret"), Pulse::Down);
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let args = ["--password", "secret", "--bind", addr, "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()].map(String::from);
    let _server = Guard(Command::new(bin).args(args).spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < end, "timed out: server up");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ask("secret"), Pulse::Up, "the password goes only to servers that we know");
    let ali = Client::connect(addr, "ali", "secret", None, || {}).unwrap();
    assert_eq!(ask("secret"), Pulse::People(1));
    let sara = Client::connect(addr, "sara", "secret", None, || {}).unwrap();
    assert_eq!(ask("secret"), Pulse::People(2));
    assert_eq!(ask("wrong"), Pulse::Refused);
    drop(sara);
    let end = Instant::now() + Duration::from_secs(10);
    while ask("secret") != Pulse::People(1) {
        assert!(Instant::now() < end, "timed out: sara is gone");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Asking is no way around the limit for passwords.
    assert!((0..12).all(|_| ask("wrong") == Pulse::Refused));
    assert_eq!(ask("secret"), Pulse::Refused);
    drop(ali);
    std::fs::remove_dir_all(dir).unwrap();
}

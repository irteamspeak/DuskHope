//! Files on a DuskHope server, through the real one: `cargo build -p duskhope-server` first.
use super::*;

fn ended(rx: Receiver<Transfer>) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let t = rx.recv_deadline(end).expect("the transfer ends");
        if t.finished {
            return t.error.map_or(Ok(()), Err);
        }
    }
}

fn shared(c: &Client) -> FileInfo {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(f) = c.poll_events().find_map(|e| if let Event::Said { line, .. } = e { line.file } else { None }) {
            return f;
        }
        assert!(Instant::now() < end, "timed out: the file");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn files_come_out_as_they_went_in() {
    let dir = std::env::temp_dir().join(format!("duskhope-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DUSKHOPE_CONFIG_DIR", &dir);
    let addr = "127.0.0.1:47897";
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/duskhope-server");
    let mut server = std::process::Command::new(bin);
    let args = ["--open", "--max-file-mib", "4", "--bind", addr, "--files-dir", dir.join("files").to_str().unwrap(), "--tls-dir", dir.join("tls").to_str().unwrap()].map(String::from);
    let server = soundboard_e2e::Guard(server.args(args).spawn().expect("server binary (run `cargo build -p duskhope-server` first)"));
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < end, "timed out: server up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (ali, sara) = (Client::connect(addr, "ali", "", None, || {}).unwrap(), Client::connect(addr, "sara", "", None, || {}).unwrap());

    let data: Vec<u8> = (0..3_000_001u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let (from, to) = (dir.join("عکس من (1).bin"), dir.join("got.bin"));
    std::fs::write(&from, &data).unwrap();
    assert_eq!(ended(ali.upload_file(from, || {})), Ok(()));
    let file = shared(&sara);
    assert_eq!((file.name.as_str(), file.size, file.from), ("عکس من (1).bin", data.len() as u64, ali.welcome.user));
    assert!(sara.has_file(&file));
    assert_eq!(ended(sara.download_file(file.clone(), to.clone(), 1000, || {})), Err(transfer::TOO_LARGE.into()));
    assert!(!to.exists());
    assert_eq!(ended(sara.download_file(file.clone(), to.clone(), u64::MAX, || {})), Ok(()));
    assert!(std::fs::read(&to).unwrap() == data, "other bytes");

    std::fs::write(dir.join("large"), vec![0; 5 << 20]).unwrap();
    assert_eq!(ended(ali.upload_file(dir.join("large"), || {})), Err("file size not allowed".into()));
    assert_eq!(ended(ali.download_file(FileInfo { id: 99, ..file.clone() }, to.clone(), u64::MAX, || {})), Err("no such file".into()));

    // What we have stays as it is when the next download fails.
    drop(server);
    assert_eq!(ended(sara.download_file(file, to.clone(), u64::MAX, || {})), Err(transfer::LOST.into()));
    assert!(std::fs::read(&to).unwrap() == data);
    std::fs::remove_dir_all(dir).unwrap();
}

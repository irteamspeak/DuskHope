//! Gets a new version and puts it where the app is. Whoever controls the web page or the connection must
//! not be able to give us a program of their own: the list of checksums is signed with a key that only the
//! release build has (`release.pub` is its public half), and the signature names the version, so an old
//! one can't be passed off as new.

use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
    time::Duration,
};

use anyhow::{bail, ensure, Context};
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

pub const KEY: &str = include_str!("../release.pub");

/// Given to the app when it starts again after an update that interrupted a call.
pub const RETURN: &str = "--return";

/// What this system runs, as the release calls it.
const NAME: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("DuskHope-windows-x64.exe")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("DuskHope-macos-arm64.tar.gz")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("DuskHope-linux-x64.tar.gz")
} else {
    None
};

/// Several times what it is now.
const MAX_SIZE: u64 = 300 << 20;
/// A request gets this long, and the next one goes on where it ended. So a slow connection gets there
/// too, and one that hangs is noticed.
const PATIENCE: Duration = Duration::from_secs(90);
/// This many requests in a row may bring nothing.
const TRIES: u32 = 5;

/// A folder for what is being downloaded.
pub fn folder() -> PathBuf {
    duskhope_client_core::cache_dir().join("update")
}

/// Delete what was downloaded: it has been installed.
pub fn forget() {
    let _ = fs::remove_dir_all(folder());
}

/// A new version, downloaded.
#[derive(Debug)]
pub struct Package {
    path: PathBuf,
    sha256: String,
}

impl Package {
    /// None if the version is not there for this system. `wait` returns when the connection may be used for
    /// something large, and `progress` gets percents.
    pub fn get(releases: &str, key: &str, version: &str, folder: &Path, wait: impl Fn(), progress: impl Fn(u8)) -> anyhow::Result<Option<Self>> {
        let Some(name) = NAME else { return Ok(None) };
        let from = format!("{releases}/download/v{version}");
        let agent = agent(releases.starts_with("https://"));
        let text = |name: &str| -> anyhow::Result<String> { Ok(agent.get(format!("{from}/{name}")).call().with_context(|| name.to_string())?.into_body().with_config().limit(1 << 20).read_to_string()?) };
        let Some(sha256) = checksum(&text("SHA256SUMS")?, &text("SHA256SUMS.minisig")?, key, version, name)? else { return Ok(None) };
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("{version}-{name}"));
        // Of versions that were out in the meantime.
        for old in fs::read_dir(folder)?.flatten().filter(|f| f.path() != path) {
            let _ = fs::remove_file(old.path());
        }
        let package = Self { path, sha256 };
        if package.read().is_err() {
            load(&agent, &format!("{from}/{name}"), &package.path, wait, progress)?;
            if let Err(e) = package.read() {
                // Going on with it would never make it right.
                let _ = fs::remove_file(&package.path);
                return Err(e);
            }
        }
        Ok(Some(package))
    }

    /// The bytes that were signed. Read again when they are used, as the file may have changed since.
    pub fn read(&self) -> anyhow::Result<Vec<u8>> {
        let bytes = fs::read(&self.path)?;
        let got: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        ensure!(got == self.sha256, "the download is damaged");
        Ok(bytes)
    }
}

fn agent(https: bool) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(PATIENCE)).https_only(https).user_agent("DuskHope").build().into()
}

/// The checksum of the file called `name`, if the list has it and is really ours.
fn checksum(list: &str, signature: &str, key: &str, version: &str, name: &str) -> anyhow::Result<Option<String>> {
    let signature = Signature::decode(signature).context("the signature is damaged")?;
    PublicKey::decode(key).and_then(|k| k.verify(list.as_bytes(), &signature, false)).context("the signature is wrong")?;
    let signed = signature.trusted_comment();
    ensure!(signed == format!("DuskHope v{version}"), "the signature is for {signed:?}");
    Ok(list.lines().filter_map(|l| l.split_once("  ")).find(|(_, n)| *n == name).map(|(sum, _)| sum.to_string()))
}

/// Download into a file, after what is already there.
fn load(agent: &ureq::Agent, url: &str, to: &Path, wait: impl Fn(), progress: impl Fn(u8)) -> anyhow::Result<()> {
    let mut file = fs::File::options().create(true).truncate(false).write(true).open(to)?;
    let mut have = file.seek(SeekFrom::End(0))?;
    let mut failed = 0;
    loop {
        wait();
        let before = have;
        let mut part = || -> anyhow::Result<bool> {
            let answer = agent.get(url).header("range", format!("bytes={have}-")).call()?;
            if answer.status() != 206 {
                // It sends everything.
                file.set_len(0)?;
                file.rewind()?;
                have = 0;
            }
            let length: u64 = answer.headers().get("content-length").and_then(|l| l.to_str().ok()?.parse().ok()).context("no length")?;
            let size = have + length;
            ensure!(size <= MAX_SIZE, "{size} bytes is too much");
            let mut body = answer.into_body().into_reader();
            let mut buffer = vec![0; 64 << 10];
            while have < size {
                let n = body.read(&mut buffer)?;
                if n == 0 {
                    return Ok(false);
                }
                file.write_all(&buffer[..n])?;
                have += n as u64;
                progress((have * 100 / size.max(1)).min(100) as u8);
                wait();
            }
            Ok(true)
        };
        match part() {
            Ok(true) => return Ok(()),
            // There is nothing after what we have: the checksum tells whether it is right.
            Err(e) if matches!(e.downcast_ref(), Some(ureq::Error::StatusCode(416))) => return Ok(()),
            Err(e) if matches!(e.downcast_ref(), Some(ureq::Error::StatusCode(404))) => return Err(e),
            result => {
                failed = if have > before { 0 } else { failed + 1 };
                if failed == TRIES {
                    return Err(result.err().unwrap_or_else(|| anyhow::anyhow!("the connection was closed")));
                }
                thread::sleep(Duration::from_secs(failed as u64 * 2));
            }
        }
    }
}

/// The program's file, or the app's folder on a Mac.
#[derive(Clone, Debug)]
pub struct Place(PathBuf);

impl Place {
    /// None if it can't be replaced: built by somebody who works on it, or for a system that no release is
    /// made for.
    pub fn of_app() -> Option<Self> {
        if cfg!(debug_assertions) || NAME.is_none() || PublicKey::decode(KEY).is_err() {
            return None;
        }
        Self::of(std::env::current_exe().ok()?)
    }

    fn of(program: PathBuf) -> Option<Self> {
        if !cfg!(target_os = "macos") {
            return Some(Self(program));
        }
        let app = program.ancestors().nth(3)?;
        if app.extension()? != "app" || !program.parent()?.ends_with("Contents/MacOS") {
            return None;
        }
        // An app that still is where it was downloaded is run by macOS from a copy that nobody can write to.
        if app.components().any(|c| c.as_os_str() == "AppTranslocation") {
            return Self::in_applications(Path::new("/Applications"));
        }
        Some(Self(app.to_path_buf()))
    }

    /// Where apps belong on a Mac. None if something else has our name there.
    fn in_applications(folder: &Path) -> Option<Self> {
        let app = folder.join("DuskHope.app");
        let ours = || fs::read_to_string(app.join("Contents/Info.plist")).is_ok_and(|t| t.contains("<string>app.duskhope.client</string>"));
        (fs::symlink_metadata(&app).is_err() || ours()).then_some(Self(app))
    }

    /// Whether the new version is somewhere else than the one that runs.
    pub fn moves(&self) -> bool {
        cfg!(target_os = "macos") && std::env::current_exe().is_ok_and(|e| !e.starts_with(&self.0))
    }

    /// A folder next to the app, as only within a disk things can be moved in one step.
    fn workshop(&self) -> PathBuf {
        self.0.with_file_name(".DuskHope.update")
    }

    /// Clean up after the last update, and see whether we may change things here. Not in a folder of the
    /// system, and not where macOS runs an app that was never moved out of the downloads.
    pub fn prepare(&self) -> bool {
        let workshop = self.workshop();
        for _ in 0..20 {
            match fs::remove_dir_all(&workshop) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {}
                _ => break,
            }
            // Windows keeps the old program until it has ended.
            thread::sleep(Duration::from_millis(500));
        }
        let made = fs::create_dir(&workshop).and_then(|()| fs::remove_dir(&workshop));
        if let Err(e) = &made {
            tracing::info!("new versions have to be installed by hand: {}: {e}", workshop.display());
        }
        made.is_ok()
    }

    /// Replace the app, all of it or nothing. The running one goes on.
    pub fn install(&self, package: &[u8]) -> anyhow::Result<()> {
        let workshop = self.workshop();
        let _ = fs::remove_dir_all(&workshop);
        fs::create_dir(&workshop)?;
        let done = unpack(package, &workshop).and_then(|new| self.swap(&new, &workshop.join("old")));
        // On Windows the old program is in there, and running. The next start deletes it.
        let _ = fs::remove_dir_all(&workshop);
        done
    }

    fn swap(&self, new: &Path, old: &Path) -> anyhow::Result<()> {
        if cfg!(target_os = "linux") {
            return Ok(fs::rename(new, &self.0)?);
        }
        // Windows lets a running program be moved, but not replaced, and nothing replaces a folder.
        let there = match fs::rename(&self.0, old) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.moves() => false,
            moved => moved.map(|()| true)?,
        };
        if let Err(e) = fs::rename(new, &self.0) {
            if !there {
                return Err(e.into());
            }
            fs::rename(old, &self.0).with_context(|| format!("the app is now at {}", old.display()))?;
            return Err(e.into());
        }
        Ok(())
    }

    fn start(&self, back: bool) -> std::io::Result<()> {
        let mut command = if cfg!(target_os = "macos") {
            // As from the Finder, so that macOS sees an app of its own, and not a part of this one.
            let mut open = Command::new("/usr/bin/open");
            open.arg("-n").arg(&self.0).arg("--args");
            open
        } else {
            Command::new(&self.0)
        };
        if back {
            command.arg(RETURN);
        }
        let mut child = command.stdin(Stdio::null()).spawn()?;
        if cfg!(target_os = "macos") {
            let status = child.wait()?;
            if !status.success() {
                return Err(std::io::Error::other(format!("open: {status}")));
            }
        }
        Ok(())
    }
}

/// The new app, inside `folder`.
fn unpack(package: &[u8], folder: &Path) -> anyhow::Result<PathBuf> {
    if cfg!(windows) {
        let new = folder.join("new.exe");
        fs::write(&new, package)?;
        return Ok(new);
    }
    let name = if cfg!(target_os = "macos") { "DuskHope.app" } else { "duskhope-client-app" };
    let mut tar = Command::new("tar").args(["-xzf", "-", "-C"]).arg(folder).arg(name).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().context("tar")?;
    // If it stops early, it says why.
    let _ = tar.stdin.take().context("tar")?.write_all(package);
    let done = tar.wait_with_output()?;
    if !done.status.success() {
        bail!("tar: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(folder.join(name))
}

static RESTART: Mutex<Option<Place>> = Mutex::new(None);
static RETURNS: AtomicBool = AtomicBool::new(false);

pub fn restart_from(place: Place) {
    *RESTART.lock().unwrap() = Some(place);
}

/// Whether the new version goes to the server that this one was on.
pub fn return_to_server(yes: bool) {
    RETURNS.store(yes, Ordering::Relaxed);
}

/// Start the new version, if there is one, when this one is done.
pub fn restart() {
    if let Some(place) = RESTART.lock().unwrap().take() {
        // Or it would hand over to this one.
        crate::instance::forget();
        if let Err(e) = place.start(RETURNS.load(Ordering::Relaxed)) {
            tracing::error!("could not start the new version: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::Arc,
    };

    use minisign::{KeyAlgorithm, KeyPair};

    use super::*;

    /// An empty folder of its own for a test, gone afterwards.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("duskhope-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Release {
        address: String,
        key: String,
        /// The `range` of every request for the package.
        ranges: Arc<Mutex<Vec<String>>>,
    }

    fn sign(pair: &KeyPair, list: &str, comment: &str) -> String {
        minisign::sign(None, &pair.sk, list.as_bytes(), Some(comment), None).unwrap().into_string()
    }

    /// Stands in for GitHub, with version 9.0.0. It hangs up in the middle of the first `cuts` answers.
    fn publish(package: &[u8], comment: &str, cuts: usize) -> Release {
        let pair = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let sum: String = Sha256::digest(package).iter().map(|b| format!("{b:02x}")).collect();
        let list = format!("{}  other\n{sum}  {}\n", "0".repeat(64), NAME.unwrap());
        let files = HashMap::from([
            ("SHA256SUMS.minisig".to_string(), sign(&pair, &list, comment).into_bytes()),
            ("SHA256SUMS".to_string(), list.into_bytes()),
            (NAME.unwrap().to_string(), package.to_vec()),
        ]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let seen = ranges.clone();
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let lines: Vec<String> = BufReader::new(&s).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let name = lines[0].split(' ').nth(1).unwrap().strip_prefix("/download/v9.0.0/").unwrap();
                let bytes = &files[name];
                let range = lines.iter().find_map(|l| l.to_lowercase().strip_prefix("range: ").map(str::to_string));
                let from = range.as_ref().map_or(0, |r| r[6..].trim_end_matches('-').parse().unwrap());
                let mut end = bytes.len();
                if let Some(r) = range {
                    let mut seen = seen.lock().unwrap();
                    seen.push(r);
                    if seen.len() <= cuts {
                        end = from + (end - from) / 2;
                    }
                }
                let _ = if from >= bytes.len() {
                    write!(s, "HTTP/1.1 416 Range Not Satisfiable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                } else {
                    let status = if from > 0 { "206 Partial Content" } else { "200 OK" };
                    write!(s, "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len() - from).and_then(|()| s.write_all(&bytes[from..end]))
                };
            }
        });
        Release { address, key: pair.pk.to_box().unwrap().into_string(), ranges }
    }

    fn get(r: &Release, folder: &Folder) -> anyhow::Result<Option<Package>> {
        Package::get(&r.address, &r.key, "9.0.0", &folder.0, || {}, |_| {})
    }

    #[test]
    fn goes_on_after_a_broken_connection() {
        let folder = Folder::new("resume");
        let package: Vec<u8> = (0..400_000u32).map(|i| (i * 7) as u8).collect();
        let r = publish(&package, "DuskHope v9.0.0", 2);
        assert_eq!(get(&r, &folder).unwrap().unwrap().read().unwrap(), package);
        assert_eq!(*r.ranges.lock().unwrap(), ["bytes=0-", "bytes=200000-", "bytes=300000-"]);
        // It is there already.
        get(&r, &folder).unwrap().unwrap();
        assert_eq!(r.ranges.lock().unwrap().len(), 3);
    }

    #[test]
    fn goes_on_with_what_another_source_sent() {
        let folder = Folder::new("sources");
        let package: Vec<u8> = (0..400_000u32).map(|i| (i * 7) as u8).collect();
        fs::write(folder.0.join(format!("9.0.0-{}", NAME.unwrap())), &package[..250_000]).unwrap();
        let r = publish(&package, "DuskHope v9.0.0", 0);
        assert_eq!(get(&r, &folder).unwrap().unwrap().read().unwrap(), package);
        assert_eq!(*r.ranges.lock().unwrap(), ["bytes=250000-"]);
    }

    #[test]
    fn starts_over_when_the_file_is_wrong() {
        let folder = Folder::new("damaged");
        let r = publish(b"the new version", "DuskHope v9.0.0", 0);
        let path = folder.0.join(format!("9.0.0-{}", NAME.unwrap()));
        fs::write(folder.0.join("8.0.0-old"), "old").unwrap();
        fs::write(&path, "something else, and longer").unwrap();
        assert!(get(&r, &folder).unwrap_err().to_string().contains("damaged"));
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
        let package = get(&r, &folder).unwrap().unwrap();
        assert_eq!(package.read().unwrap(), b"the new version");
        // Nor is it used if somebody changes it later.
        fs::write(&path, "the bad version").unwrap();
        assert!(package.read().is_err());
    }

    #[test]
    fn only_takes_what_we_signed() {
        let pair = || KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let (ours, theirs) = (pair(), pair());
        let key = ours.pk.to_box().unwrap().into_string();
        let list = "aa  one\nbb  two\n";
        let signature = sign(&ours, list, "DuskHope v9.0.0");
        let check = |list: &str, signature: &str, name: &str| checksum(list, signature, &key, "9.0.0", name).map_err(|e| e.to_string());
        assert_eq!(check(list, &signature, "two"), Ok(Some("bb".into())));
        assert_eq!(check(list, &signature, "three"), Ok(None));
        assert!(check("aa  one\ncc  two\n", &signature, "two").is_err());
        assert!(check(list, &sign(&theirs, list, "DuskHope v9.0.0"), "two").is_err());
        // An older version under a newer name, and a comment that was changed.
        assert!(check(list, &sign(&ours, list, "DuskHope v8.0.0"), "two").unwrap_err().contains("v8.0.0"));
        assert!(check(list, &sign(&ours, list, "DuskHope v8.0.0").replace("v8.0.0", "v9.0.0"), "two").is_err());
        assert!(check(list, "", "two").is_err());
    }

    /// Like the release does it, but the program is `program`.
    fn pack(folder: &Path, program: &Path) -> Vec<u8> {
        if cfg!(windows) {
            return fs::read(program).unwrap();
        }
        let name = if cfg!(target_os = "macos") { "DuskHope.app" } else { "duskhope-client-app" };
        let to = folder.join(name);
        let to = if cfg!(target_os = "macos") { to.join("Contents/MacOS/duskhope-client-app") } else { to };
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(program, to).unwrap();
        let packed = folder.join("packed.tar.gz");
        assert!(Command::new("tar").arg("-czf").arg(&packed).arg("-C").arg(folder).arg(name).status().unwrap().success());
        fs::read(packed).unwrap()
    }

    /// Replaces a program while it runs, which every system sees differently.
    #[test]
    fn replaces_the_running_app() {
        // The old one is this test, waiting in `waits_to_be_replaced`. The new one is any other program that
        // doesn't care what it is called, as `ls` does on newer Ubuntus.
        let folder = Folder::new("replace");
        let home = folder.0.join("a folder");
        let program = if cfg!(target_os = "macos") { home.join("My DuskHope.app/Contents/MacOS/duskhope-client-app") } else { home.join("DuskHope (1).exe") };
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let mut running = Command::new(&program).args(["--ignored", "--exact", "install::tests::waits_to_be_replaced"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(running.try_wait().unwrap().is_none());

        let other = if cfg!(windows) { PathBuf::from(std::env::var_os("ComSpec").unwrap()) } else { PathBuf::from("/bin/sh") };
        let package = pack(&folder.0, &other);
        let place = Place::of(program.clone()).unwrap();
        assert!(place.prepare());
        place.install(&package).unwrap();
        assert_eq!(fs::read(&program).unwrap(), fs::read(&other).unwrap());
        assert!(running.try_wait().unwrap().is_none(), "the old one stopped");

        drop(running.stdin.take());
        assert!(running.wait().unwrap().success());
        assert!(place.prepare());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1, "something was left behind");
        // A Mac runs its own programs only where they belong.
        #[cfg(target_os = "linux")]
        assert!(Command::new(&program).args(["-c", "exit 0"]).status().unwrap().success());
    }

    #[test]
    #[ignore = "started by replaces_the_running_app"]
    fn waits_to_be_replaced() {
        let _ = std::io::stdin().read(&mut [0]);
    }

    #[test]
    fn keeps_the_app_when_the_package_is_bad() {
        let folder = Folder::new("bad");
        let place = Place(folder.0.join("app"));
        fs::write(&place.0, "the old one").unwrap();
        if !cfg!(windows) {
            assert!(place.install(b"not an archive").is_err());
        }
        assert!(place.swap(&folder.0.join("missing"), &folder.0.join("old")).is_err());
        assert_eq!(fs::read(&place.0).unwrap(), b"the old one");
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn knows_when_it_may_not_change_the_folder() {
        assert!(!Place(PathBuf::from("/no such folder/app")).prepare());
        #[cfg(target_os = "macos")]
        assert!(Place::of("/usr/local/bin/duskhope-client-app".into()).is_none());
    }

    /// Started from the downloads, it goes to where apps belong, whether an old one is there or not.
    #[test]
    #[cfg(target_os = "macos")]
    fn moves_out_of_the_downloads() {
        let run = "/private/var/folders/x/T/AppTranslocation/1-2/d/DuskHope.app/Contents/MacOS/duskhope-client-app";
        if let Some(place) = Place::of(run.into()) {
            assert_eq!(place.0, Path::new("/Applications/DuskHope.app"));
            assert!(place.moves());
        }

        let folder = Folder::new("applications");
        let app = folder.0.join("DuskHope.app");
        let plist = |id: &str| {
            fs::create_dir_all(app.join("Contents")).unwrap();
            fs::write(app.join("Contents/Info.plist"), format!("<string>{id}</string>")).unwrap();
        };
        let new = folder.0.join("new");
        let put = |n: &str| {
            fs::create_dir(&new).unwrap();
            fs::write(new.join("version"), n).unwrap();
        };
        let version = || fs::read_to_string(app.join("version")).unwrap();
        // Nothing there yet.
        put("1");
        Place::in_applications(&folder.0).unwrap().swap(&new, &folder.0.join("old")).unwrap();
        assert_eq!(version(), "1");
        // Then an old one of ours.
        plist("app.duskhope.client");
        put("2");
        Place::in_applications(&folder.0).unwrap().swap(&new, &folder.0.join("old")).unwrap();
        assert_eq!(version(), "2");
        // Not ours.
        plist("com.example.other");
        assert!(Place::in_applications(&folder.0).is_none());
    }

    /// A real one: DUSKHOPE_APP is a copy of the app, or where one is to be, and gets the version in DUSKHOPE_VERSION.
    /// DUSKHOPE_SOURCE is where from, if not from voiceteam.ir.
    #[test]
    #[ignore = "needs the internet, and replaces an app"]
    fn gets_a_published_version() {
        let (app, version) = (PathBuf::from(std::env::var("DUSKHOPE_APP").unwrap()), std::env::var("DUSKHOPE_VERSION").unwrap());
        let folder = Folder::new("published");
        let steps = Mutex::new(Vec::new());
        let source = std::env::var("DUSKHOPE_SOURCE").unwrap_or("https://voiceteam.ir/clients/duskhope/releases".into());
        let package = Package::get(&source, KEY, &version, &folder.0, || {}, |p| steps.lock().unwrap().push(p)).unwrap().unwrap();
        let place = Place(app);
        assert!(place.prepare());
        place.install(&package.read().unwrap()).unwrap();
        let steps = steps.into_inner().unwrap();
        println!("{} steps up to {}%", steps.len(), steps.last().unwrap());
    }
}

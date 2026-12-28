//! What the app was doing when something went wrong, for the people who are asked about it: a log on this
//! computer, also of the time before, and where the app crashed. Nobody gets it unless the user copies it.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    panic::PanicHookInfo,
    path::Path,
    sync::{Mutex, OnceLock, TryLockError},
};

use tracing_subscriber::{filter::Targets, fmt, layer::SubscriberExt, util::SubscriberInitExt};

const NOW: &str = "log.txt";
const BEFORE: &str = "log-before.txt";
/// The log starts again when it gets longer.
const MOST: u64 = 512 << 10;
/// So much of the end of each log is in the report.
const TAIL: u64 = 24 << 10;
const CRASHED: &str = "DuskHope crashed: ";

struct Log {
    file: File,
    len: u64,
}

impl Log {
    /// Goes on with a new file. The one from the time before stays until the next start.
    fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        match fs::rename(dir.join(NOW), dir.join(BEFORE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        Ok(Self { file: File::create(dir.join(NOW))?, len: 0 })
    }

    fn add(&mut self, text: &[u8]) -> io::Result<()> {
        if self.len + text.len() as u64 > MOST {
            self.file.set_len(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.len = 0;
        }
        self.file.write_all(text)?;
        self.len += text.len() as u64;
        Ok(())
    }
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);
/// Whether the app crashed the last time.
static CRASHED_BEFORE: OnceLock<bool> = OnceLock::new();

/// Never waits: a crash may come while this very thread writes.
fn add(text: &[u8]) {
    let mut log = match LOG.try_lock() {
        Ok(log) => log,
        Err(TryLockError::Poisoned(log)) => log.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    // Without a log the app works just as well.
    if log.as_mut().is_some_and(|l| l.add(text).is_err()) {
        *log = None;
    }
}

struct ToFile;

impl Write for ToFile {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        // Lines of other threads may wait a moment, those of a crash can't.
        if let Some(l) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            l.add(text)?;
        }
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What happens is also said on the terminal, if there is one. `RUST_LOG` says how much of it.
pub fn start() {
    let wanted = std::env::var("RUST_LOG").ok().and_then(|v| v.parse().ok());
    let wanted: Targets = wanted.unwrap_or_else(|| Targets::new().with_default(tracing::Level::INFO));
    let file = fmt::layer().with_ansi(false).with_writer(|| ToFile);
    tracing_subscriber::registry().with(wanted).with(fmt::layer()).with(file).init();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        add(crash(info).as_bytes());
        usual(info);
    }));
}

fn crash(info: &PanicHookInfo) -> String {
    let thread = std::thread::current();
    let at = chrono::Local::now().format("%F %T %:z");
    format!("{CRASHED}{at}, thread {}, {info}\n", thread.name().unwrap_or("without a name"))
}

/// Write to the file from now on. Only the app that stays does this: opening it a second time only shows the first.
pub fn keep() {
    let dir = duskhope_client_core::config_dir();
    match Log::open(&dir) {
        Ok(log) => {
            *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(log);
            let _ = CRASHED_BEFORE.set(tail(&dir.join(BEFORE)).contains(CRASHED));
            tracing::info!("{}", about());
        }
        Err(e) => tracing::warn!("no log is kept: {e}"),
    }
}

pub fn crashed_before() -> bool {
    CRASHED_BEFORE.get().copied().unwrap_or(false)
}

fn about() -> String {
    format!("DuskHope {}, {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
}

/// The last lines of a log.
fn tail(path: &Path) -> String {
    let read = || -> io::Result<String> {
        let mut file = File::open(path)?;
        let skip = file.metadata()?.len().saturating_sub(TAIL);
        file.seek(SeekFrom::Start(skip))?;
        let mut end = Vec::new();
        file.take(TAIL).read_to_end(&mut end)?;
        let end = String::from_utf8_lossy(&end);
        // The first line is only half there.
        Ok(if skip > 0 { end.split_once('\n').map_or("", |(_, rest)| rest).into() } else { end.into() })
    };
    read().unwrap_or_default()
}

/// For the clipboard.
pub fn text() -> String {
    text_from(&duskhope_client_core::config_dir())
}

fn text_from(dir: &Path) -> String {
    let part = |file: &str| Some(tail(&dir.join(file)).trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "(empty)".into());
    format!("{}\n\n--- The time before ---\n{}\n\n--- This time ---\n{}\n", about(), part(BEFORE), part(NOW))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("duskhope-report-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_report_has_this_time_and_the_time_before() {
        let dir = folder("two");
        assert!(text_from(&dir).contains("(empty)"));
        for time in ["first", "second", "third"] {
            Log::open(&dir).unwrap().add(format!("{time} سلام\n").as_bytes()).unwrap();
        }
        let text = text_from(&dir);
        assert!(text.starts_with(&about()) && !text.contains("first"), "{text}");
        assert!(text.find("second سلام").unwrap() < text.find("third سلام").unwrap(), "{text}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_log_does_not_grow_for_ever() {
        let dir = folder("long");
        let mut log = Log::open(&dir).unwrap();
        for n in 0..30_000 {
            log.add(format!("line {n} of many, so that it gets long\n").as_bytes()).unwrap();
        }
        assert!(fs::metadata(dir.join(NOW)).unwrap().len() <= MOST);
        let end = tail(&dir.join(NOW));
        assert!(end.len() as u64 <= TAIL && end.starts_with("line ") && end.contains("line 29999 "), "{end}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// In a process of its own, because the hook and the log are there once for all tests.
    #[test]
    fn a_crash_is_in_the_report_of_the_next_time() {
        const CHILD: &str = "DUSKHOPE_TEST_CRASH";
        if std::env::var_os(CHILD).is_some() {
            start();
            keep();
            tracing::info!("before it");
            // While a line is written, too: that must not hang.
            let _held = LOG.lock().unwrap();
            let _ = std::thread::spawn(|| panic!("not said")).join();
            drop(_held);
            panic!("on purpose");
        }
        let dir = folder("crash");
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "report::tests::a_crash_is_in_the_report_of_the_next_time"])
            .env(CHILD, "1")
            .env("DUSKHOPE_CONFIG_DIR", &dir)
            .env_remove("RUST_LOG")
            .output()
            .unwrap();
        assert!(!run.status.success());
        let dir = dir.join("DuskHope");
        Log::open(&dir).unwrap();
        let before = tail(&dir.join(BEFORE));
        assert!(before.contains("before it") && before.contains(CRASHED) && before.contains("on purpose") && before.contains("report.rs:"), "{before}");
        assert!(!before.contains('\u{1b}'), "no colours in a file: {before}");
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}

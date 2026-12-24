//! Compiles the Java class that `android.rs` loads. Does nothing for other systems.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=android/java/TextInput.java");
    println!("cargo::rerun-if-env-changed=ANDROID_HOME");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    let sdk = PathBuf::from(env::var("ANDROID_HOME").expect("set ANDROID_HOME to the Android SDK"));
    let newest = |dir: &str, file: &str| {
        let number = |p: &PathBuf| -> Vec<u32> {
            let name = p.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy().into_owned();
            name.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
        };
        let found = fs::read_dir(sdk.join(dir)).into_iter().flatten().flatten().map(|e| e.path().join(file)).filter(|p| p.exists());
        found.max_by_key(number).unwrap_or_else(|| panic!("no {dir}/*/{file} in {}", sdk.display()))
    };
    let jar = newest("platforms", "android.jar");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let classes = out.join("classes");
    let _ = fs::remove_dir_all(&classes);
    fs::create_dir_all(&classes).unwrap();
    run(Command::new("javac").args(["-nowarn", "--release", "11", "-cp"]).arg(&jar).arg("-d").arg(&classes).arg("android/java/TextInput.java"));
    let compiled = fs::read_dir(classes.join("app/duskhope/client")).unwrap().flatten().map(|e| e.path());
    // Writes classes.dex.
    run(Command::new(newest("build-tools", "d8")).args(["--release", "--min-api", "26", "--lib"]).arg(&jar).arg("--output").arg(&out).args(compiled));
}

fn run(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(status.success(), "{cmd:?}: {status}");
}

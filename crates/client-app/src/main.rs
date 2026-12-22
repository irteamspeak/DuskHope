#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> eframe::Result {
    duskhope_app::run(duskhope_app::desktop_options())
}

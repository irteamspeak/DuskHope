//! The icon in the system tray, with a small menu. It is what is left of the app while its window is
//! hidden.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use eframe::egui;

use crate::i18n::tr;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Click {
    Open,
    Mute,
    Quit,
}

/// What the icon has to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub tip: String,
    open: &'static str,
    mute: &'static str,
    quit: &'static str,
    /// `None` outside a call.
    pub muted: Option<bool>,
}

impl Look {
    pub fn new(tip: String, muted: Option<bool>) -> Self {
        Self { tip, muted, open: tr("Open DuskHope"), mute: tr("Mute"), quit: tr("Quit") }
    }
}

static CLICKS: Mutex<Vec<Click>> = Mutex::new(Vec::new());

/// Since they were last taken.
pub fn clicks() -> Vec<Click> {
    std::mem::take(&mut CLICKS.lock().unwrap())
}

fn clicked(ctx: &egui::Context, click: Click) {
    CLICKS.lock().unwrap().push(click);
    ctx.request_repaint();
}

pub struct Tray {
    there: Arc<AtomicBool>,
    look: Look,
    icon: system::Icon,
}

impl Tray {
    pub fn new(ctx: &egui::Context, look: Look) -> Self {
        let there = Arc::new(AtomicBool::new(false));
        Self { icon: system::Icon::new(ctx.clone(), look.clone(), there.clone()), there, look }
    }

    pub fn show(&mut self, look: Look) {
        if self.look != look {
            self.icon.show(look.clone());
            self.look = look;
        }
    }

    /// Whether the user can see it. Not every desktop has a tray.
    pub fn there(&self) -> bool {
        self.there.load(Ordering::Relaxed)
    }
}

/// The app's icon as red, green, blue, alpha, and its size.
fn picture() -> (Vec<u8>, u32) {
    const SIZE: u32 = 64;
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png")).unwrap_or_default();
    (icon.resize_exact(SIZE, SIZE, image::imageops::FilterType::Lanczos3).into_rgba8().into_raw(), SIZE)
}

#[cfg(target_os = "linux")]
mod system {
    use std::sync::mpsc::{channel, Sender};

    use ksni::{blocking::TrayMethods, menu::*, MenuItem, ToolTip};

    use super::*;

    /// Lives on its own thread, because the desktop may take its time to answer.
    pub struct Icon(Sender<Look>);

    struct Item {
        ctx: egui::Context,
        look: Look,
        there: Arc<AtomicBool>,
        icon: ksni::Icon,
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "duskhope".into()
        }
        fn title(&self) -> String {
            "DuskHope".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![self.icon.clone()]
        }
        fn tool_tip(&self) -> ToolTip {
            ToolTip { title: self.look.tip.clone(), ..Default::default() }
        }
        fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
            clicked(&self.ctx, Click::Open);
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |label: &str, click| -> MenuItem<Self> {
                StandardItem { label: label.into(), activate: Box::new(move |t: &mut Self, _| clicked(&t.ctx, click)), ..Default::default() }.into()
            };
            let mut menu = vec![item(self.look.open, Click::Open)];
            if let Some(checked) = self.look.muted {
                let activate = Box::new(|t: &mut Self, _| clicked(&t.ctx, Click::Mute));
                menu.push(CheckmarkItem { label: self.look.mute.into(), checked, activate, ..Default::default() }.into());
            }
            menu.extend([MenuItem::Separator, item(self.look.quit, Click::Quit)]);
            menu
        }
        fn tray_available(&self) {
            self.there.store(true, Ordering::Relaxed);
            self.ctx.request_repaint();
        }
        fn tray_unavailable(&self, _: ksni::Error) -> bool {
            self.there.store(false, Ordering::Relaxed);
            self.ctx.request_repaint();
            true // the desktop may be restarting its panel
        }
    }

    impl Icon {
        pub fn new(ctx: egui::Context, look: Look, there: Arc<AtomicBool>) -> Self {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let (mut data, size) = picture();
                data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.rotate_right(1)); // alpha comes first
                let icon = ksni::Icon { width: size as i32, height: size as i32, data };
                let item = Item { ctx: ctx.clone(), look, there: there.clone(), icon };
                there.store(true, Ordering::Relaxed);
                // The app may be started before the desktop's panel.
                match item.assume_sni_available(true).spawn() {
                    Ok(handle) => {
                        ctx.request_repaint();
                        for look in rx {
                            handle.update(|t: &mut Item| t.look = look);
                        }
                        handle.shutdown().wait();
                    }
                    Err(e) => {
                        tracing::info!("no tray icon: {e}");
                        there.store(false, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                }
            });
            Self(tx)
        }

        pub fn show(&self, look: Look) {
            let _ = self.0.send(look);
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod system {
    use tray_icon::{
        menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
        MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use super::*;

    /// Belongs to the thread of the window.
    pub struct Icon(Option<TrayIcon>);

    fn menu(look: &Look) -> tray_icon::menu::Result<Menu> {
        let menu = Menu::new();
        menu.append(&MenuItem::with_id("open", look.open, true, None))?;
        if let Some(muted) = look.muted {
            menu.append(&CheckMenuItem::with_id("mute", look.mute, true, muted, None))?;
        }
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&MenuItem::with_id("quit", look.quit, true, None))?;
        Ok(menu)
    }

    impl Icon {
        pub fn new(ctx: egui::Context, look: Look, there: Arc<AtomicBool>) -> Self {
            let c = ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| match e.id.as_ref() {
                "open" => clicked(&c, Click::Open),
                "mute" => clicked(&c, Click::Mute),
                "quit" => clicked(&c, Click::Quit),
                _ => {}
            })));
            TrayIconEvent::set_event_handler(Some(move |e| {
                // On a Mac the left button opens the menu too.
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                    if cfg!(windows) {
                        clicked(&ctx, Click::Open);
                    }
                }
            }));
            let build = || -> Result<TrayIcon, Box<dyn std::error::Error>> {
                let (data, size) = picture();
                let builder = TrayIconBuilder::new().with_icon(tray_icon::Icon::from_rgba(data, size, size)?);
                Ok(builder.with_tooltip(&look.tip).with_menu(Box::new(menu(&look)?)).with_menu_on_left_click(cfg!(target_os = "macos")).build()?)
            };
            let icon = build().map_err(|e| tracing::warn!("no tray icon: {e}")).ok();
            there.store(icon.is_some(), Ordering::Relaxed);
            Self(icon)
        }

        pub fn show(&self, look: Look) {
            let Some(icon) = &self.0 else { return };
            let _ = icon.set_tooltip(Some(&look.tip));
            if let Ok(menu) = menu(&look) {
                icon.set_menu(Some(Box::new(menu)));
            }
        }
    }
}

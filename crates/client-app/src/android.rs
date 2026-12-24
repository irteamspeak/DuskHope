//! Android entry point (NativeActivity), and what the UI needs from the system there: the on-screen
//! keyboard, the clipboard, the free part of the screen and the back button.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use eframe::egui::{self, epaint::MarginF32, Event, ImeEvent, Key, OutputCommand};
use jni::{
    objects::{GlobalRef, JByteBuffer, JClass, JObject, JString, JValue},
    sys::jint,
    JNIEnv, JavaVM, NativeMethod,
};
use winit::platform::android::activity::AndroidApp;

static APP: Mutex<Option<AndroidApp>> = Mutex::new(None);
static UI: Mutex<Option<egui::Context>> = Mutex::new(None);
/// The TextInput view (android/java), once the main thread has made it.
static VIEW: Mutex<Option<GlobalRef>> = Mutex::new(None);
/// What the keyboard typed since the last frame.
static TYPED: Mutex<Vec<Event>> = Mutex::new(Vec::new());
/// The text field the keyboard is open for.
static FIELD: Mutex<Option<egui::Id>> = Mutex::new(None);
static AWAKE: AtomicBool = AtomicBool::new(false);

#[no_mangle]
fn android_main(app: AndroidApp) {
    if let Some(dir) = app.internal_data_path() {
        std::env::set_var("DUSKHOPE_CONFIG_DIR", dir);
    }
    *APP.lock().unwrap() = Some(app.clone());
    on_main_thread(|env, activity| {
        request_mic(env, activity)?;
        let view = load_text_input(env, activity)?;
        *VIEW.lock().unwrap() = Some(view);
        Ok(())
    });
    let opts = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    if let Err(e) = crate::run(opts) {
        tracing::error!("ui exited: {e}");
    }
    // Android would keep the process for the next launch, but an event loop can't start twice in one.
    std::process::exit(0);
}

/// Run `job` on Java's main thread, where views live. It gets the activity.
fn on_main_thread(job: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()> + Send + 'static) {
    let Some(app) = APP.lock().unwrap().clone() else { return };
    let inner = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        let run = || -> jni::errors::Result<()> {
            let vm = unsafe { JavaVM::from_raw(inner.vm_as_ptr().cast())? };
            let mut env = vm.attach_current_thread()?;
            let activity = unsafe { JObject::from_raw(inner.activity_as_ptr().cast()) };
            let r = env.with_local_frame(16, |env| job(env, &activity));
            if env.exception_check()? {
                env.exception_describe()?;
                env.exception_clear()?;
            }
            r
        };
        if let Err(e) = run() {
            tracing::warn!("call into Android failed: {e}");
        }
    }));
}

fn with_view(job: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()> + Send + 'static) {
    on_main_thread(|env, _| {
        let view = VIEW.lock().unwrap().clone();
        view.map_or(Ok(()), |v| job(env, v.as_obj()))
    });
}

fn request_mic(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<()> {
    let permission = env.new_string("android.permission.RECORD_AUDIO")?;
    let list = env.new_object_array(1, "java/lang/String", &permission)?;
    env.call_method(activity, "requestPermissions", "([Ljava/lang/String;I)V", &[(&list).into(), 1.into()])?;
    Ok(())
}

/// The APK has no Java code of its own, so the class comes from memory.
fn load_text_input(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<GlobalRef> {
    static DEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/classes.dex"));
    // Java only reads from the buffer.
    let dex: JByteBuffer = unsafe { env.new_direct_byte_buffer(DEX.as_ptr().cast_mut(), DEX.len())? };
    let parent = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let loader = env.new_object(
        "dalvik/system/InMemoryDexClassLoader",
        "(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V",
        &[(&dex).into(), (&parent).into()],
    )?;
    let name = env.new_string("app.duskhope.client.TextInput")?;
    let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[(&name).into()])?.l()?;
    let class = JClass::from(class);
    let on_input = NativeMethod { name: "onInput".into(), sig: "(ILjava/lang/String;II)V".into(), fn_ptr: on_input as *mut _ };
    env.register_native_methods(&class, &[on_input])?;
    let view = env.new_object(&class, "(Landroid/app/Activity;)V", &[activity.into()])?;
    env.new_global_ref(view)
}

/// Called by TextInput on the main thread.
extern "system" fn on_input(mut env: JNIEnv, _: JClass, kind: jint, text: JString, before: jint, after: jint) {
    let text: String = env.get_string(&text).map(Into::into).unwrap_or_default();
    let key = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
    let mut typed = TYPED.lock().unwrap();
    match kind {
        0 => typed.push(Event::Ime(ImeEvent::Commit(text))),
        1 => typed.push(Event::Ime(ImeEvent::Preedit { text, active_range_chars: None })),
        2 => typed.push(Event::Ime(ImeEvent::DeleteSurrounding { before_chars: before.max(0) as usize, after_chars: after.max(0) as usize })),
        3 => typed.extend([key(true), key(false)]),
        // The layout changed, so the free part of the screen may have too.
        _ => {}
    }
    drop(typed);
    if let Some(ctx) = &*UI.lock().unwrap() {
        ctx.request_repaint();
    }
}

pub fn attach(ctx: &egui::Context) {
    *UI.lock().unwrap() = Some(ctx.clone());
}

/// Before a frame: add what was typed, and keep clear of the system bars and the keyboard.
pub fn input(ctx: &egui::Context, raw: &mut egui::RawInput) {
    raw.events.append(&mut TYPED.lock().unwrap());
    // Back closes an open menu, like Escape.
    if egui::Popup::is_any_open(ctx) {
        for e in &mut raw.events {
            if let Event::Key { key: key @ Key::BrowserBack, .. } = e {
                *key = Key::Escape;
            }
        }
    }
    let Some(app) = APP.lock().unwrap().clone() else { return };
    let Some(window) = app.native_window() else { return };
    let free = app.content_rect();
    if free.right <= free.left || free.bottom <= free.top {
        return; // not known yet
    }
    let scale = raw.viewport().native_pixels_per_point.unwrap_or(1.0) * ctx.zoom_factor();
    let gap = |px: i32| px.max(0) as f32 / scale;
    raw.safe_area_insets = Some(egui::SafeAreaInsets(MarginF32 {
        left: gap(free.left),
        top: gap(free.top),
        right: gap(window.width() - free.right),
        bottom: gap(window.height() - free.bottom),
    }));
}

/// After a frame: open or close the keyboard, and copy text.
pub fn output(ctx: &egui::Context, out: &mut egui::FullOutput) {
    for c in &out.platform_output.commands {
        if let OutputCommand::CopyText(text) = c {
            let text = text.clone();
            with_view(move |env, view| {
                let text = env.new_string(text)?;
                env.call_method(view, "copy", "(Ljava/lang/String;)V", &[(&text).into()])?;
                Ok(())
            });
        }
    }
    // Taken, so that winit does not open the keyboard for its own view, which can't take text.
    let ime = out.platform_output.ime.take();
    let field = ime.as_ref().and_then(|_| ctx.memory(|m| m.focused()));
    let mut last = FIELD.lock().unwrap();
    let changed = *last != field;
    *last = field;
    match (ime, field) {
        (Some(ime), Some(_)) => {
            let password = ime.purpose == egui::IMEPurpose::Password;
            let restart = changed || ime.should_interrupt_composition;
            // Tapping the field again brings back a keyboard that was closed.
            if restart || ctx.input(|i| i.pointer.any_click()) {
                with_view(move |env, view| {
                    env.call_method(view, "show", "(ZZ)V", &[JValue::Bool(password.into()), JValue::Bool(restart.into())])?;
                    Ok(())
                });
            }
        }
        _ if changed => with_view(|env, view| env.call_method(view, "hide", "()V", &[]).map(drop)),
        _ => {}
    }
}

/// Keep the screen on during a call: Android cuts off the microphone of apps that are not in use.
pub fn keep_awake(on: bool) {
    if AWAKE.swap(on, Ordering::Relaxed) != on {
        // Not AndroidApp::set_window_flags: it waits for a lock that is held while a frame runs.
        with_view(move |env, view| env.call_method(view, "setKeepScreenOn", "(Z)V", &[on.into()]).map(drop));
    }
}

/// Back on the first screen: leave the app running, like the home button.
pub fn to_background() {
    on_main_thread(|env, activity| env.call_method(activity, "moveTaskToBack", "(Z)Z", &[true.into()]).map(drop));
}

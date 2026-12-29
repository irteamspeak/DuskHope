//! Android entry point (NativeActivity), and what the UI needs from the system there: the on-screen
//! keyboard, the clipboard, the free part of the screen, the back button, and going on with a call (and
//! notifying of news) while another app is in front.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{sync_channel, SyncSender},
    Mutex,
};

use eframe::egui::{self, epaint::MarginF32, Event, ImeEvent, Key, OutputCommand};
use jni::{
    objects::{GlobalRef, JByteBuffer, JClass, JObject, JObjectArray, JString, JValue},
    sys::{jboolean, jint},
    JNIEnv, JavaVM, NativeMethod,
};
use winit::platform::android::activity::AndroidApp;

use duskhope_client_core::phone;

use crate::notify::{Kind, Note};

static APP: Mutex<Option<AndroidApp>> = Mutex::new(None);
static UI: Mutex<Option<egui::Context>> = Mutex::new(None);
/// The TextInput view (android/java), once the main thread has made it.
static VIEW: Mutex<Option<GlobalRef>> = Mutex::new(None);
/// What the keyboard typed since the last frame.
static TYPED: Mutex<Vec<Event>> = Mutex::new(Vec::new());
/// The text field the keyboard is open for.
static FIELD: Mutex<Option<egui::Id>> = Mutex::new(None);
/// The CallService class (android/java).
static CALLS: Mutex<Option<GlobalRef>> = Mutex::new(None);
/// The server CallService was last started for.
static IN_CALL: Mutex<Option<String>> = Mutex::new(None);
/// The Screen class (android/java).
static SCREEN: Mutex<Option<GlobalRef>> = Mutex::new(None);
static VISIBLE: AtomicBool = AtomicBool::new(true);
/// Wakes the thread that stands in for the UI while that is stopped.
static BACKGROUND: Mutex<Option<SyncSender<()>>> = Mutex::new(None);

#[no_mangle]
fn android_main(app: AndroidApp) {
    if let Some(dir) = app.internal_data_path() {
        std::env::set_var("DUSKHOPE_CONFIG_DIR", dir);
    }
    *APP.lock().unwrap() = Some(app.clone());
    on_main_thread(|env, activity| {
        request_permissions(env, activity)?;
        let calls = load_class(env, activity, "app.duskhope.client.CallService")?;
        *CALLS.lock().unwrap() = Some(env.new_global_ref(calls)?);
        let screen = load_class(env, activity, "app.duskhope.client.Screen")?;
        env.register_native_methods(
            &screen,
            &[
                NativeMethod { name: "onAnswer".into(), sig: "(Z)V".into(), fn_ptr: on_answer as *mut _ },
                NativeMethod { name: "onPicture".into(), sig: "(Ljava/nio/ByteBuffer;III)V".into(), fn_ptr: on_picture as *mut _ },
                NativeMethod { name: "onOver".into(), sig: "()V".into(), fn_ptr: on_over as *mut _ },
            ],
        )?;
        *SCREEN.lock().unwrap() = Some(env.new_global_ref(screen)?);
        phone::attach(Screen);
        let files = load_class(env, activity, "app.duskhope.client.Files")?;
        let on_chosen = NativeMethod { name: "onChosen".into(), sig: "([Ljava/lang/String;)V".into(), fn_ptr: on_chosen as *mut _ };
        env.register_native_methods(&files, &[on_chosen])?;
        env.call_static_method(&files, "clean", "(Landroid/app/Activity;)V", &[activity.into()])?;
        let links = load_class(env, activity, "app.duskhope.client.LinkActivity")?;
        let on_link = NativeMethod { name: "onLink".into(), sig: "(Ljava/lang/String;)V".into(), fn_ptr: on_link as *mut _ };
        env.register_native_methods(&links, &[on_link])?;
        let link = env.call_static_method(&links, "take", "()Ljava/lang/String;", &[])?.l()?;
        if let Some(link) = optional(env, link)? {
            crate::invite::opened(&link);
        }
        let view = make_text_input(env, activity)?;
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

/// Run `job` on this thread. Those that take a while must not run on the UI's.
fn here<T>(job: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Result<T, String> {
    let app = APP.lock().unwrap().clone().ok_or("no app")?;
    let run = || -> jni::errors::Result<T> {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast())? };
        let mut env = vm.attach_current_thread()?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let r = env.with_local_frame(16, |env| job(env, &activity));
        if env.exception_check()? {
            env.exception_describe()?;
            env.exception_clear()?;
        }
        r
    };
    run().map_err(|e| e.to_string())
}

fn optional(env: &mut JNIEnv, text: JObject) -> jni::errors::Result<Option<String>> {
    if text.is_null() {
        return Ok(None);
    }
    Ok(Some(env.get_string(&text.into())?.into()))
}

pub fn load_password(id: &str) -> Result<Option<String>, String> {
    here(|env, activity| {
        let class = load_class(env, activity, "app.duskhope.client.Secrets")?;
        let id = env.new_string(id)?;
        let sig = "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;";
        let password = env.call_static_method(&class, "load", sig, &[activity.into(), (&id).into()])?.l()?;
        optional(env, password)
    })
}

/// An empty password removes it.
pub fn save_password(id: &str, password: &str) -> Result<(), String> {
    let problem = here(|env, activity| {
        let class = load_class(env, activity, "app.duskhope.client.Secrets")?;
        let (id, password) = (env.new_string(id)?, env.new_string(password)?);
        let sig = "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
        let problem = env.call_static_method(&class, "save", sig, &[activity.into(), (&id).into(), (&password).into()])?.l()?;
        optional(env, problem)
    })?;
    problem.map_or(Ok(()), Err)
}

/// Like "fa".
pub fn system_language() -> String {
    let language = here(|env, _| {
        let locale = env.call_static_method("java/util/Locale", "getDefault", "()Ljava/util/Locale;", &[])?.l()?;
        let language = env.call_method(&locale, "getLanguage", "()Ljava/lang/String;", &[])?.l()?;
        optional(env, language)
    });
    language.ok().flatten().unwrap_or_default()
}

/// Whether Google Play installed the app, and not somebody with the APK from our page.
pub fn from_play() -> bool {
    let installer = here(|env, activity| {
        let packages = env.call_method(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
        let ours = env.call_method(activity, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
        // The newer call for this is not there before Android 11.
        let installer = env.call_method(&packages, "getInstallerPackageName", "(Ljava/lang/String;)Ljava/lang/String;", &[(&ours).into()])?.l()?;
        optional(env, installer)
    });
    installer.ok().flatten().as_deref() == Some("com.android.vending")
}

/// The language of the few texts that Java shows.
pub fn use_persian(on: bool) {
    on_main_thread(move |env, activity| {
        let class = load_class(env, activity, "app.duskhope.client.Texts")?;
        env.call_static_method(&class, "usePersian", "(Z)V", &[on.into()]).map(drop)
    });
}

/// The answer comes to [`crate::files::answered`].
pub fn open_files(sounds: bool) {
    on_main_thread(move |env, activity| {
        let class = load_class(env, activity, "app.duskhope.client.Files")?;
        env.call_static_method(&class, "open", "(Landroid/app/Activity;Z)V", &[activity.into(), sounds.into()]).map(drop)
    });
}

/// The answer comes to [`crate::files::answered`].
pub fn create_file(name: String) {
    on_main_thread(move |env, activity| {
        let class = load_class(env, activity, "app.duskhope.client.Files")?;
        let name = env.new_string(name)?;
        env.call_static_method(&class, "create", "(Landroid/app/Activity;Ljava/lang/String;)V", &[activity.into(), (&name).into()]).map(drop)
    });
}

/// Move a finished download to where the user wants it.
pub fn export_file(copy: std::path::PathBuf, to: String) {
    std::thread::spawn(move || {
        let moved = here(|env, activity| {
            let class = load_class(env, activity, "app.duskhope.client.Files")?;
            let (copy, to) = (env.new_string(copy.to_string_lossy())?, env.new_string(to)?);
            let sig = "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V";
            env.call_static_method(&class, "export", sig, &[activity.into(), (&copy).into(), (&to).into()]).map(drop)
        });
        if let Err(e) = moved {
            tracing::warn!("download not saved: {e}");
        }
    });
}

/// Called by LinkActivity.
extern "system" fn on_link(mut env: JNIEnv, _: JClass, link: JString) {
    if let Ok(Some(link)) = optional(&mut env, link.into()) {
        crate::invite::opened(&link);
    }
    if let Some(ctx) = &*UI.lock().unwrap() {
        ctx.request_repaint();
    }
}

/// Called by Files.
extern "system" fn on_chosen(mut env: JNIEnv, _: JClass, what: JObjectArray) {
    let mut chosen = Vec::new();
    for i in 0..env.get_array_length(&what).unwrap_or(0) {
        if let Ok(Some(text)) = env.get_object_array_element(&what, i).and_then(|t| optional(&mut env, t)) {
            chosen.push(text);
        }
    }
    crate::files::answered(chosen);
    if let Some(ctx) = &*UI.lock().unwrap() {
        ctx.request_repaint();
    }
}

/// The screen of this phone, for others to see.
struct Screen;

impl Screen {
    fn call<T>(what: &str, job: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>) -> Option<T> {
        let class = SCREEN.lock().unwrap().clone()?;
        here(|env, _| job(env, <&JClass>::from(class.as_obj()))).inspect_err(|e| tracing::warn!("screen, {what}: {e}")).ok()
    }
}

impl phone::Phone for Screen {
    fn ask(&self) {
        on_main_thread(|env, activity| {
            let Some(class) = SCREEN.lock().unwrap().clone() else { return Ok(()) };
            let asked = env.call_static_method(<&JClass>::from(class.as_obj()), "ask", "(Landroid/app/Activity;)V", &[activity.into()]);
            if asked.is_err() {
                phone::answered(false);
            }
            asked.map(drop)
        });
    }

    fn show(&self, on: bool) {
        Self::call("show", |env, class| env.call_static_method(class, "show", "(Z)V", &[on.into()]).map(drop));
    }

    fn take(&self) -> bool {
        Self::call("take", |env, class| env.call_static_method(class, "take", "()Z", &[])?.z()).unwrap_or(false)
    }

    fn stop(&self) {
        Self::call("stop", |env, class| env.call_static_method(class, "stop", "()V", &[]).map(drop));
    }
}

/// These three are called by Screen.
extern "system" fn on_answer(_: JNIEnv, _: JClass, yes: jboolean) {
    phone::answered(yes != 0);
}

extern "system" fn on_picture(env: JNIEnv, _: JClass, pixels: JByteBuffer, width: jint, height: jint, row: jint) {
    let (Ok(data), Ok(len)) = (env.get_direct_buffer_address(&pixels), env.get_direct_buffer_capacity(&pixels)) else { return };
    // SAFETY: Java keeps the picture until we return.
    let data = unsafe { std::slice::from_raw_parts(data, len) };
    phone::picture(width.max(0) as usize, height.max(0) as usize, row.max(0) as usize, data);
}

extern "system" fn on_over(_: JNIEnv, _: JClass) {
    phone::over();
}

fn with_view(job: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()> + Send + 'static) {
    on_main_thread(|env, _| {
        let view = VIEW.lock().unwrap().clone();
        view.map_or(Ok(()), |v| job(env, v.as_obj()))
    });
}

fn with_calls(job: impl FnOnce(&mut JNIEnv, &JClass, &JObject) -> jni::errors::Result<()> + Send + 'static) {
    on_main_thread(|env, activity| {
        let Some(class) = CALLS.lock().unwrap().clone() else { return Ok(()) };
        job(env, <&JClass>::from(class.as_obj()), activity)
    });
}

fn request_permissions(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<()> {
    let mic = env.new_string("android.permission.RECORD_AUDIO")?;
    let notify = env.new_string("android.permission.POST_NOTIFICATIONS")?;
    let list = env.new_object_array(2, "java/lang/String", &mic)?;
    env.set_object_array_element(&list, 1, &notify)?;
    env.call_method(activity, "requestPermissions", "([Ljava/lang/String;I)V", &[(&list).into(), 1.into()])?;
    Ok(())
}

/// `JNIEnv::find_class` only knows Android's own classes here.
fn load_class<'a>(env: &mut JNIEnv<'a>, activity: &JObject, name: &str) -> jni::errors::Result<JClass<'a>> {
    let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string(name)?;
    Ok(env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[(&name).into()])?.l()?.into())
}

fn make_text_input(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<GlobalRef> {
    let class = load_class(env, activity, "app.duskhope.client.TextInput")?;
    let on_input = NativeMethod { name: "onInput".into(), sig: "(ILjava/lang/String;II)V".into(), fn_ptr: on_input as *mut _ };
    let on_visible = NativeMethod { name: "onVisible".into(), sig: "(Z)V".into(), fn_ptr: on_visible as *mut _ };
    env.register_native_methods(&class, &[on_input, on_visible])?;
    let view = env.new_object(&class, "(Landroid/app/Activity;)V", &[activity.into()])?;
    env.new_global_ref(view)
}

/// Called by TextInput on the main thread.
extern "system" fn on_visible(_: JNIEnv, _: JClass, visible: jboolean) {
    VISIBLE.store(visible != 0, Ordering::Relaxed);
    if visible == 0 {
        // For what came in since the last frame.
        return wake();
    }
    // Starting the service may have failed in the background: the next frame does it again.
    *IN_CALL.lock().unwrap() = None;
    with_calls(|env, calls, activity| {
        env.call_static_method(calls, "clear", "(Landroid/app/Activity;I)V", &[activity.into(), Kind::COUNT.into()])?;
        Ok(())
    });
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

/// `background` does the work of a frame while there are none: Android stops the UI when another app is
/// in front.
pub fn attach(ctx: &egui::Context, background: impl Fn() + Send + 'static) {
    *UI.lock().unwrap() = Some(ctx.clone());
    let (tx, rx) = sync_channel(1);
    *BACKGROUND.lock().unwrap() = Some(tx);
    std::thread::spawn(move || {
        for () in rx {
            if !visible() {
                background();
            }
        }
    });
}

pub fn visible() -> bool {
    VISIBLE.load(Ordering::Relaxed)
}

/// Something happened. Only matters while there are no frames.
pub fn wake() {
    if let Some(tx) = BACKGROUND.lock().unwrap().as_ref().filter(|_| !visible()) {
        let _ = tx.try_send(()); // full: it is about to run anyway
    }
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

/// Tell Android which server we are on a call with, if any, so that it lets the call go on in the
/// background.
pub fn in_call(server: Option<&str>) {
    let mut last = IN_CALL.lock().unwrap();
    if last.as_deref() == server {
        return;
    }
    *last = server.map(str::to_string);
    let server = last.clone();
    with_calls(move |env, calls, activity| {
        let server = server.map_or(Ok(JString::default()), |s| env.new_string(s))?;
        env.call_static_method(calls, "update", "(Landroid/app/Activity;Ljava/lang/String;)V", &[activity.into(), (&server).into()])?;
        Ok(())
    });
}

pub fn notify(note: Note) {
    with_calls(move |env, calls, activity| {
        let (title, text) = (env.new_string(note.title)?, env.new_string(note.text)?);
        let args = [activity.into(), (note.kind as i32).into(), (&title).into(), (&text).into()];
        env.call_static_method(calls, "notify", "(Landroid/app/Activity;ILjava/lang/String;Ljava/lang/String;)V", &args)?;
        Ok(())
    });
}

/// Back on the first screen: leave the app running, like the home button.
pub fn to_background() {
    on_main_thread(|env, activity| env.call_method(activity, "moveTaskToBack", "(Z)Z", &[true.into()]).map(drop));
}

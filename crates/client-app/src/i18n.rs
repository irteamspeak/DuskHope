//! The app's languages. Texts are written in English where they are used, wrapped in [`tr`] or [`trf`],
//! and looked up here. A test finds the ones that are missing.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

use serde::{Deserialize, Serialize};

use crate::bidi;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    English,
    Persian,
}

static PERSIAN: AtomicBool = AtomicBool::new(false);

impl Lang {
    /// The system's language, if we have it.
    pub fn of_system() -> Self {
        #[cfg(target_os = "android")]
        let system = crate::android::system_language();
        #[cfg(not(target_os = "android"))]
        let system = sys_locale::get_locale().unwrap_or_default();
        Self::named(&system)
    }

    fn named(locale: &str) -> Self {
        match locale.split(['-', '_', '.']).next() {
            Some("fa") => Self::Persian,
            _ => Self::English,
        }
    }

    pub fn now() -> Self {
        if PERSIAN.load(Ordering::Relaxed) { Self::Persian } else { Self::English }
    }

    /// Use it from now on.
    pub fn set(self) {
        PERSIAN.store(self == Self::Persian, Ordering::Relaxed);
        #[cfg(target_os = "android")]
        crate::android::use_persian(self == Self::Persian);
    }
}

/// Whether the screen runs from right to left.
pub fn rtl() -> bool {
    Lang::now() == Lang::Persian
}

/// The text in the user's language.
pub fn tr(text: &'static str) -> &'static str {
    match Lang::now() {
        Lang::English => text,
        Lang::Persian => persian(text).unwrap_or(text),
    }
}

/// The same, with every `{}` replaced by the next of `values`.
pub fn trf(text: &'static str, values: &[&str]) -> String {
    fill(tr(text), values, rtl())
}

fn fill(text: &str, values: &[&str], rtl: bool) -> String {
    let mut out = String::new();
    // Persian in an English sentence, or the other way around. A sentence has its direction also when it
    // starts with a name.
    let mixed = rtl || values.iter().any(|v| bidi::has_rtl(v));
    if mixed {
        out.push(if rtl { '\u{200F}' } else { '\u{200E}' });
    }
    let mut values = values.iter();
    for (i, piece) in text.split("{}").enumerate() {
        if i > 0 {
            let value = values.next().copied().unwrap_or_default();
            // A name keeps its own direction, whatever is around it.
            if mixed {
                out.push('\u{2068}');
                out.push_str(value);
                out.push('\u{2069}');
            } else {
                out.push_str(value);
            }
        }
        out.push_str(piece);
    }
    bidi::apart(&out).into_owned()
}

/// A problem reported by the engine or a server. Those come in English; what we don't know stays so.
pub fn problem(text: &str) -> String {
    match Lang::now() {
        Lang::English => text.to_string(),
        Lang::Persian => persian_problem(text).unwrap_or_else(|| text.to_string()),
    }
}

fn persian_problem(text: &str) -> Option<String> {
    if let Some((_, fa)) = PROBLEMS.iter().find(|(en, _)| *en == text) {
        return Some(fa.to_string());
    }
    // "what: why"
    let (what, why) = text.split_once(": ")?;
    let (_, fa) = PROBLEMS.iter().find(|(en, _)| *en == what)?;
    let why = persian_problem(why).unwrap_or_else(|| why.to_string());
    Some(fill(&format!("{fa}: {{}}"), &[&why], true))
}

fn persian(text: &str) -> Option<&'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| PERSIAN_TEXTS.iter().copied().collect()).get(text).copied()
}

/// What the engine, the server and the libraries under them say.
const PROBLEMS: &[(&str, &str)] = &[
    ("the queue is full", "صف پر است"),
    ("this server has no room for more lists", "این سرور برای پلی‌لیست بیشتر جا ندارد"),
    ("this can't be played: it needs a direct HTTPS link or a file that is shared here", "این پخش نمی‌شود: لینک مستقیم HTTPS یا فایلی که اینجا فرستاده شده لازم است"),
    ("they need an account for that", "برای این کار باید حساب داشته باشند"),
    ("this server has no music", "این سرور موسیقی ندارد"),
    ("the search did not answer, try again in a moment", "جستجو جواب نداد، کمی بعد دوباره امتحان کن"),
    ("this file can't be played", "این فایل پخش نمی‌شود"),
    ("this file is not there any more", "این فایل دیگر نیست"),
    ("this file is too large to be played", "این فایل برای پخش خیلی بزرگ است"),
    ("the song could not be downloaded", "آهنگ دانلود نشد"),
    ("server refused login", "سرور ورود را نپذیرفت"),
    ("wrong password", "رمز اشتباه است"),
    ("unauthorized", "سرور ما را نشناخت"),
    ("sharing is turned off on this server", "نشان دادن صفحه در این سرور خاموش است"),
    ("too many people are sharing in this channel", "افراد زیادی در این کانال صفحه‌شان را نشان می‌دهند"),
    ("this is not shared any more", "این دیگر نشان داده نمی‌شود"),
    ("too many people are watching", "افراد زیادی دارند تماشا می‌کنند"),
    ("this desktop does not let apps share the screen", "این میزکار به برنامه‌ها اجازهٔ نشان دادن صفحه را نمی‌دهد"),
    ("the screen can't be captured", "تصویر صفحه گرفته نشد"),
    ("the sound of the computer can't be shared", "صدای کامپیوتر پخش نشد"),
    ("this message is not there any more", "این پیام دیگر نیست"),
    ("this message has too many reactions", "این پیام واکنش‌های زیادی دارد"),
    ("everyone starts in the first channel, so it can't be inside another", "همه از کانال اول شروع می‌کنند، پس نمی‌تواند داخل کانال دیگری باشد"),
    ("a channel can't be in there", "کانال نمی‌تواند آنجا باشد"),
    ("the window was closed", "پنجره بسته شد"),
    ("the screen is not there any more", "این صفحه دیگر وصل نیست"),
    ("allow DuskHope to use the camera in the System Settings", "در تنظیمات سیستم به DuskHope اجازهٔ استفاده از دوربین بده"),
    ("the camera can't be used", "دوربین در دسترس نیست"),
    ("another app is using the camera", "برنامهٔ دیگری دارد از دوربین استفاده می‌کند"),
    ("the camera is not there any more", "دوربین دیگر وصل نیست"),
    ("allow DuskHope to record the screen in the System Settings, then start it again", "در تنظیمات سیستم به DuskHope اجازهٔ ضبط صفحه بده و دوباره بازش کن"),
    ("no direct connection to them is possible", "اتصال مستقیم به آن‌ها ممکن نیست"),
    ("they did not let you watch", "اجازهٔ تماشا ندادند"),
    ("they did not answer", "جواب ندادند"),
    ("it is shared in a format that DuskHope can't show", "با فرمتی نشان داده می‌شود که DuskHope نمی‌تواند نمایش دهد"),
    ("the picture is too large", "تصویر خیلی بزرگ است"),
    ("this is not a picture", "این فایل عکس نیست"),
    ("the picture could not be read", "عکس باز نشد"),
    ("the picture could not be saved", "عکس روی سرور ذخیره نشد"),
    ("this server has no room for more pictures", "این سرور برای عکس بیشتر جا ندارد"),
    ("this server takes no pictures", "این سرور عکس نمی‌پذیرد"),
    ("they are not here any more", "دیگر اینجا نیست"),
    ("the moderators have not looked at your other reports yet", "ناظرها هنوز گزارش‌های قبلی‌ات را ندیده‌اند"),
    ("say who it is about, and why", "بنویس دربارهٔ چه کسی است و چرا"),
    ("could not report them", "گزارش نشد"),
    ("the music bot reads no messages", "ربات موسیقی پیام نمی‌خواند"),
    ("they need a newer version of DuskHope for that", "برای این کار باید DuskHope را به‌روز کند"),
    ("you did nothing for a while, so you were moved here", "مدتی کاری نکردی، برای همین به اینجا منتقل شدی"),
    ("everyone starts in the first channel, so idle people can't be moved there", "همه از کانال اول شروع می‌کنند، پس افراد بی‌کار را نمی‌شود به آنجا برد"),
    ("too many wrong passwords, try again in a minute", "رمز اشتباه زیاد وارد شده، یک دقیقهٔ دیگر امتحان کن"),
    ("connection closed", "ارتباط بسته شد"),
    ("connection lost, reconnecting…", "ارتباط قطع شد، در حال وصل شدن دوباره…"),
    ("could not switch channel", "تغییر کانال انجام نشد"),
    ("message not sent", "پیام فرستاده نشد"),
    ("The server refused the key", "سرور کلید را نپذیرفت"),
    ("The key was not sent", "کلید فرستاده نشد"),
    ("the server did not answer", "سرور جواب نداد"),
    ("The server did not answer. Try again.", "سرور جواب نداد. دوباره امتحان کن."),
    ("Connection lost before the server answered. Try again.", "پیش از جواب سرور ارتباط قطع شد. دوباره امتحان کن."),
    ("microphone", "میکروفون"),
    ("speakers", "بلندگو"),
    ("no microphone found", "میکروفونی پیدا نشد"),
    ("no speakers found", "بلندگویی پیدا نشد"),
    ("cannot open file", "فایل باز نشد"),
    ("not a supported audio file", "این نوع فایل صوتی پشتیبانی نمی‌شود"),
    ("no audio in this file", "این فایل صدایی ندارد"),
    ("unknown audio codec", "نوع صدای این فایل شناخته نشد"),
    ("unsupported audio codec", "نوع صدای این فایل پشتیبانی نمی‌شود"),
    ("unsupported audio format", "نوع صدای این فایل پشتیبانی نمی‌شود"),
    ("damaged audio file", "فایل صوتی خراب است"),
    ("longer than 120 seconds", "از ۲ دقیقه بلندتر است"),
    ("this name belongs to an account", "این نام مال یک حساب است"),
    ("wrong account password", "رمز حساب اشتباه است"),
    ("you are banned from this server", "از این سرور بن شده‌ای"),
    ("you are banned from this server for a while", "فعلاً از این سرور بن شده‌ای"),
    ("you are not allowed to do that", "اجازهٔ این کار را نداری"),
    ("this channel is not open to you", "این کانال برای تو باز نیست"),
    ("this channel is not open to them", "این کانال برای او باز نیست"),
    ("a channel needs a name", "کانال باید نام داشته باشد"),
    ("a server needs a name", "سرور باید نام داشته باشد"),
    ("there is already a channel with this name", "کانالی با این نام هست"),
    ("everyone starts in the first channel, so it has to stay open", "همه از کانال اول شروع می‌کنند، پس باید باز بماند"),
    ("everyone starts in the first channel, so it has to stay", "همه از کانال اول شروع می‌کنند، پس باید بماند"),
    ("this server has no room for more channels", "این سرور برای کانال بیشتر جا ندارد"),
    ("this server takes no more accounts", "این سرور حساب جدید نمی‌پذیرد"),
    ("your account is gone", "حسابت دیگر نیست"),
    ("somebody else is here with the same name", "کس دیگری با همین نام اینجاست"),
    ("make an account first", "اول یک حساب بساز"),
    ("the password is too short or too long", "رمز خیلی کوتاه یا خیلی بلند است"),
    ("The server did not accept this key: it is wrong or has already been used.", "سرور این کلید را نپذیرفت: اشتباه است یا قبلاً استفاده شده."),
    ("could not add the channel", "کانال اضافه نشد"),
    ("could not change the channel", "کانال تغییر نکرد"),
    ("could not delete the channel", "کانال حذف نشد"),
    ("could not move them", "جابه‌جا نشد"),
    ("could not kick them", "بیرون نشد"),
    ("could not ban them", "بن نشد"),
    ("could not ask to speak", "درخواست صحبت فرستاده نشد"),
    ("could not take it back", "درخواست پس گرفته نشد"),
    ("could not change who may speak", "اجازهٔ صحبت تغییر نکرد"),
    ("could not change their role", "نقش او تغییر نکرد"),
    ("they are not connected", "او وصل نیست"),
    ("connection lost", "ارتباط قطع شد"),
    ("you are sending too fast", "خیلی تند می‌فرستی"),
    // Files
    ("connection lost", "ارتباط قطع شد"),
    ("the server's port for files can't be reached", "پورت فایل سرور در دسترس نیست"),
    ("you are not allowed to send files here", "اجازهٔ فرستادن فایل در اینجا را نداری"),
    ("you are not allowed to get files here", "اجازهٔ گرفتن فایل از اینجا را نداری"),
    ("you are not allowed to see the files here", "اجازهٔ دیدن فایل‌های اینجا را نداری"),
    ("the channel needs its password: enter it first", "این کانال رمز دارد، اول واردش شو"),
    ("the channel is gone", "این کانال دیگر نیست"),
    ("the file is no longer there", "این فایل دیگر روی سرور نیست"),
    ("no such file", "این فایل دیگر روی سرور نیست"),
    ("the file is on another server", "این فایل روی سرور دیگری است"),
    ("the server's limit for files is reached", "سهمیهٔ فایل سرور پر شده است"),
    ("the server has no room for this file", "سرور برای این فایل جا ندارد"),
    ("the server's file storage is full", "سرور برای این فایل جا ندارد"),
    ("the server does not take a file with this name", "سرور فایلی با این نام نمی‌پذیرد"),
    ("this server has no files", "این سرور فایل ندارد"),
    ("the file is too large", "فایل خیلی بزرگ است"),
    ("file size not allowed", "فایل برای این سرور خیلی بزرگ است"),
    ("the file is empty", "فایل خالی است"),
    ("a folder can't be sent, only files", "پوشه را نمی‌شود فرستاد، فقط فایل"),
    ("the file could not be read", "فایل خوانده نشد"),
    ("the file could not be saved there", "فایل در آنجا ذخیره نشد"),
    ("there is no space left on this device", "این دستگاه جای خالی ندارد"),
    ("the file is there, but the others were not told", "فایل فرستاده شد، ولی به بقیه خبر داده نشد"),
];

const PERSIAN_TEXTS: &[(&str, &str)] = &[
    // The player of our own servers
    ("Music", "موسیقی"),
    ("DJ", "DJ"),
    ("Controls the music bot", "ربات موسیقی را کنترل می‌کند"),
    ("Send the bot away, and clear the queue", "ربات را بیرون بفرست و صف را پاک کن"),
    ("Queue ({})", "صف ({})"),
    ("Add songs", "افزودن آهنگ"),
    ("Playlists", "پلی‌لیست‌ها"),
    ("Make me a DJ", "من را DJ کن"),
    ("Only DJs control the music. You choose them in the menu of a person or under “Members and bans”.", "فقط DJها موسیقی را کنترل می‌کنند. آن‌ها را از منوی هر نفر یا بخش «اعضا و بن‌ها» انتخاب کن."),
    ("Only DJs control the music. The volume above is yours alone.", "فقط DJها موسیقی را کنترل می‌کنند. بلندی صدای بالا فقط برای خودت است."),
    ("Nothing is playing", "چیزی پخش نمی‌شود"),
    ("Pick a song under “Add songs”, or bring the bot into your channel first.", "از «افزودن آهنگ» یکی را انتخاب کن، یا اول ربات را به کانالت بیاور."),
    ("The bot from the website is here", "ربات سایت اینجاست"),
    ("It was started on voiceteam.ir and is controlled there, or with chat commands if they were turned on for it. After an update of this server, this panel controls it too.", "از سایت voiceteam.ir روشن شده و از همان‌جا کنترل می‌شود، یا با دستورهای چت اگر برایش روشن شده باشد. بعد از به‌روزرسانی این سرور، این پنل هم آن را کنترل می‌کند."),
    ("Open “Account” and use the admin key from the server's page on voiceteam.ir. Then you can make yourself a DJ here, and search for songs.", "«حساب» را باز کن و کلید ادمین را از صفحهٔ سرور در voiceteam.ir وارد کن. بعد می‌توانی همین‌جا خودت را DJ کنی و آهنگ جستجو کنی."),
    ("A DJ can bring the music bot into a channel.", "یک DJ می‌تواند ربات موسیقی را به کانال بیاورد."),
    ("Bring the bot here", "ربات را بیاور اینجا"),
    ("“{}” was left out: {}", "«{}» پخش نشد: {}"),
    ("Waits for listeners in {}", "منتظر شنونده در {}"),
    ("Added by {}", "از طرف {}"),
    ("Shuffle", "پخش درهم"),
    ("Previous song", "آهنگ قبلی"),
    ("Play", "پخش"),
    ("Repeat the queue", "تکرار صف"),
    ("Repeat this song", "تکرار همین آهنگ"),
    ("Stop repeating", "بدون تکرار"),
    ("Hear the music again", "موسیقی را دوباره بشنو"),
    ("Silence the music for you", "موسیقی را برای خودت بی‌صدا کن"),
    ("How loud you hear the music. Only for you. Double-click for normal.", "بلندی موسیقی، فقط برای خودت. برای حالت عادی دوبار کلیک کن."),
    ("Nothing is waiting", "آهنگی در صف نیست"),
    ("Clear the queue", "پاک کردن صف"),
    ("Song from a link", "آهنگ از لینک"),
    ("Press Enter to add this link", "برای افزودن این لینک Enter بزن"),
    ("Press Enter to search", "برای جستجو Enter بزن"),
    ("Shared on this server", "فایل‌های این سرور"),
    ("Share an audio file in the chat, and it shows up here.", "یک فایل صوتی در چت بفرست تا اینجا دیده شود."),
    ("Save the queue as a playlist: its name", "ذخیرهٔ صف به شکل پلی‌لیست: نامش"),
    ("No playlists yet. Fill the queue, then save it here under a name.", "هنوز پلی‌لیستی نیست. صف را پر کن و اینجا با یک نام ذخیره کن."),
    ("Delete the playlist", "حذف پلی‌لیست"),
    ("Add it to the queue", "به صف اضافه کن"),
    ("{} songs", "{} آهنگ"),
    // The connect screen
    ("Hi", "سلام"),
    ("Hi {}", "سلام {}"),
    ("What's your name?", "اسمت چیست؟"),
    ("Change name", "تغییر نام"),
    ("Address or invite link", "آدرس یا لینک دعوت"),
    ("Edit {}", "ویرایش {}"),
    ("Servers you connect to will show up here.", "سرورهایی که به آن‌ها وصل می‌شوی اینجا می‌آیند."),
    ("Join a TeamSpeak or DuskHope server.", "به یک سرور TeamSpeak یا DuskHope وصل شو."),
    ("Server address", "آدرس سرور"),
    ("Add a server", "افزودن سرور"),
    ("Your name", "نام تو"),
    ("Server name", "نام سرور"),
    ("The server's own name", "نام خود سرور"),
    ("Continue", "ادامه"),
    ("How others see you", "نامی که دیگران می‌بینند"),
    ("Server password", "رمز سرور"),
    ("Leave empty if there is none", "اگر رمز ندارد خالی بگذار"),
    ("Optional", "اختیاری"),
    ("Fill this in", "این را پر کن"),
    ("Save this connection", "ذخیرهٔ این اتصال"),
    ("Connecting…", "در حال اتصال…"),
    ("Version {} is out. Download it", "نسخهٔ {} آمده است. دانلود کن"),
    ("Downloading version {}: {}%", "در حال دانلود نسخهٔ {}: {}٪"),
    ("Restart to get version {}", "برای نسخهٔ {} برنامه را از نو باز کن"),
    ("Installing version {}…", "در حال نصب نسخهٔ {}…"),
    ("Remove", "حذف"),
    ("Sure?", "مطمئنی؟"),
    ("Disconnected: {}", "ارتباط قطع شد: {}"),
    ("Saved passwords are unavailable: {}", "رمزهای ذخیره‌شده در دسترس نیستند: {}"),
    ("Password not saved: {}", "رمز ذخیره نشد: {}"),
    (
        "You are banned from this server. If you just reconnected several times, wait a few minutes.",
        "از این سرور بن شده‌ای. اگر همین حالا چند بار پشت سر هم وصل شدی، چند دقیقه صبر کن.",
    ),
    ("Too many connection attempts. Wait a few minutes, then try again.", "تلاش برای اتصال زیاد بود. چند دقیقه صبر کن و دوباره امتحان کن."),
    ("This server needs a password.", "این سرور رمز می‌خواهد."),
    ("Wrong server password.", "رمز سرور اشتباه است."),
    ("This server is full.", "این سرور پر است."),
    ("This nickname is already in use. Pick another one.", "این نام مستعار را کس دیگری دارد. یکی دیگر انتخاب کن."),
    ("You are already connected to this server too many times.", "اتصال‌های هم‌زمان تو به این سرور بیش از حد مجاز است."),
    ("The server did not accept this nickname. Use 3 to 30 characters.", "سرور این نام مستعار را نپذیرفت. باید ۳ تا ۳۰ حرف باشد."),
    ("The server did not answer. Check the address, or try again in a moment.", "سرور جواب نداد. آدرس را بررسی کن یا کمی بعد دوباره امتحان کن."),
    ("No server found at this address. Check it for typos.", "سروری با این آدرس پیدا نشد. ببین درست نوشته شده باشد."),
    ("Nothing is running at this address and port.", "روی این آدرس و پورت چیزی اجرا نمی‌شود."),
    // The channels
    ("Verified", "تأییدشده"),
    ("Certificate verified by a public CA", "گواهی سرور را یک مرجع عمومی تأیید کرده است"),
    ("Secure", "امن"),
    ("New server", "سرور تازه"),
    ("Connected with the TeamSpeak 3 protocol, encrypted", "اتصال رمزگذاری‌شده با پروتکل TeamSpeak 3"),
    ("Not verified", "تأییدنشده"),
    ("Connecting voice…", "در حال وصل کردن صدا…"),
    ("Close", "بستن"),
    ("How loud you hear them. Double-click for normal.", "صدای این نفر را چقدر بلند می‌شنوی. برای حالت عادی دوبار کلیک کن."),
    ("Private message", "پیام خصوصی"),
    ("Poke", "پوک"),
    ("Choose a picture", "انتخاب عکس"),
    ("Remove the picture", "حذف عکس"),
    ("Remove their picture", "حذف عکسش"),
    ("Make an account to have a picture.", "برای گذاشتن عکس، یک حساب بساز."),
    ("The picture was not changed: {}", "عکس عوض نشد: {}"),
    ("Poke {}", "پوک کردن {}"),
    // The drawn face
    ("Your avatar", "چهرهٔ تو"),
    ("Change your avatar", "تغییر چهره"),
    ("Surprise me", "شانسی"),
    ("Back to the plain face", "برگشت به چهرهٔ ساده"),
    ("Others see it on DuskHope servers once you save it. Older servers only show it if you have an account there.", "وقتی ذخیره‌اش کنی، بقیه آن را در سرورهای DuskHope می‌بینند. سرورهای قدیمی‌تر فقط اگر آنجا حساب داشته باشی نشانش می‌دهند."),
    ("This server is older. Make an account here, and the others see it too.", "این سرور قدیمی‌تر است. اینجا حساب بساز تا بقیه هم آن را ببینند."),
    ("Microphone and camera access", "دسترسی به میکروفون و دوربین"),
    ("Camera", "دوربین"),
    ("Checking…", "در حال بررسی…"),
    ("Allowed", "مجاز"),
    ("Blocked", "مسدود"),
    ("Not allowed yet", "هنوز اجازه داده نشده"),
    ("None found", "پیدا نشد"),
    ("Open settings", "باز کردن تنظیمات"),
    ("Check microphone", "بررسی میکروفون"),
    ("Check camera", "بررسی دوربین"),
    ("After you allow it, close DuskHope and open it again.", "بعد از اجازه دادن، DuskHope را ببند و دوباره باز کن."),
    ("Nobody hears you: your system blocks the microphone for DuskHope.", "کسی صدایت را نمی‌شنود: سیستم اجازهٔ میکروفون را به DuskHope نمی‌دهد."),
    ("Open the system settings", "باز کردن تنظیمات سیستم"),
    ("Avatar not saved yet", "چهره‌ات هنوز ذخیره نشده"),
    ("Save your new avatar?", "چهرهٔ جدیدت ذخیره شود؟"),
    ("Don't save", "ذخیره نکن"),
    ("That is all for one message.", "برای یک پیام همین‌قدر جا هست."),
    ("Pictures and files can only be shared in a channel.", "عکس و فایل را فقط در کانال می‌شود فرستاد."),
    ("The picture could not be pasted.", "عکس چسبانده نشد."),
    ("Don't send {}", "نفرستادن {}"),
    ("Others don't see it on TeamSpeak servers.", "در سرورهای TeamSpeak بقیه آن را نمی‌بینند."),
    ("This server is too old to show it to others.", "نسخهٔ این سرور قدیمی است و آن را به بقیه نشان نمی‌دهد."),
    ("You have another picture on this server, so it stays.", "در این سرور عکس دیگری داری و همان می‌ماند."),
    ("Use this one here too", "اینجا هم از این استفاده کن"),
    ("Body", "بدن"),
    ("Face", "صورت"),
    ("Head", "سر"),
    ("Scene", "حالت و زمینه"),
    ("Shape", "شکل"),
    ("Color", "رنگ"),
    ("Color {}", "رنگ {}"),
    ("Any color", "رنگ دلخواه"),
    ("Background color", "رنگ زمینه"),
    ("Pattern", "طرح"),
    ("Eyes", "چشم"),
    ("Mouth", "دهان"),
    ("On the head", "روی سر"),
    ("Its color", "رنگ آن"),
    ("Details", "جزئیات"),
    ("Pose", "حالت"),
    ("Soft", "نرم"),
    ("Round", "گرد"),
    ("Egg", "تخم‌مرغی"),
    ("Cloud", "ابری"),
    ("Furry", "پشمالو"),
    ("Boxy", "جعبه‌ای"),
    ("Flower", "گلی"),
    ("Plain", "بدون طرح"),
    ("Spots", "خال‌خالی"),
    ("Stripes", "راه‌راه"),
    ("Muzzle", "پوزه"),
    ("Eye patch of fur", "لکه دور چشم"),
    ("Mask", "نقاب"),
    ("Simple", "ساده"),
    ("Dots", "نقطه‌ای"),
    ("Big", "درشت"),
    ("Happy", "خندان"),
    ("Sleepy", "خواب‌آلود"),
    ("Wink", "چشمک"),
    ("One eye", "تک‌چشم"),
    ("Hearts", "قلبی"),
    ("Sparkling", "برقی"),
    ("Crosses", "ضربدری"),
    ("Looking aside", "زیرچشمی"),
    ("Grumpy", "اخمو"),
    ("Three eyes", "سه‌چشم"),
    ("Smile", "لبخند"),
    ("Straight", "بی‌حالت"),
    ("Open mouth", "باز"),
    ("Laughing", "قهقهه"),
    ("Grin", "دندان‌نما"),
    ("Cat", "گربه‌ای"),
    ("Surprised", "متعجب"),
    ("Tongue out", "زبان بیرون"),
    ("Smirk", "لبخند کج"),
    ("Fangs", "نیش‌دار"),
    ("Wavy", "موجی"),
    ("Sad", "ناراحت"),
    ("Nothing", "هیچ‌کدام"),
    ("Cat ears", "گوش گربه"),
    ("Bear ears", "گوش خرس"),
    ("Bunny ears", "گوش خرگوش"),
    ("Horns", "شاخ"),
    ("Antennae", "شاخک"),
    ("Sprout", "جوانه"),
    ("Tuft", "کاکل"),
    ("Halo", "هاله"),
    ("Crown", "تاج"),
    ("Party hat", "کلاه جشن"),
    ("Headset", "هدست"),
    ("Cap", "کلاه لبه‌دار"),
    ("Bow", "پاپیون"),
    ("Cheeks", "گونه"),
    ("Round glasses", "عینک گرد"),
    ("Sunglasses", "عینک آفتابی"),
    ("Moustache", "سبیل"),
    ("Freckles", "کک‌ومک"),
    ("Eyepatch", "چشم‌بند"),
    ("Plaster", "چسب زخم"),
    ("Upright", "صاف"),
    ("A little to the right", "کمی راست"),
    ("A little to the left", "کمی چپ"),
    ("Leaning right", "خم به راست"),
    ("Leaning left", "خم به چپ"),
    ("Peeking from the right", "سرک از راست"),
    ("Peeking from the left", "سرک از چپ"),
    // The servers on the first screen
    ("Online", "آنلاین"),
    ("Nobody there", "کسی نیست"),
    ("Not answering", "جواب نمی‌دهد"),
    ("It stays in your list. Its passwords go to your system's keychain.", "در فهرستت می‌ماند و رمزهایش در جای امن سیستم ذخیره می‌شوند."),
    // Blocking and reporting
    ("Block", "مسدود کردن"),
    ("Unblock", "برداشتن مسدودی"),
    ("You blocked them: you don't hear them, and don't see what they write.", "مسدودش کرده‌ای: نه صدایش را می‌شنوی و نه نوشته‌هایش را می‌بینی."),
    ("A message from somebody you blocked", "پیامی از کسی که مسدودش کرده‌ای"),
    ("Blocked people", "افراد مسدودشده"),
    ("You don't hear them, and don't see what they write.", "نه صدایشان را می‌شنوی و نه نوشته‌هایشان را می‌بینی."),
    ("Report", "گزارش دادن"),
    ("Report {}", "گزارش دادن {}"),
    ("The moderators of this server get this, with your name. They decide what to do.", "ناظرهای این سرور این گزارش را با نام تو می‌بینند و تصمیم می‌گیرند."),
    ("Those who run this server get this as a complaint, with your name.", "گردانندگان این سرور این گزارش را به شکل شکایت و با نام تو می‌بینند."),
    ("What they wrote is sent along.", "نوشته‌اش هم همراه گزارش فرستاده می‌شود."),
    ("What is wrong?", "مشکل چیست؟"),
    ("It was reported to those who look after this server.", "به گردانندگان این سرور گزارش شد."),
    ("It was not reported: {}", "گزارش نشد: {}"),
    ("Reports", "گزارش‌ها"),
    ("Open reports: {}. They are under Account, in “Members and bans”.", "گزارش‌های باز: {}. در بخش حساب، زیر «اعضا و بن‌ها» هستند."),
    ("Dealt with", "رسیدگی شد"),
    ("{}, by {}", "{}، توسط {}"),
    ("That is what the one who reported it says. The server does not have the message.", "این گفتهٔ گزارش‌دهنده است. خود سرور این پیام را ندارد."),
    ("Message (optional)", "پیام (اختیاری)"),
    ("this channel", "این کانال"),
    ("{} needs a password", "{} رمز می‌خواهد"),
    ("Channel password", "رمز کانال"),
    ("Join", "ورود"),
    ("Cancel", "انصراف"),
    ("That was not the right password.", "رمز درست نبود."),
    // Our own voice
    ("No microphone or speakers", "میکروفون و بلندگو در دسترس نیستند"),
    ("Microphone not available", "میکروفون در دسترس نیست"),
    ("Speakers not available", "بلندگو در دسترس نیست"),
    ("Hold to talk", "برای حرف زدن نگه دار"),
    ("Hold to talk, or hold the ` key", "برای حرف زدن این را نگه دار یا کلید ` را"),
    ("Deafened", "صدا بسته"),
    ("Speaking", "در حال صحبت"),
    ("Muted", "میکروفون بسته"),
    ("Mute", "بستن میکروفون"),
    ("Unmute", "باز کردن میکروفون"),
    ("Push to talk", "با دکمه"),
    ("Send my voice", "ارسال صدای من"),
    ("Voice", "با صدا"),
    ("Always", "همیشه"),
    (
        "Sends when you are louder than the marker. Drag it just above your background noise.",
        "وقتی صدایت از نشانگر بلندتر باشد فرستاده می‌شود. نشانگر را کمی بالاتر از صدای محیط بگذار.",
    ),
    (
        "Sends when you are louder than the background noise. The marker follows it by itself.",
        "وقتی صدایت از صدای محیط بلندتر باشد فرستاده می‌شود. نشانگر خودش با صدای محیط جابه‌جا می‌شود.",
    ),
    ("Set the marker automatically", "تنظیم خودکار نشانگر"),
    ("Sends only while you hold the ` key or the button.", "فقط وقتی کلید ` یا دکمه را نگه داری فرستاده می‌شود."),
    ("To talk while a game or another app is in front, choose a key for “Hold to talk” below.", "برای حرف زدن وقتی بازی یا برنامهٔ دیگری جلوست، پایین‌تر برای «برای حرف زدن نگه دار» یک کلید انتخاب کن."),
    ("Sends all the time.", "همیشه فرستاده می‌شود."),
    ("Reduce background noise", "کاهش صدای محیط"),
    ("Turn it off to send music through your microphone.", "برای فرستادن موسیقی از میکروفون، خاموشش کن."),
    ("Cancel echo", "حذف اکو"),
    ("Keeps what your speakers play out of your microphone.", "نمی‌گذارد صدای بلندگو به میکروفون برگردد."),
    ("Devices", "دستگاه‌ها"),
    ("System default", "پیش‌فرض سیستم"),
    ("Automatic", "خودکار"),
    ("Automatic ({})", "خودکار ({})"),
    ("System default ({})", "پیش‌فرض سیستم ({})"),
    ("Automatic does not use the microphone of your headphones if there is another one: they would sound like a telephone.", "حالت خودکار تا وقتی میکروفون دیگری هست از میکروفون هدفون استفاده نمی‌کند، چون صدای هدفون مثل تلفن می‌شود."),
    ("Not connected", "وصل نیست"),
    ("Microphone", "میکروفون"),
    ("Speakers", "بلندگو"),
    ("Looking for devices…", "در حال جستجوی دستگاه‌ها…"),
    ("Notifications", "اعلان‌ها"),
    ("New messages", "پیام‌های جدید"),
    ("Somebody joins my channel", "ورود کسی به کانال من"),
    ("Only while you are in another app.", "فقط وقتی در برنامهٔ دیگری هستی."),
    // The channels
    ("Find a channel or person", "پیدا کردن کانال یا فرد"),
    ("Clear search", "پاک کردن جستجو"),
    ("No channel or person matches “{}”", "هیچ کانال یا فردی با «{}» پیدا نشد"),
    ("{} online", "{} نفر آنلاین"),
    ("Empty", "خالی"),
    ("1 person", "یک نفر"),
    ("{} people", "{} نفر"),
    ("You are here, {}", "تو اینجایی، {}"),
    ("You", "خودت"),
    ("Nobody is talking", "کسی حرف نمی‌زند"),
    ("{} is talking", "{} حرف می‌زند"),
    ("{} are talking", "{} حرف می‌زنند"),
    ("{} more inside", "{} نفر دیگر داخلش"),
    ("Who is in {}, and more", "چه کسانی در {} هستند، و بیشتر"),
    ("Hide empty channels", "پنهان کردن کانال‌های خالی"),
    ("Show empty channels", "نشان دادن کانال‌های خالی"),
    ("More", "بیشتر"),
    ("Hear others again", "شنیدن دوبارهٔ بقیه"),
    ("Choose a microphone", "انتخاب میکروفون"),
    ("Choose speakers", "انتخاب بلندگو"),
    ("Stop hearing others", "نشنیدن بقیه"),
    ("Join {}", "ورود به {}"),
    ("Unlock {}", "ورود به {} با رمز"),
    ("No access", "بدون دسترسی"),
    ("Show the channels inside {}", "نشان دادن کانال‌های داخل {}"),
    ("Hide the channels inside {}", "پنهان کردن کانال‌های داخل {}"),
    ("Connected", "وصل"),
    ("Connected, {} ms", "وصل، {} میلی‌ثانیه"),
    ("Leave", "خروج"),
    ("Leave this server", "خروج از این سرور"),
    ("Chat", "گفتگو"),
    ("{} new", "{} پیام جدید"),
    // The chat
    ("No messages yet", "هنوز پیامی نیست"),
    ("Only the two of you can read what you write here.", "نوشته‌های اینجا را فقط شما دو نفر می‌بینید."),
    ("It's quiet in here", "اینجا ساکت است"),
    ("Say something, or send the first message.", "چیزی بگو یا اولین پیام را بفرست."),
    ("Channels", "کانال‌ها"),
    ("Private", "خصوصی"),
    ("Soundboard", "ساندبورد"),
    ("Music bot", "ربات موسیقی"),
    ("Files shared here", "فایل‌های این کانال"),
    ("No files yet", "هنوز فایلی نیست"),
    ("Saved {}", "{} ذخیره شد"),
    ("Download", "دانلود"),
    ("Dismiss", "بستن پیام"),
    ("{} failed: {}", "{} انجام نشد: {}"),
    ("Uploading {}", "در حال ارسال {}"),
    ("Downloading {}", "در حال دانلود {}"),
    ("Message {}", "پیام به {}"),
    ("They are no longer connected.", "دیگر وصل نیست."),
    ("This message is {}% too long. Shorten it, or send it in parts.", "این پیام {}% بلندتر از حد مجاز است. کوتاهش کن یا چند تکه بفرست."),
    ("Share a file in this channel", "فرستادن فایل در این کانال"),
    ("Send", "ارسال"),
    ("Copy message", "کپی پیام"),
    ("Connected again", "دوباره وصل شد"),
    ("{} connected", "{} وصل شد"),
    ("{} disconnected", "{} رفت"),
    ("{} joined the channel", "{} به کانال آمد"),
    ("{} poked you", "{} تو را پوک کرد"),
    ("{} poked you: {}", "{} تو را پوک کرد: {}"),
    ("Server: {}", "سرور: {}"),
    // Notifications of the system
    ("{} (+{} more)", "{} (و {} پیام دیگر)"),
    ("{} joined your channel", "{} به کانال تو آمد"),
    ("Disconnected from {}", "ارتباط با {} قطع شد"),
    ("Open DuskHope to connect again.", "برای اتصال دوباره DuskHope را باز کن."),
    // The admin key
    ("Admin key", "کلید ادمین"),
    ("Paste the key here", "کلید را اینجا بچسبان"),
    ("Waiting for the server…", "در انتظار جواب سرور…"),
    ("Use key", "استفاده از کلید"),
    ("Key accepted.", "کلید پذیرفته شد."),
    ("Is this your server? Paste its key, and you are its admin. You need no password for that.", "این سرور مال توست؟ کلیدش را بچسبان تا ادمینش شوی. برای این کار رمز لازم نیست."),
    ("This device keeps the password of your new account. Choose your own above to use it on others, too.", "رمز حساب جدیدت روی همین دستگاه ذخیره شد. برای استفاده روی دستگاه‌های دیگر، بالا رمز خودت را انتخاب کن."),
    ("This connection is not saved. Choose a password above, or you can't come back as admin.", "این اتصال ذخیره نشده است. بالا یک رمز انتخاب کن، وگرنه نمی‌توانی دوباره به‌عنوان ادمین برگردی."),
    ("Your groups: {}", "گروه‌های تو: {}"),
    ("Not saved on this device: the group is lost when you close DuskHope.", "روی این دستگاه ذخیره نشد: با بستن DuskHope گروه از دست می‌رود."),
    // The soundboard
    ("soundboard not saved: {}", "ساندبورد ذخیره نشد: {}"),
    ("Your screen", "صفحهٔ شما"),
    ("What you chose", "آنچه انتخاب کردید"),
    ("Your desktop asks you for the screen or window.", "میزکارتان صفحه یا پنجره را از شما می‌پرسد."),
    ("Choose…", "انتخاب…"),
    ("Your desktop may ask you about them, and lets you change them in its own settings.", "شاید میزکارتان دربارهٔ آن‌ها از شما بپرسد؛ در تنظیمات خودش هم می‌توانید عوضشان کنید."),
    ("DuskHope was not allowed to have these keys", "به DuskHope اجازهٔ استفاده از این کلیدها داده نشد"),
    ("This desktop does not let apps have such keys", "این میزکار چنین کلیدهایی به برنامه‌ها نمی‌دهد"),
    ("{} is used by another app or not available here", "{} را برنامهٔ دیگری گرفته یا اینجا در دسترس نیست"),
    ("Add sounds: MP3, WAV, OGG, FLAC, M4A or AAC, up to 2 minutes", "افزودن صدا: MP3، WAV، OGG، FLAC، M4A یا AAC، تا ۲ دقیقه"),
    ("My sounds", "صداهای من"),
    ("Add audio files, up to 2 minutes each", "فایل صوتی اضافه کن، هر کدام تا ۲ دقیقه"),
    ("Drop audio files here, or", "فایل‌های صوتی را اینجا رها کن، یا"),
    ("No sounds yet", "هنوز صدایی نیست"),
    ("Choose files", "انتخاب فایل"),
    ("Find a sound", "جستجوی صدا"),
    ("Drop to add to your soundboard", "رها کن تا به ساندبورد اضافه شود"),
    ("How loud everyone hears your sounds", "بقیه صداهایت را چقدر بلند می‌شنوند"),
    ("Off: only the others in the channel hear them", "خاموش: فقط بقیهٔ کانال می‌شنوند"),
    ("I hear them too", "خودم هم بشنوم"),
    ("Stop all", "توقف همه"),
    ("Nothing found", "چیزی پیدا نشد"),
    ("Sounds", "صداها"),
    ("Other sounds", "صداهای دیگر"),
    ("Favorites", "برگزیده‌ها"),
    ("Edit sound", "ویرایش صدا"),
    ("Back to the soundboard", "برگشت به ساندبورد"),
    ("Name", "نام"),
    ("Emoji", "ایموجی"),
    ("Volume", "بلندی صدا"),
    ("Part to play: {} s of {} s", "بخشی که پخش می‌شود: {} از {} ثانیه"),
    ("Stop", "توقف"),
    ("Preview", "پیش‌نمایش"),
    ("Only you hear this", "فقط خودت می‌شنوی"),
    ("Play all of it", "پخش کامل"),
    ("Hotkey, also works in games", "کلید میانبر، داخل بازی هم کار می‌کند"),
    ("Press the keys…", "کلیدها را بزن…"),
    ("Set a hotkey", "تعیین کلید میانبر"),
    ("Remove the hotkey", "حذف کلید میانبر"),
    ("Use a letter, a number or F1 to F24", "یک حرف انگلیسی، عدد یا F1 تا F24 بزن"),
    ("Add Ctrl, Alt or Cmd, or use an F key", "همراه Ctrl، Alt یا Cmd بزن، یا از کلیدهای F استفاده کن"),
    ("Done", "تمام"),
    ("Edit", "ویرایش"),
    ("Sound", "صدا"),
    ("{} s", "{} ثانیه"),
    ("Edit: name, emoji, volume, trim, hotkey", "ویرایش نام، ایموجی، بلندی، برش و کلید میانبر"),
    ("Remove from favorites", "حذف از برگزیده‌ها"),
    ("Add to favorites", "افزودن به برگزیده‌ها"),
    ("Preview, only you hear it", "پیش‌نمایش، فقط خودت می‌شنوی"),
    ("Loading…", "در حال باز شدن…"),
    ("Can't be played", "پخش نمی‌شود"),
    // Its VoiceTeam tab
    ("Can't reach voiceteam.ir", "سایت voiceteam.ir در دسترس نیست"),
    ("The site doesn't offer its sounds to the app yet", "سایت هنوز صداهایش را به برنامه نمی‌دهد"),
    ("Too many requests. Try again in a minute", "درخواست‌ها زیاد بود. یک دقیقهٔ دیگر امتحان کن"),
    ("No longer on the site. Refresh the list", "دیگر در سایت نیست. فهرست را تازه کن"),
    ("The download was damaged", "فایل دانلودشده خراب بود"),
    ("Couldn't save the download", "فایل دانلودشده ذخیره نشد"),
    ("The site couldn't answer", "سایت نتوانست جواب بدهد"),
    ("{}. Downloaded sounds still play.", "{}. صداهای دانلودشده پخش می‌شوند."),
    ("Get the latest list", "تازه کردن فهرست"),
    ("Not available", "در دسترس نیست"),
    ("Sounds from voiceteam.ir/soundboard", "صداهای voiceteam.ir/soundboard"),
    ("All", "همه"),
    ("Downloading…", "در حال دانلود…"),
    ("Failed, click to retry", "نشد، برای تکرار کلیک کن"),
    ("Downloaded", "دانلودشده"),
    ("Not downloaded", "دانلودنشده"),
    // The music bot
    ("voiceteam.ir can't be controlled from this app yet.", "سایت voiceteam.ir هنوز از این برنامه کنترل نمی‌شود."),
    ("The bot is not available for this server.", "ربات برای این سرور در دسترس نیست."),
    ("Too many requests. Wait a few seconds and try again.", "درخواست‌ها زیاد بود. چند ثانیه صبر کن و دوباره امتحان کن."),
    (
        "This link can't be played. Use a direct HTTPS link to an audio file.",
        "این لینک قابل پخش نیست. لینک مستقیم HTTPS یک فایل صوتی را بده.",
    ),
    ("Could not get the song. Try again, or pick another one.", "آهنگ دریافت نشد. دوباره امتحان کن یا آهنگ دیگری بردار."),
    (
        "The TeamSpeak server does not answer voiceteam.ir. Try again in a few minutes, or restart the server there.",
        "سرور تیم‌اسپیک به voiceteam.ir جواب نمی‌دهد. چند دقیقه بعد دوباره امتحان کن یا سرور را آنجا ری‌استارت کن.",
    ),
    (
        "The bot could not play in the channel. Check the passwords, free slots and talk permission.",
        "ربات نتوانست در کانال پخش کند. رمزها، جای خالی و اجازهٔ صحبت را بررسی کن.",
    ),
    ("This file could not be played. Pick another song.", "این فایل پخش نشد. آهنگ دیگری انتخاب کن."),
    ("The bot is busy. Stop it first.", "ربات مشغول است. اول متوقفش کن."),
    ("You can start the bot only in the channel you are in. Try again in a moment.", "ربات را فقط در کانالی که خودت هستی می‌توانی روشن کنی. کمی بعد دوباره امتحان کن."),
    ("You need the DJ role on this server to use the bot.", "برای استفاده از ربات باید در این سرور نقش DJ داشته باشی."),
    ("The queue is full (20 songs).", "صف پر است (۲۰ آهنگ)."),
    ("Playback has changed in the meantime. Try again.", "در این فاصله پخش عوض شد. دوباره امتحان کن."),
    ("The music service did not answer. Try again in a moment.", "سرویس موسیقی جواب نداد. کمی بعد دوباره امتحان کن."),
    ("You were signed out. Sign in again.", "از حسابت خارج شدی. دوباره وارد شو."),
    ("Could not reach voiceteam.ir. Check your internet connection.", "سایت voiceteam.ir در دسترس نیست. اینترنتت را بررسی کن."),
    ("The code has expired. Sign in again.", "کد منقضی شد. دوباره وارد شو."),
    ("Sign out of voiceteam.ir", "خروج از voiceteam.ir"),
    ("Click to dismiss", "برای بستن کلیک کن"),
    ("Music needs the Premium plan on “{}”.", "موسیقی برای «{}» تعرفهٔ ویژه می‌خواهد."),
    ("Start “{}” on voiceteam.ir first.", "اول «{}» را در voiceteam.ir روشن کن."),
    ("Your DJ role could not be confirmed. Music needs a VoiceTeam server with the Premium plan.", "نقش DJ تو تأیید نشد. موسیقی به سرور VoiceTeam با تعرفهٔ ویژه نیاز دارد."),
    ("To play songs, ask an admin for the DJ role.", "برای پخش آهنگ، نقش DJ را از ادمین بگیر."),
    ("Is this your server?", "این سرور مال توست؟"),
    ("Opening the browser…", "در حال باز کردن مرورگر…"),
    ("Sign in with the browser", "ورود با مرورگر"),
    ("Approve it in the browser if the code is the same:", "اگر کد در مرورگر همین است، تأییدش کن:"),
    ("Open the page again", "باز کردن دوبارهٔ صفحه"),
    ("Or use chat commands", "یا با دستور در چت"),
    ("Everyone sees these messages.", "همه این پیام‌ها را می‌بینند."),
    ("Song, artist or link", "آهنگ، خواننده یا لینک"),
    ("Request", "درخواست"),
    ("Pause", "مکث"),
    ("Resume", "ادامه"),
    ("Next song", "آهنگ بعدی"),
    ("Stop and clear the queue", "توقف و خالی کردن صف"),
    ("Show the queue", "نمایش صف"),
    ("Up next ({})", "بعدی‌ها ({})"),
    ("Results", "نتیجه‌ها"),
    ("Type a song and press Enter", "نام آهنگ را بنویس و Enter بزن"),
    ("Nothing found. Try another name.", "چیزی پیدا نشد. نام دیگری امتحان کن."),
    ("Add to the queue", "افزودن به صف"),
    ("Play now", "پخش"),
    ("The queue is empty", "صف خالی است"),
    ("Start a song first, then add more", "اول یک آهنگ پخش کن، بعد بقیه را اضافه کن"),
    ("Remove from the queue", "حذف از صف"),
    ("Drag to move", "برای جابه‌جایی بکش"),
    ("Move up", "یکی بالاتر"),
    ("Move down", "یکی پایین‌تر"),
    ("voiceteam.ir can't move songs in the queue yet.", "سایت voiceteam.ir هنوز نمی‌تواند آهنگ‌های صف را جابه‌جا کند."),
    ("Playing in {}", "در حال پخش در {}"),
    ("Paused in {}", "مکث در {}"),
    ("Waiting in {}", "منتظر در {}"),
    ("Getting ready in {}", "در حال آماده شدن در {}"),
    ("Ready", "آماده"),
    ("Pick a song below", "آهنگی از پایین انتخاب کن"),
    ("Starting…", "در حال شروع…"),
    ("Stop, and take the bot out of the channel", "توقف و خروج ربات از کانال"),
    ("Everyone here can use chat commands, like !help", "همه می‌توانند در چت دستور بدهند، مثل !help"),
    ("The bot is off", "ربات خاموش است"),
    ("Everyone in {} can use it", "همهٔ {} می‌توانند از آن استفاده کنند"),
    ("Server or channel has a password", "سرور یا کانال رمز دارد"),
    ("Add the music bot", "آوردن ربات موسیقی"),
    // Invites, the tray, being away
    ("Open DuskHope", "باز کردن DuskHope"),
    ("Quit", "خروج از برنامه"),
    ("Trying again in a few seconds…", "چند ثانیهٔ دیگر دوباره امتحان می‌شود…"),
    ("This is an invite. Press Join to go there.", "این یک دعوت است. برای رفتن به آنجا «ورود» را بزن."),
    ("Settings", "تنظیمات"),
    ("Invite link copied", "لینک دعوت کپی شد"),
    ("Copy an invite link to this channel", "کپی لینک دعوت به این کانال"),
    ("Leave {} and go to {}?", "از {} خارج می‌شوی و به {} می‌روی؟"),
    ("Switch", "می‌روم"),
    ("Stay", "می‌مانم"),
    ("Away", "دور از دستگاه"),
    ("Away: {}", "دور از دستگاه: {}"),
    ("Why (optional)", "دلیل (اختیاری)"),
    ("I'm back", "برگشتم"),
    ("Set as away", "اعلام نبودن"),
    ("Also mutes your microphone.", "میکروفونت هم بسته می‌شود."),
    ("Back", "برگشت"),
    ("Voice and sound", "صدا"),
    ("Language and app", "زبان و برنامه"),
    ("Look", "ظاهر"),
    ("Dark", "تیره"),
    ("Light", "روشن"),
    ("Like the system", "مثل سیستم"),
    ("It is put into your Applications folder, and from then on you open it there.", "در پوشهٔ Applications نصب می‌شود و از آن به بعد از همان‌جا بازش می‌کنی."),
    ("About", "دربارهٔ برنامه"),
    ("Version {}", "نسخهٔ {}"),
    ("Save chats on this device", "ذخیرهٔ گفتگوها روی همین دستگاه"),
    ("On TeamSpeak servers, up to 1,000 messages of every channel and person. DuskHope servers keep their own.", "در سرورهای TeamSpeak، تا ۱۰۰۰ پیام از هر کانال و هر نفر. سرورهای DuskHope خودشان ذخیره می‌کنند."),
    ("Delete saved chats", "پاک کردن گفتگوهای ذخیره‌شده"),
    ("Delete them all, of every server", "پاک کردن همه، از همهٔ سرورها"),
    ("The saved chats are deleted.", "گفتگوهای ذخیره‌شده پاک شدند."),
    ("DuskHope on GitHub", "صفحهٔ DuskHope در گیت‌هاب"),
    ("Pokes too.", "پوک‌ها هم همین‌طور."),
    ("In the background.", "در پس‌زمینه."),
    ("When the app opens, unless you had left that server yourself.", "وقتی برنامه باز می‌شود، مگر این که خودت از آن سرور بیرون آمده باشی."),
    ("Connect to a server to see how loud you are.", "به یک سرور وصل شو تا ببینی صدایت چقدر بلند است."),
    ("The app looks for new versions by itself, and tells you here and on the connect screen.", "برنامه خودش دنبال نسخهٔ جدید می‌گردد و اینجا و در صفحهٔ اتصال خبر می‌دهد."),
    ("It could not be installed by itself: {}", "خودکار نصب نشد: {}"),
    ("This interrupts the call. The app comes back to this server by itself.", "تماس لحظه‌ای قطع می‌شود و برنامه خودش به همین سرور برمی‌گردد."),
    ("Something went wrong?", "مشکلی پیش آمده؟"),
    ("The app crashed the last time. The report says where.", "برنامه دفعهٔ قبل ناگهان بسته شد. جای خطا در گزارش هست."),
    ("Copy the report and send it to those who help you. It has the app's log, and in it the addresses of servers. The app sends it to nobody.", "گزارش را کپی کن و برای کسی که کمکت می‌کند بفرست. رویدادهای برنامه و آدرس سرورها در آن هست. برنامه خودش آن را برای کسی نمی‌فرستد."),
    ("Copy the report", "کپی گزارش"),
    ("Reconnect to the last server", "اتصال دوباره به آخرین سرور"),
    ("Start with the computer", "باز شدن با روشن شدن کامپیوتر"),
    ("Closing the window keeps it running", "با بستن پنجره، برنامه باز بماند"),
    ("It stays in the system tray, and in the call. Quit from the icon there.", "کنار ساعت سیستم می‌ماند و تماس قطع نمی‌شود. برای خروج از آیکن همان‌جا استفاده کن."),
    // Signs next to people, and who may speak
    ("Recording", "در حال ضبط صدا"),
    ("Channel commander", "فرمانده کانال"),
    ("Priority speaker", "گویندهٔ اولویت‌دار"),
    ("Can't speak here", "اینجا اجازهٔ صحبت ندارد"),
    ("Was allowed to speak", "اجازهٔ صحبت گرفته"),
    ("Asks to speak", "اجازهٔ صحبت می‌خواهد"),
    ("Asks to speak: {}", "اجازهٔ صحبت می‌خواهد: {}"),
    ("{} asks to speak", "{} اجازهٔ صحبت می‌خواهد"),
    ("{} asks to speak: {}", "{} اجازهٔ صحبت می‌خواهد: {}"),
    ("{} is recording", "{} صدا را ضبط می‌کند"),
    ("Nobody hears you: you can't speak in this channel.", "صدایت به کسی نمی‌رسد: در این کانال اجازهٔ صحبت نداری."),
    ("You asked to speak. Nobody hears you yet.", "اجازهٔ صحبت خواستی. فعلاً صدایت به کسی نمی‌رسد."),
    ("Ask to speak", "درخواست صحبت"),
    ("Let them speak", "اجازهٔ صحبت بده"),
    ("Stop letting them speak", "گرفتن اجازهٔ صحبت"),
    // Messages
    ("Don't reply", "لغو پاسخ"),
    ("Reply", "پاسخ"),
    ("Open link", "باز کردن لینک"),
    ("The site it is on will see your internet address.", "سایتِ عکس، نشانی اینترنتی (IP) تو را می‌بیند."),
    ("Show the picture", "نمایش عکس"),
    ("The picture could not be loaded", "عکس بارگیری نشد"),
    // Searching
    ("Search in this chat", "جستجو در این گفتگو"),
    ("Only the open chat is searched.", "فقط همین گفتگوی باز جستجو می‌شود."),
    // Accounts and managing the server
    ("Account password", "رمز حساب"),
    ("This name has an account there", "این نام آنجا حساب دارد"),
    ("This name has an account on this server. Enter its password, or pick another nickname.", "این نام در این سرور حساب دارد. رمزش را بزن یا نام دیگری انتخاب کن."),
    ("Wrong account password.", "رمز حساب اشتباه است."),
    ("Guest", "مهمان"),
    ("Member", "عضو"),
    ("Moderator", "ناظر"),
    ("Admin", "ادمین"),
    ("Role", "نقش"),
    ("Groups", "گروه‌ها"),
    ("Move to a channel", "بردن به کانال دیگر"),
    ("Move {} to", "بردن {} به"),
    ("Kick", "بیرون کردن"),
    ("Kick {}", "بیرون کردن {}"),
    ("They can come back.", "می‌تواند برگردد."),
    ("Ban", "بن کردن"),
    ("Ban {}", "بن کردن {}"),
    ("1 hour", "۱ ساعت"),
    ("1 day", "۱ روز"),
    ("Forever", "همیشه"),
    ("Also keeps out others on the same internet connection.", "بقیهٔ کسانی که از همان اینترنت وصل می‌شوند هم نمی‌توانند بیایند."),
    ("{} banned you from this server", "{} تو را از این سرور بن کرد"),
    ("{} kicked you from this server", "{} تو را از این سرور بیرون کرد"),
    // Sharing the screen
    ("What the others see", "آنچه دیگران می‌بینند"),
    ("See yourself", "خودت را ببین"),
    ("Your camera, mirrored only for you", "دوربینت، فقط برای خودت آینه‌ای"),
    ("Turn your camera on?", "دوربینت روشن شود؟"),
    ("Turn your camera on", "روشن کردن دوربین"),
    ("Turn the camera off", "خاموش کردن دوربین"),
    ("Your camera is on", "دوربینت روشن است"),
    ("Cameras", "دوربین‌ها"),
    ("No camera was found.", "دوربینی پیدا نشد."),
    ("About this server", "دربارهٔ این سرور"),
    ("Address", "آدرس"),
    ("Software", "نرم‌افزار"),
    ("Running for", "روشن از"),
    ("{} min", "{} دقیقه"),
    ("{} h {} min", "{} ساعت و {} دقیقه"),
    ("{} d {} h", "{} روز و {} ساعت"),
    ("People online", "افراد آنلاین"),
    ("{} of {}", "{} از {}"),
    ("Ping", "پینگ"),
    ("Screens, cameras", "صفحه و دوربین"),
    ("Yes, with up to {} Mbit/s", "بله، تا {} مگابیت بر ثانیه"),
    ("Turned off on this server", "در این سرور خاموش است"),
    ("No, TeamSpeak 3 has none", "نه، TeamSpeak 3 ندارد"),
    ("Yes. Only DuskHope can show what you share for now", "بله. فعلاً فقط DuskHope چیزی را که نشان می‌دهی نمایش می‌دهد"),
    ("The same certificate as the first time", "همان گواهی بار اول"),
    ("New here. Compare the fingerprint with the one your server printed.", "تازه است. اثر انگشت را با آنچه سرورت نوشته مقایسه کن."),
    ("Security", "امنیت"),
    ("Fingerprint", "اثر انگشت"),
    ("Welcome message", "پیام خوشامد"),
    ("Copied", "کپی شد"),
    ("Copy", "کپی"),
    ("Share your screen", "نشان دادن صفحه"),
    ("What do you want to share?", "چه چیزی را نشان می‌دهی؟"),
    (
        "Everyone in this channel who uses DuskHope can watch. They connect straight to you, so they can find out your IP address.",
        "همهٔ افراد این کانال که DuskHope دارند می‌توانند ببینند. مستقیم به تو وصل می‌شوند، پس می‌توانند آدرس IP تو را ببینند.",
    ),
    ("Everyone in this channel can watch.", "همهٔ افراد این کانال می‌توانند ببینند."),
    ("Share", "اشتراک"),
    ("No preview", "بدون پیش‌نمایش"),
    ("Screens", "صفحه‌ها"),
    ("Windows", "پنجره‌ها"),
    ("You are sharing", "داری نشان می‌دهی"),
    ("Nobody is watching", "کسی تماشا نمی‌کند"),
    ("Watching: {}", "تماشاگرها: {}"),
    ("Stop sharing", "دیگر نشان نده"),
    ("{} shares their screen", "{} صفحه‌اش را نشان می‌دهد"),
    ("{} has their camera on", "{} دوربینش را روشن کرده"),
    ("Watch", "تماشا"),
    ("Stop watching", "بستن تماشا"),
    ("Whole window", "تمام پنجره"),
    ("Smaller", "کوچک‌تر"),
    ("It ended", "تمام شد"),
    ("Change this channel", "تغییر این کانال"),
    ("Add a channel", "افزودن کانال"),
    ("Add a channel inside", "افزودن کانال داخل این"),
    ("Edit channel", "ویرایش کانال"),
    ("Delete channel", "حذف کانال"),
    ("Delete {}?", "حذف {}؟"),
    ("Its messages and files are deleted too. Whoever is in it goes back to the first channel.", "پیام‌ها و فایل‌هایش هم حذف می‌شوند. هر کس داخلش باشد به کانال اول برمی‌گردد."),
    ("The channels inside it are deleted too.", "کانال‌های داخلش هم حذف می‌شوند."),
    ("Channel name", "نام کانال"),
    ("Who may enter", "چه کسی می‌تواند بیاید"),
    ("Everyone starts here, so it stays open to all.", "همه از اینجا شروع می‌کنند، پس برای همه باز می‌ماند."),
    ("Everyone", "همه"),
    ("Members", "اعضا"),
    ("Staff", "ناظرها"),
    ("Chosen", "انتخابی"),
    ("Everyone on the server.", "همهٔ کسانی که در سرورند."),
    ("Everyone with an account.", "هر کس که حساب دارد."),
    ("Moderators and admins.", "ناظرها و ادمین‌ها."),
    ("The people you pick here, and admins.", "کسانی که اینجا انتخاب می‌کنی و ادمین‌ها."),
    ("Nobody else has an account yet.", "هنوز کس دیگری حساب ندارد."),
    ("Sound quality", "کیفیت صدا"),
    ("Low", "کم"),
    ("Normal", "معمولی"),
    ("High", "زیاد"),
    ("Voices take half the data. For slow connections.", "صدا نصف اینترنت مصرف می‌کند. برای اینترنت کند."),
    ("Clear voices, right for most channels.", "صدای واضح، مناسب بیشتر کانال‌ها."),
    ("The best voices, also for singing and instruments. They take more than twice the data.", "بهترین صدا، برای آواز و ساز هم خوب است. بیش از دو برابر اینترنت مصرف می‌کند."),
    ("Idle people", "افراد بی‌کار"),
    ("Move them to this channel", "انتقال به این کانال"),
    ("Whoever does not talk, write, share or watch for so long. Only one channel can do this.", "هر کس این مدت نه حرف بزند، نه بنویسد، نه چیزی نشان بدهد یا تماشا کند. فقط یک کانال می‌تواند این‌طور باشد."),
    ("Change the password", "تغییر رمز"),
    ("Empty: no password any more", "خالی: دیگر رمز ندارد"),
    ("Password (optional)", "رمز (اختیاری)"),
    ("Save", "ذخیره"),
    ("Add", "افزودن"),
    ("Members and bans", "اعضا و بن‌ها"),
    ("Rename the server", "تغییر نام سرور"),
    ("The server's picture", "عکس سرور"),
    ("Change its face", "تغییر چهره‌اش"),
    ("The server's face", "چهرهٔ سرور"),
    ("Back to its own face", "برگشت به چهرهٔ خودش"),
    ("Only you see the face you make here.", "چهره‌ای که اینجا می‌سازی را فقط خودت می‌بینی."),
    ("Choose a banner", "انتخاب بنر"),
    ("Remove the banner", "حذف بنر"),
    ("Everyone here sees this name, unless they gave the server one of their own.", "همه این نام را می‌بینند، مگر کسی که خودش نام دیگری برای سرور گذاشته باشد."),
    ("Really delete?", "حتماً حذف شود؟"),
    ("Delete the account", "حذف حساب"),
    ("Delete my account", "حذف حساب من"),
    ("This deletes your account on this server, your picture, and the messages and files that you sent with it. It can't be undone.", "حسابت در این سرور، عکست و پیام‌ها و فایل‌هایی که با آن فرستاده‌ای حذف می‌شوند. این کار برگشت ندارد."),
    ("If you are the only admin, nobody can manage the server until somebody uses its admin key.", "اگر تنها ادمین تو باشی، تا وقتی کسی کلید ادمین سرور را وارد نکند، هیچ‌کس نمی‌تواند آن را مدیریت کند."),
    ("Your account on this server is deleted, with the messages and files that you sent with it. You are a guest now.", "حسابت در این سرور، با پیام‌ها و فایل‌هایی که با آن فرستاده بودی، حذف شد. حالا مهمان هستی."),
    ("Google Play keeps the app up to date.", "گوگل‌پلی برنامه را به‌روز نگه می‌دارد."),
    ("Banned", "بن‌شده‌ها"),
    ("Nobody is banned.", "کسی بن نیست."),
    ("Lift the ban", "برداشتن بن"),
    // Bans on TeamSpeak
    ("Bans", "بن‌ها"),
    ("Search", "جستجو"),
    ("You can lift it again under “Admin key”.", "بعداً می‌توانی آن را از «کلید ادمین» برداری."),
    ("by {}", "توسط {}"),
    ("since {}, until {}", "از {} تا {}"),
    ("since {}, forever", "از {}، برای همیشه"),
    ("The ban on {} is lifted.", "بن {} برداشته شد."),
    ("{} is still kept out by another ban.", "{} هنوز یک بن دیگر دارد و نمی‌تواند بیاید."),
    ("The ban was not lifted: {}", "بن برداشته نشد: {}"),
    ("You may lift only your own bans.", "فقط بن‌هایی را که خودت گذاشته‌ای می‌توانی برداری."),
    ("You may not lift these bans.", "اجازهٔ برداشتن این بن‌ها را نداری."),
    ("until {}, by {}", "تا {}، توسط {}"),
    ("forever, by {}", "همیشه، توسط {}"),
    ("Account", "حساب"),
    ("With an account, nobody else can use your name here.", "با حساب، کس دیگری نمی‌تواند با نام تو به اینجا بیاید."),
    ("Choose a password", "یک رمز انتخاب کن"),
    ("New password", "رمز جدید"),
    ("Show the password", "نمایش رمز"),
    ("Hide the password", "پنهان کردن رمز"),
    ("At least {} characters", "دست‌کم {} حرف"),
    ("Make an account", "ساختن حساب"),
    ("Saved. You will need this password with your name.", "ذخیره شد. از این به بعد نامت با این رمز وارد می‌شود."),
    // Games
    ("Hear people from different sides", "شنیدن هر نفر از یک سمت"),
    ("Needs headphones. Everyone in the channel gets their own place.", "با هدفون کار می‌کند. هر کس در کانال جای خودش را دارد."),
    ("In games", "داخل بازی"),
    ("Show who is talking over other windows", "نمایش گوینده روی پنجره‌های دیگر"),
    ("In the corner of the screen. Set the game to “borderless window” if you can't see it.", "گوشهٔ صفحه می‌آید. اگر دیده نشد، بازی را روی حالت borderless window بگذار."),
    ("Open DuskHope again to see it.", "برای دیدنش DuskHope را ببند و دوباره باز کن."),
    ("Keys that work in games too", "کلیدهایی که داخل بازی هم کار می‌کنند"),
    ("They work while another app is in front. The key to talk is for “Push to talk”.", "وقتی برنامهٔ دیگری جلوست هم کار می‌کنند. کلید حرف زدن برای حالت «فشار بده و حرف بزن» است."),
    ("Microphone on and off", "روشن و خاموش کردن میکروفون"),
    ("Speakers on and off", "روشن و خاموش کردن صدا"),
    // Changing messages
    ("Change", "ویرایش"),
    ("Change your message", "ویرایش پیام"),
    ("Don't change it", "ویرایش نکن"),
    ("changed", "ویرایش شده"),
    ("Other emoji", "شکلک‌های دیگر"),
    ("Delete", "حذف"),
    ("Delete this message?", "این پیام حذف شود؟"),
    ("It is gone for everyone.", "برای همه حذف می‌شود."),
    ("Its file is deleted too, for everyone.", "فایلش هم برای همه حذف می‌شود."),
    ("Delete the file", "حذف فایل"),
    ("Searching…", "در حال جستجو…"),
    ("Search in older messages", "جستجو در پیام‌های قدیمی‌تر"),
    ("Back to the newest messages", "برگشتن به تازه‌ترین پیام‌ها"),
    ("Inside of", "داخل"),
    ("No other channel", "هیچ کانالی"),
    ("Share what the computer plays too", "صدای کامپیوتر هم پخش شود"),
    ("Turn its sound on", "صدایش را روشن کن"),
    ("Turn its sound off", "صدایش را قطع کن"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The first argument of every call of `name` in the app that is a plain text.
    fn used(name: &str) -> Vec<String> {
        let mut found = Vec::new();
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = file.unwrap().path();
            if path.ends_with("i18n.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            for (at, _) in source.match_indices(&format!("{name}(\"")) {
                if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let text = &source[at + name.len() + 2..];
                let end = text.match_indices('"').find(|(i, _)| !text[..*i].ends_with('\\')).unwrap().0;
                found.push(text[..end].replace("\\n", "\n"));
            }
        }
        found
    }

    /// The first letter decides the direction of a line, so such a text would be laid out as English.
    #[test]
    fn persian_texts_start_with_persian() {
        for (_, fa) in PERSIAN_TEXTS.iter().filter(|(_, fa)| crate::bidi::has_rtl(fa)) {
            let first = fa.chars().find(|c| c.is_alphabetic() || *c == '{').unwrap();
            assert!(!first.is_ascii_alphabetic(), "{fa}");
        }
    }

    #[test]
    fn every_text_is_translated() {
        let all: Vec<String> = ["tr", "trf"].into_iter().flat_map(used).collect();
        assert!(all.len() > 100, "{}", all.len());
        let missing: Vec<_> = all.iter().filter(|t| persian(t).is_none()).collect();
        assert!(missing.is_empty(), "not in PERSIAN_TEXTS: {missing:#?}");
    }

    #[test]
    fn the_table_is_in_order() {
        let sources: String = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))
            .unwrap()
            .map(|f| f.unwrap().path())
            .filter(|p| !p.ends_with("i18n.rs"))
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        for (en, fa) in PERSIAN_TEXTS {
            assert_eq!(en.matches("{}").count(), fa.matches("{}").count(), "{en}");
            assert!(sources.contains(&format!("\"{}\"", en.replace('\n', "\\n"))), "no longer used: {en}");
            assert_eq!(PERSIAN_TEXTS.iter().filter(|(e, _)| e == en).count(), 1, "twice: {en}");
        }
        for (en, fa) in PERSIAN_TEXTS.iter().chain(PROBLEMS) {
            // Arabic letters that look the same but are not found by a search.
            assert!(!fa.contains(['ي', 'ك']), "{en}");
        }
    }

    #[test]
    fn fills_in_names() {
        assert_eq!(fill("{} joined {}", &["Ali", "Lobby"], false), "Ali joined Lobby");
        assert_eq!(fill("{} joined", &["علی"], false), "\u{200E}\u{2068}علی\u{2069} joined");
        assert_eq!(fill("{} آمد", &["Ali"], true), "\u{200F}\u{2068}Ali\u{2069} آمد");
    }

    #[test]
    fn knows_the_language_of_the_system() {
        assert_eq!(["fa-IR", "fa_IR.UTF-8", "fa"].map(Lang::named), [Lang::Persian; 3]);
        assert_eq!(["en-US", "", "fil-PH", "C"].map(Lang::named), [Lang::English; 4]);
    }

    #[test]
    fn explains_problems_in_persian() {
        assert_eq!(persian_problem("wrong password").unwrap(), "رمز اشتباه است");
        let why = persian_problem("server refused login: wrong password").unwrap();
        assert!(why.contains("نپذیرفت") && why.contains("اشتباه"), "{why}");
        assert!(persian_problem("could not switch channel: x y").unwrap().contains("x y"));
        assert_eq!(persian_problem("something new: x"), None);
    }
}

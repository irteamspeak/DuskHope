#!/usr/bin/env python3
"""Makes what the web app shares with the native one, from the native one's own sources: Persian texts, Phosphor icons,
the drawn faces of servers and the app icon. Needs nothing but Python and a built client (for the icon font in cargo's
registry). Run it from anywhere after changing a text or an icon: `python3 web/tools/gen.py`."""

import glob, hashlib, json, math, os, re, struct, sys, zlib

WEB = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
APP = os.path.join(WEB, "..", "crates", "client-app", "src")
NOTE = "// Made by tools/gen.py. Don't change it by hand.\n"

ICONS = """ARROW_LEFT ARROW_UP CARET_DOWN CARET_RIGHT CHAT_CIRCLE CHATS_CIRCLE CHECK DOTS_THREE DOTS_THREE_VERTICAL
EAR_SLASH EXPORT EYE EYE_SLASH HAND_POINTING HAND_WAVING HEADPHONES INFO LINK LOCK_SIMPLE MAGNIFYING_GLASS MICROPHONE
MICROPHONE_SLASH MOON PLUS PLUS_SQUARE PROHIBIT SLIDERS_HORIZONTAL SPEAKER_HIGH SPEAKER_LOW SPEAKER_SLASH USER_PLUS WARNING X
USER USERS_THREE USER_MINUS SIGN_OUT CROWN_SIMPLE SHIELD_CHECK VINYL_RECORD PENCIL_SIMPLE TRASH ARROWS_LEFT_RIGHT""".split()

# Texts that only the web app has.
OWN = {
    "Add DuskHope to your Home Screen": "داسک‌هوپ را به صفحهٔ اصلی اضافه کن",
    "Tap Share, then “Add to Home Screen”. Do it before you add servers: the app on your Home Screen keeps its own list.":
        "روی Share بزن و بعد «Add to Home Screen». این کار را قبل از اضافه کردن سرورها انجام بده: برنامهٔ صفحهٔ اصلی فهرست خودش را دارد.",
    "This invite link can't be used here.": "این لینک دعوت اینجا کار نمی‌کند.",
    "Paste an invite link from the server's owner, or type the address of a VoiceTeam server: its name, or its IP with the port.":
        "لینک دعوت صاحب سرور را بچسبان، یا آدرس یک سرور وویس‌تیم را بنویس: اسمش، یا آی‌پی با پورت.",
    "This server can't be joined from here. Ask its owner for an invite link.": "از اینجا نمی‌شود وارد این سرور شد. از صاحبش لینک دعوت بگیر.",
    "Joining from the browser is turned off at the moment.": "ورود از مرورگر فعلاً خاموش است.",
    "This server is not running.": "این سرور روشن نیست.",
    "Too many attempts. Wait a few minutes, then try again.": "تلاش‌ها زیاد بود. چند دقیقه صبر کن و دوباره امتحان کن.",
    "Many people are joining. Your turn comes in a moment…": "افراد زیادی دارند وارد می‌شوند. تا چند لحظهٔ دیگر نوبت توست…",
    "Many people are joining. Try again in a minute.": "افراد زیادی دارند وارد می‌شوند. یک دقیقه دیگر دوباره امتحان کن.",
    "Getting ready for this server. This can take a minute…": "در حال آماده شدن برای این سرور. شاید یک دقیقه طول بکشد…",
    "Allow the microphone for this page in the settings of your iPhone, then try again.":
        "در تنظیمات آیفون اجازهٔ میکروفون را به این صفحه بده و دوباره امتحان کن.",
    "This iPhone's software is too old. DuskHope needs iOS 26 or newer.": "نرم‌افزار این آیفون قدیمی است. داسک‌هوپ iOS 26 یا جدیدتر می‌خواهد.",
    "DuskHope needs a secure (https) address.": "داسک‌هوپ آدرس امن (https) لازم دارد.",
    "You were away for a while, so the call has ended.": "مدتی اینجا نبودی، برای همین تماس تمام شد.",
    "Keep DuskHope open while you talk: iPhone stops the microphone of web apps in the background.":
        "تا وقتی حرف می‌زنی داسک‌هوپ را باز نگه دار: آیفون در پس‌زمینه میکروفون برنامه‌های وب را قطع می‌کند.",
    "You don't have the permission for that here.": "اینجا اجازهٔ این کار را نداری.",
    "This channel is full.": "این کانال پر است.",
    "That was too fast. Wait a moment.": "خیلی سریع بود. کمی صبر کن.",
    "That did not work.": "این کار انجام نشد.",
    "Not connected right now. Try again in a moment.": "الان وصل نیستی. کمی بعد دوباره امتحان کن.",
    "Remove": "حذف",
    "Automatic": "خودکار",
    "Always on": "همیشه روشن",
    "Lower: quiet voices are sent too. Higher: less noise.": "کمتر: صداهای آرام هم فرستاده می‌شوند. بیشتر: نویز کمتر.",
    "Sounds for messages, and for people who come and go": "صدا برای پیام‌ها و آمدن و رفتن افراد",
    "Your passwords are not saved. Your iPhone can offer to keep them.": "رمزهایت ذخیره نمی‌شوند. آیفون می‌تواند آن‌ها را نگه دارد.",
    "You were kicked from this server.": "از این سرور اخراج شدی.",
    "This channel is not open to you.": "این کانال برای تو باز نیست.",
    "You did nothing for a while, so the server moved you.": "مدتی کاری نکردی، برای همین سرور جابه‌جایت کرد.",
    "More": "بیشتر",
    "Language": "زبان",
    "Sensitivity": "حساسیت میکروفون",
    "Remove this server from the list?": "این سرور از فهرست حذف شود؟",
    "Everyone sees these messages.": "همه این پیام‌ها را می‌بینند.",
    "A ban also keeps out others on the same internet connection. Everybody who joins from a browser shares one, so for them kick is better.":
        "بن، بقیهٔ کسانی را هم که از همان اینترنت وصل‌اند بیرون نگه می‌دارد. همهٔ کسانی که از مرورگر می‌آیند یک اینترنت مشترک دارند، پس برای آن‌ها اخراج بهتر است.",
    "After":
        "بعد از",
    "DJ: controls the music bot":
        "DJ: ربات موسیقی را کنترل می‌کند",
    "How long":
        "تا کی",
    "Is this your server? Paste its key, and you are its admin.":
        "سرور مال توست؟ کلیدش را بچسبان تا ادمینش شوی.",
    "It is my server: sign in":
        "سرور خودم است: ورود به حساب",
    "No VoiceTeam server has this address. Check it for typos.": "هیچ سروری در VoiceTeam این آدرس را ندارد. غلط املایی را بررسی کن.",
    "Move idle people to this channel":
        "افراد بی‌کار به این کانال بروند",
    "My account":
        "حساب من",
    "My servers":
        "سرورهای من",
    "Off":
        "خاموش",
    "Open voiceteam.ir":
        "باز کردن voiceteam.ir",
    "Sign in there, and check that it shows the same code:":
        "آنجا وارد شو و ببین همین کد را نشان می‌دهد:",
    "Signed in":
        "وارد شدی",
    "Then come back here.":
        "بعد به همین‌جا برگرد.",
    "They need an account before they can have a role. They make one under “My account”.":
        "برای نقش گرفتن اول باید حساب داشته باشد. خودش از «حساب من» می‌سازد.",
    "You are signed out":
        "از حساب خارج شدی",
    "You can't join this server":
        "نمی‌توانی وارد این سرور شوی",
    "You have no servers on voiceteam.ir.":
        "در voiceteam.ir سروری نداری.",
    "Share the invite link": "فرستادن لینک دعوت",
    "Update ready. Tap to use it.": "نسخهٔ جدید آماده است. برای استفاده بزن.",
}


def write(name, text):
    with open(os.path.join(WEB, name), "w", encoding="utf-8") as f:
        f.write(text)


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def persian():
    unescape = lambda s: s.replace('\\"', '"').replace("\\n", "\n")
    table = {unescape(a): unescape(b) for a, b in re.findall(r'^\s*\(\s*"((?:[^"\\]|\\.)*)",\s*"((?:[^"\\]|\\.)*)",?\s*\)', read(f"{APP}/i18n.rs"), re.M)}
    used = set()
    for path in glob.glob(f"{WEB}/js/*.js"):
        if not path.endswith("fa.js"):
            used |= {json.loads(m) for m in re.findall(r'\btr\(\s*("(?:[^"\\]|\\.)*")', read(path))}
    missing = sorted(t for t in used if t not in table and t not in OWN)
    unused = sorted(t for t in OWN if t not in used)
    if missing or unused:
        sys.exit("\n".join([f"no Persian for: {t}" for t in missing] + [f"nobody uses: {t}" for t in unused]))
    out = {t: OWN.get(t) or table[t] for t in sorted(used)}
    write("js/fa.js", NOTE + "export default " + json.dumps(out, ensure_ascii=False, indent=1) + ";\n")
    print(len(out), "texts")


class Font:
    """Just enough of TrueType to get at the outlines."""

    def __init__(self, data):
        self.d = data
        self.t = {data[o : o + 4].decode(): struct.unpack(">II", data[o + 8 : o + 16]) for o in range(12, 12 + 16 * self.u16(4), 16)}
        self.long = self.u16(self.t["head"][0] + 50)
        self.em = self.u16(self.t["head"][0] + 18)
        self.chars = self.cmap()

    def u16(self, o): return struct.unpack_from(">H", self.d, o)[0]
    def i16(self, o): return struct.unpack_from(">h", self.d, o)[0]

    def cmap(self):
        base, out = self.t["cmap"][0], {}
        for i in range(self.u16(base + 2)):
            o = base + struct.unpack_from(">I", self.d, base + 8 + 8 * i)[0]
            if self.u16(o) != 4:
                continue
            n = self.u16(o + 6) // 2
            for s in range(n):
                end, start = self.u16(o + 14 + 2 * s), self.u16(o + 16 + 2 * n + 2 * s)
                delta, at = self.u16(o + 16 + 4 * n + 2 * s), o + 16 + 6 * n + 2 * s
                for c in range(start, min(end, 0xFFFE) + 1):
                    r = self.u16(at)
                    g = c if r == 0 else self.u16(at + r + 2 * (c - start))
                    if g or r == 0:
                        out[c] = (g + delta) & 0xFFFF
        return out

    def glyph(self, g):
        loca, glyf = self.t["loca"][0], self.t["glyf"][0]
        at = lambda i: struct.unpack_from(">I", self.d, loca + 4 * i)[0] if self.long else 2 * self.u16(loca + 2 * i)
        o, end = glyf + at(g), glyf + at(g + 1)
        if o == end:
            return []
        n = self.i16(o)
        assert n >= 0, "a composite glyph"
        o += 10
        ends = [self.u16(o + 2 * i) for i in range(n)]
        o += 2 * n
        o += 2 + self.u16(o)
        flags = []
        while len(flags) <= ends[-1]:
            f = self.d[o]; o += 1
            flags.append(f)
            if f & 8:
                flags += [f] * self.d[o]; o += 1
        axes = []
        for short, same in ((2, 16), (4, 32)):
            v, all_ = 0, []
            for f in flags:
                if f & short:
                    v += self.d[o] if f & same else -self.d[o]; o += 1
                elif not f & same:
                    v += self.i16(o); o += 2
                all_.append(v)
            axes.append(all_)
        points = list(zip(axes[0], axes[1], [f & 1 for f in flags]))
        return [points[a:b + 1] for a, b in zip([0] + [e + 1 for e in ends], ends)]


def icons():
    found = sorted(glob.glob(os.path.expanduser("~/.cargo/registry/src/*/egui-phosphor-0.15.*")))
    if not found:
        sys.exit("no icon font: build the client once")
    names = dict(re.findall(r'pub const (\w+): &str = "\\u\{(\w+)\}"', read(found[-1] + "/src/variants/codepoints.rs")))
    font = Font(open(found[-1] + "/res/Phosphor.ttf", "rb").read())
    ascent = font.i16(font.t["hhea"][0] + 4)
    scale = 256 / font.em
    n = lambda v: f"{v * scale:.1f}".rstrip("0").rstrip(".")
    pt = lambda p: f"{n(p[0])} {n(ascent - p[1])}"
    mid = lambda a, b: ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2, 1)
    out = {}
    for name in ICONS:
        path = ""
        for c in font.glyph(font.chars[int(names[name], 16)]):
            on = next((i for i, p in enumerate(c) if p[2]), None)
            c = c[on:] + c[:on] if on is not None else [mid(c[0], c[-1])] + c
            path += "M" + pt(c[0])
            hold = None
            for p in c[1:] + c[:1]:
                if p[2]:
                    path += f"Q{pt(hold)} {pt(p)}" if hold else "L" + pt(p)
                    hold = None
                else:
                    if hold:
                        path += f"Q{pt(hold)} {pt(mid(hold, p))}"
                    hold = p
            if hold:
                path += f"Q{pt(hold)} {pt(c[0])}"
            path += "Z"
        out[name.lower()] = path
    write("js/icons.js", NOTE + "// Phosphor (MIT), https://phosphoricons.com\nexport default " + json.dumps(out, indent=1) + ";\n")
    print(len(out), "icons")


def faces():
    """Only the parts that `Avatar::of` can give to a server."""
    src = read(f"{APP}/avatar.rs")
    used = {"SHAPE": (0, 1, 2, 3), "PATTERN": (0, 1, 3), "EYES": (0, 1, 2, 3, 4), "MOUTH": (0, 1, 2, 5, 8), "TOP": (0, 1, 2, 3, 6), "EXTRA": (0, 1, 5)}
    out = {}
    for name, keep in used.items():
        body = re.search(rf"^const {name}: .*?= \[\n(.*?)^\];", src, re.M | re.S)[1]
        # The first text of every line: on the head that is what grows out from behind the body.
        lines = [re.match(r'\s*\(?(?:r##"(.*?)"##|"")', line) for line in body.splitlines() if line.strip() and not line.strip().startswith("//")]
        out[name] = {i: lines[i][1] or "" for i in keep}
    for name in ("BODY", "BACKGROUND", "ACCENT"):
        out[name] = ["#" + c for c in re.findall(r"0x(\w{6})", re.search(rf"^const {name}: .*?= \[(.*?)\];", src, re.M)[1])]
    pose = re.search(r"^const POSE: .*?= \[(.*?)\];", src, re.M)[1]
    out["POSE"] = [[float(v) for v in p.split(",")] for p in re.findall(r"\(([^)]*)\)", pose)]
    write("js/parts.js", NOTE + "export default " + json.dumps(out, indent=1) + ";\n")
    print("faces")


def png(name, side, size):
    """The app mark: five voice bars in the shape of a V. `size`: how much of the picture it takes."""
    bars = [(6, 9, 14), (11, 12, 19), (16, 16, 24), (21, 11, 19), (26, 7, 14)]
    s = side * size / 32
    x0, y0 = side / 2 - 16 * s, side / 2 - 15.5 * s
    rows = bytearray()
    for y in range(side):
        rows.append(0)
        for x in range(side):
            px, py = (x + 0.5 - x0) / s, (y + 0.5 - y0) / s
            far = min(math.hypot(px - bx, py - min(max(py, a), b)) for bx, a, b in bars)
            ink = min(max((1.8 - far) * s + 0.5, 0), 1)
            rows += bytes(round(a + (b - a) * ink) for a, b in zip((0x1B, 0x1B, 0x1D), (255, 255, 255)))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    with open(os.path.join(WEB, "icons", name), "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b""))


def version():
    found = re.search(r'^version = "([\d.]+)"', read(f"{WEB}/../Cargo.toml") + read(f"{APP}/../Cargo.toml"), re.M)[1]
    write("js/version.js", NOTE + f'export const VERSION = "{found}";\n')


def plain(f):
    """A file as it counts for VERSION: index.html has VERSION in it, in the addresses of the others."""
    data = open(os.path.join(WEB, f), "rb").read()
    return re.sub(rb'"v/\w+/', b'"', data) if f == "index.html" else data


def worker():
    """The list of files for the service worker, and a name for exactly these. Gives index.html and sw.js, old and new."""
    files = sorted(os.path.relpath(f, WEB) for d in ("js", "worklets", "icons", "fonts") for f in glob.glob(f"{WEB}/{d}/*") if not f.endswith(".txt"))
    files = ["index.html", "app.css", "manifest.webmanifest"] + files
    all_ = hashlib.sha256()
    for f in files:
        all_.update(f.encode() + b"\0" + plain(f))
    name = all_.hexdigest()[:12]
    old, page = read(f"{WEB}/sw.js"), read(f"{WEB}/index.html")
    new = re.sub(r"^const VERSION = .*$", f'const VERSION = "{name}";', old, count=1, flags=re.M)
    new = re.sub(r"^const FILES = .*$", f"const FILES = {json.dumps(files)};", new, count=1, flags=re.M)
    return (page, old), (re.sub(r'"v/\w+/', f'"v/{name}/', page), new)


if __name__ == "__main__":
    if "--check" in sys.argv:
        old, new = worker()
        sys.exit("sw.js or index.html is not up to date: run web/tools/gen.py" if old != new else 0)
    icons()
    faces()
    # iOS rounds the corners itself, and wants no transparency.
    png("touch-180.png", 180, 0.94)
    png("icon-192.png", 192, 0.94)
    png("icon-512.png", 512, 0.94)
    png("maskable-512.png", 512, 0.74)
    version()
    persian()
    page, script = worker()[1]
    write("index.html", page)
    write("sw.js", script)

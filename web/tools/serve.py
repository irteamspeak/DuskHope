#!/usr/bin/env python3
"""The web app on this computer, with what VoiceTeam's site does for it: a token for the voice-bridge.

    VOICE_BRIDGE_SECRET=<32 or more letters> python3 web/tools/serve.py [--bridge ws://127.0.0.1:8790/ws] [--port 8080]

Then http://localhost:8080/app/ joins any DuskHope or TeamSpeak server at the address that is typed there: DuskHope's
unless `--teamspeak` lists it. `?tone` in the address plays a beep in place of the microphone. Only this computer can
reach it, and it must stay so: there are no access rules here."""

import argparse, base64, hashlib, hmac, http.server, json, mimetypes, os, re, time

WEB = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
mimetypes.add_type("application/manifest+json", ".webmanifest")
mimetypes.add_type("text/javascript", ".js")

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("--bridge", default="ws://127.0.0.1:8790/ws")
args.add_argument("--port", type=int, default=8080)
args.add_argument("--teamspeak", action="append", default=[], metavar="HOST:PORT")
args = args.parse_args()
secret = os.environ.get("VOICE_BRIDGE_SECRET", "").encode()
if len(secret) < 32:
    raise SystemExit("VOICE_BRIDGE_SECRET is missing or too short")

POLICY = ("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; manifest-src 'self'; worker-src 'self'; "
          "base-uri 'none'; form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types duskhope; "
          "connect-src 'self' " + args.bridge.rsplit("/", 1)[0])

b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=")


def token(address, nick, teamspeak):
    claims = {"v": 1} if teamspeak else {"v": 2, "app": "duskhope"}
    body = b64(json.dumps({**claims, "sid": "local", "addr": address, "nick": nick, "exp": int(time.time()) + 60}).encode())
    return (body + b"." + b64(hmac.new(secret, body, hashlib.sha256).digest())).decode()


class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def translate_path(self, path):
        # index.html asks for the others under v/<version>/, which the site takes off as well.
        return super().translate_path(re.sub(r"^/app/(v/\w+/)?", "/", path) if path.startswith("/app/") else "/nothing")

    def end_headers(self):
        self.send_header("Cache-Control", "no-cache")
        # As on the site (apps/web/next.config.ts there), so that what it forbids is noticed here.
        self.send_header("Content-Security-Policy", POLICY)
        super().end_headers()

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or "{}")
        address = asked.get("address")
        if self.path != "/api/app/voice" or not self.headers.get("x-duskhope-client"):
            return self.send_error(404)
        if not address:
            answer = {"error": "notFound"}
        else:
            teamspeak = address in args.teamspeak
            answer = {"url": args.bridge, "token": token(address, asked["nick"], teamspeak), "id": "local", "name": address, "kind": "teamspeak" if teamspeak else "duskhope"}
        data = json.dumps(answer).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


print(f"http://localhost:{args.port}/app/")
http.server.ThreadingHTTPServer(("127.0.0.1", args.port), lambda *a: Handler(*a, directory=WEB)).serve_forever()

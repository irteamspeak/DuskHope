# Web app

For iPhone, where there is no native app: a page that is added to the Home Screen. It looks and works like the phone
layout of the native client. It joins TeamSpeak and DuskHope servers that run at VoiceTeam.

Needs iOS 26 or newer, because Safari has no Opus encoder for pages before that (WebCodecs). Other current browsers
work too.

## What it can do

Channels with passwords, voice (automatic, push to talk, always on), mute and deafen, volume for each person, chat of
the channel, private messages, pokes, away, blocking, finding channels and people, English and Persian, dark and light.

Not in it: files and pictures, screen and camera, music bot, soundboard, admin tools, accounts of voiceteam.ir, and
servers that are not at VoiceTeam.

iPhone limits it as well:

* **It has to stay open.** iOS takes the microphone away from a web app in the background or behind a locked screen. The
  app keeps the screen on during a call, and on return opens the microphone again and checks the connection at once.
  After more than 5 minutes away the call is over.
* Links open in Safari, not in the app on the Home Screen, so invite links are pasted.
* The app on the Home Screen keeps its own list of servers, apart from Safari's.

## How it works

A page can't open UDP or plain TCP. VoiceTeam's `voice-bridge` (in the website's repository) does that: it speaks to the
TeamSpeak or DuskHope server, and to the page over a WebSocket. Its protocol is in `docs/browser-voice.md` there.

| file | role |
|---|---|
| `js/engine.js` | microphone, Opus, WebSocket, coming back after a lost connection |
| `worklets/` | sound on the audio thread; `jitter.js` keeps back 60 to 300 ms, by how unevenly voice arrives |
| `js/call.js`, `chat.js`, `main.js` | the screens |
| `js/channels.js` | order and look of channels |
| `js/api.js` | what people paste, and asking the site for a token |
| `sw.js` | keeps the app's own files on the phone; nothing from servers or the site's API |
| `tools/gen.py` | makes `fa.js`, `icons.js`, `parts.js`, `version.js`, the icons and the file list of `sw.js` |

There are no dependencies and no build step. After any change in `web/` run `python3 web/tools/gen.py`: the new version
in `sw.js` is how phones notice an update. Persian texts come from the native client's `i18n.rs`; those that only the web
app has are in `gen.py`.

Server passwords are only kept until the app is closed. Invite keys and the TeamSpeak identity are kept in the
browser's storage.

## Try it

With a `voice-bridge` on this computer, which has the same `VOICE_BRIDGE_SECRET`:

```bash
VOICE_BRIDGE_SECRET=... python3 web/tools/serve.py
```

Then open `http://localhost:8080/app/` and add `localhost:7878`. `?tone` in the address plays a beep in place of the
microphone. An iPhone needs https, so it can't use this.

Tests: `node web/tests/run.mjs`.

## On the website

`apps/web/scripts/update-app.sh` in the website's repository copies `web/` to `public/app`, which it serves at
`https://voiceteam.ir/app/`. The page has to be on the same origin as the API and the bridge.

The app asks `POST /api/app/voice` for a join token. Header `x-duskhope-client: <version>`, body in JSON:
`{ "server": "<id>", "key": "<invite key, if any>", "nick": "..." }` or `{ "address": "host:port", "nick": "..." }`.

| answer | |
|---|---|
| `{ "url", "token", "id", "name", "kind" }` | the bridge's address, a join token, the server's id and name, `teamspeak` or `duskhope` |
| `{ "error" }` | `disabled`, `notFound`, `offline`, `badNick`, `slow` or `unavailable` |

Who may join, the limits and what else keeps it from being abused: `docs/browser-voice.md` there.

The page's Content-Security-Policy allows nothing from other sites, no inline scripts or styles, and turns no text into HTML
except through the policy in `js/dom.js`, which only gets our own drawings. `tools/serve.py` sends the same policy, so a
mistake shows up here.

Private messages, pokes and DuskHope servers need a bridge from 2026-12-29 or newer.

# Client

## Voice

Voice activation is the default. For push-to-talk, pick it under the gear next to your name, then hold
`` ` `` in the client window.

You hear a short sound when you come into a channel, and others when somebody comes into yours or leaves
it. Deafen turns them off too.

## Notifications

While you are in another app, you get a notification when somebody writes, when somebody comes into your
channel, and when the connection is lost. The first two can be turned off under the gear next to your name.
A new one replaces the last of its kind. They need a running call: nothing is sent to a phone or computer
that is not connected.

On Android the call, voice included, goes on while another app is in front or the screen is off, and a
notification shows that you are connected. Swiping the app away ends the call.

## Soundboard

Open it with the confetti button above the chat. Drop audio files on it, or use **+** (MP3, WAV, OGG,
FLAC, M4A, AAC; up to 2 minutes each), click one to play it to everyone in your channel, click again to
stop. Hover a sound to preview it privately, mark it as a favorite or edit it: its name, emoji, volume,
the part to play, and a hotkey. Hotkeys work while another app is in front, but only while connected,
and not on Wayland. Sounds are mixed into your own voice stream, so they need no server support and
work on TeamSpeak servers too. They play even while your microphone is muted, push-to-talk is up, or
there is no microphone. Files are copied to `sounds/` in the config dir.

The **VoiceTeam** tab has the sounds published on
[voiceteam.ir/soundboard](https://voiceteam.ir/soundboard): search, filter by category, play or preview,
no account needed. A sound is downloaded the first time you use it (3 MB at most, checked against the
site's hash) into `site-sounds/` in the config dir, which is capped at 100 MB; downloaded sounds still
play when the site can't be reached. Sounds removed from the site are deleted on the next list refresh.
On Android this tab is the whole soundboard, since there is no file picker there to add your own.

## TeamSpeak servers

The client can also join a **TeamSpeak 3** server: enter its address like any other, and the client finds
out which kind it is. When TeamSpeak and DuskHope run on the same machine, the plain address means
TeamSpeak, so add DuskHope's port (`host:7878`) for the other one. Channels (with sub-channels), users, channel
chat and voice work; file sharing is not available there. It uses the unofficial
[`tsclientlib`](https://github.com/ReSpeak/tsclientlib) implementation, so a TeamSpeak update could
break it.

If you have the server's privilege ("admin") key, connect and press *Admin key* above the chat: the
server puts you in the key's group. The key is not stored. The group belongs to your TeamSpeak identity,
so keep its file.

A TeamSpeak identity is created on first use and stored next to the saved connections
(`ts_identity.json` in the config dir); servers that require a high identity security level may need it
upgraded.

## Music bot

On TeamSpeak servers hosted by [VoiceTeam](https://voiceteam.ir), the music notes button opens the
bot's controls: search, play in your channel, queue, pause, next and stop. Two kinds of people get them:

- **DJs**: anyone with a server group named `DJ` (`🎧 DJ` works too). No account needed: the app proves
  who you are by signing a challenge with your TeamSpeak identity, and the website checks the role on
  the server. DJs start the bot in the channel they are in.
- **The owner**, by signing in once through the browser. The token is kept in the OS keychain.

Everyone else gets buttons for the bot's chat commands, if the owner allows those. `DUSKHOPE_SITE`
points the app at another copy of the website, for development.

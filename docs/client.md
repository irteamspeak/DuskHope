# Client

## Language

The app speaks English and Persian. It starts in the language of the system; change it at the top of the
connect screen, or under the gear next to your name. In Persian the whole window runs from right to left.

## Voice

Voice activation is the default. For push-to-talk, pick it under the gear next to your name, then hold
`` ` `` in the client window.

Under the same gear:

- **Reduce background noise** and **Cancel echo** clean up your microphone. Both are on. Turn the first
  off to send music through the microphone. They use [`sonora`](https://crates.io/crates/sonora), a Rust
  version of WebRTC's audio processing.
- **Devices**: which microphone and speakers to use. While the chosen one is not plugged in, the system's
  own choice stands in for it. Not on Android, which picks a connected headset by itself.

Click a person to change how loud you hear them, up to 200%. The app remembers it by server and name.

You hear a short sound when you come into a channel, and others when somebody comes into yours or leaves
it. Deafen turns them off too.

## Notifications

While you are in another app, you get a notification when somebody writes or pokes you, when somebody comes into your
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

## TeamSpeak servers

The client can also join a **TeamSpeak 3** server: enter its address like any other, and the client finds
out which kind it is. When TeamSpeak and DuskHope run on the same machine, the plain address means
TeamSpeak, so add DuskHope's port (`host:7878`) for the other one. Channels (with sub-channels), users, channel
chat and voice work; file sharing is not available there. It uses the unofficial
[`tsclientlib`](https://github.com/ReSpeak/tsclientlib) implementation, so a TeamSpeak update could
break it.

- **Private messages and pokes**: click a person. A poke is a short message (100 characters at most) that
  makes a sound on their side. Private chats are listed above the channels and are gone when you disconnect.
- **Channels with a password** have a lock. The app asks for the password and remembers it until you
  disconnect.

If you have the server's privilege ("admin") key, connect and press *Admin key* above the chat: the
server puts you in the key's group. The key is not stored. The group belongs to your TeamSpeak identity,
so keep its file.

A TeamSpeak identity is created on first use and stored next to the saved connections
(`ts_identity.json` in the config dir); servers that require a high identity security level may need it
upgraded.

## Chat

- **Reply** with the arrow next to a message, or from its menu (right click, or hold it on a phone). The
  reply starts with a quote (`> Ali: …`), so people with TeamSpeak's own client can read it too.
- **Pictures** shared on a DuskHope server show up in the chat. For a link to a picture there is a button,
  because the site it is on sees your internet address once the picture is loaded.
- **History**: a DuskHope server gives you the last messages of a channel when you enter it. TeamSpeak
  servers keep none.
- **Away**: click your own name to tell the others that you are away, and why. It also mutes you until you
  are back.

## Invite links

The button next to the server's name copies a link like `duskhope://join?address=example.com&channel=5`. It
never contains a password. Opening it brings people to that channel if they have saved the server, and
otherwise fills in the connect screen, where they press Connect themselves. TeamSpeak's `ts3server://` links
work too when pasted as the address.

Many chat apps only make `https://` links clickable, so people may have to copy the link and paste it where
the address goes. On macOS it always has to be pasted.

## Staying around

Behind the gear, also on the connect screen:

- **Reconnect to the last server** when the app opens, unless you had left that server yourself. It tries for
  about a minute.
- **Start with the computer**, in the background.
- **Closing the window keeps it running** in the system tray. Where there is no tray, closing still quits.

Opening the app a second time shows the window that is already there. For two at once, give the second its own
`DUSKHOPE_CONFIG_DIR`.

## Passwords and files

Saved passwords are in the system's own store: Keychain, Credential Manager, Secret Service, or on Android
encrypted with a key from its keystore. On DuskHope servers, the paper clip next to the message box shares a
file, on Android too.

## New versions

When it starts, the app asks GitHub for the newest version, and the connect screen links to it if it is newer
than yours. The request says nothing about you beyond what any visit to a web page does.

## Music bot

On TeamSpeak servers hosted by [VoiceTeam](https://voiceteam.ir), the music notes button opens the
bot's controls: search, play in your channel, queue, pause, next and stop. Two kinds of people get them:

- **DJs**: anyone with a server group named `DJ` (`🎧 DJ` works too). No account needed: the app proves
  who you are by signing a challenge with your TeamSpeak identity, and the website checks the role on
  the server. DJs start the bot in the channel they are in.
- **The owner**, by signing in once through the browser. The token is kept in the OS keychain.

Everyone else gets buttons for the bot's chat commands while it is in their channel. The app always
starts the bot with chat commands on; one started from the website may have them off. `DUSKHOPE_SITE`
points the app at another copy of the website, for development.

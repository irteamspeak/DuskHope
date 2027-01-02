# Client

## Language

The app speaks English and Persian. It starts in the language of the system; change it in the
settings, behind the globe: **Language and app**. In Persian the whole window runs from right to left.

## The screens

The first one greets you with your name. **Change name** also changes it in your saved connections, except where you
have an account, as that belongs to the name. A click on a server goes there; its three dots, which show under the
pointer, have its address, name, passwords and *Remove*; *Save* keeps your changes without going there. A click on
the face there gives the server another one, which only you see. Without that it shows the server's own picture, if it
has one and you have been there since. For another server, type its address in the box.

While connected, the channels are on the left and yours is large and orange, with everybody in it: closed eyes are a
muted microphone, a dark face with an open mouth is talking. A click on another channel goes there, and its three dots
show who is in it. The arrow in the mute button lists every microphone, the one in the headphones button every speaker,
and a click on one switches to it. At the bottom left are the soundboard, the music, your account or the admin key, and
the settings.

On a phone your channel is on top and the others are below it. The round button at the bottom right opens the chat and
counts what is new. The three dots at the top have everything else: camera, sharing, sounds, music, invite link,
account and settings.

## Settings

The button with the two sliders opens the settings. They take the whole window; a
running call goes on behind them. Every change counts at once and is kept, also for the next connection.
The arrow at the top, Esc, or Android's back button leads back. Ctrl+comma (Cmd+comma on a Mac) opens them too, where
you left them. The version of the app is under **About**.

Under **Language and app**, *Look* makes the app dark, light, or like the system. It is dark until you choose. What the
app shows over games is always dark.

Under **Voice and sound**, on a computer, *Microphone and camera access* shows whether the system lets DuskHope use them, and
**Check microphone** and **Check camera** have a Mac ask you if it did not yet. If one is blocked, **Open settings** leads to the right page of
Windows or macOS. During a call the app warns you if the microphone is blocked, because then nobody hears you.

They are in `settings.json` in the app's config folder. If one value there can't be read, only that one goes
back to its default.

## Your avatar

Under **Your avatar** in the settings, or with a click on the face on the first screen, you make your own: body, eyes, mouth,
what is on its head, pose and pattern, with colors from the list or any other one. The drawings are the same as on
voiceteam.ir. **Surprise me** draws one at random.

Nothing changes before you press **Save**, and **Cancel** goes back to the one you had. On DuskHope servers from 0.9.1 on everybody
sees it at once, whether you have an account or not, and its mouth moves while you talk. On older ones, from 0.9.0 on, others see a
still picture of it, if you have an account there. On TeamSpeak only you see it. A picture that you chose on a server stays until you press
*Use this one here too*.

## Servers on the first screen

Every saved server has a face of its own, which sleeps while the server does not answer. Beside it is how many people are
online, for DuskHope servers from 0.9.1 on. For older ones and for TeamSpeak it only says *Online*: TeamSpeak tells nobody how many
there are before they join. The app asks every 45 seconds while you look at this screen, and older servers every 10 minutes. It sends
the saved password along only to a server that it already knows.

## Voice

Voice activation is the default. How loud you have to be follows the background noise by itself: it is about
11 dB above it, goes down within a second when it gets quieter, and up by 3 dB a second. It only knows how loud something
is, so a door or a keyboard can still open the microphone. To set it by hand, turn off **Set the marker
automatically** in the settings under **Voice and sound**. Whoever had moved the marker before 0.9.3 keeps theirs.

For push-to-talk, pick it in the settings under **Voice and sound**, then
hold `` ` `` in the client window, whatever you clicked last. Only behind a text that you are writing it is a character.

**Keys that work in games too**, in the same place, are for while another app is in front: one to hold for
push-to-talk, one that mutes the microphone and one that deafens. An F key can be used alone, a letter or
number needs Ctrl, Alt or Cmd with it. While connected, the key works only for DuskHope. Not on Android.
On Linux with Wayland the desktop has the last word: it may ask you first, and lets you change the keys in its
own settings. Some desktops don't let apps have such keys at all; the app then says so.

How long the app waits before it plays somebody's voice depends on how evenly it arrives: 40 ms on a good
connection, up to 400 ms on a bad one, and less again once it gets better.

On a DuskHope server your voice, and that of the others on its way to you, also fits itself to the connection. Where
packets get lost, everything is sent twice. Where little gets through, there is a light version that needs about
12 kbit/s in each direction while one person speaks, all included. It sounds duller. Those with a good connection go
on hearing everybody else as before.

In the same place:

- **Reduce background noise** and **Cancel echo** clean up your microphone. Both are on. Turn the first
  off to send music through the microphone. They use [`sonora`](https://crates.io/crates/sonora), a Rust
  version of WebRTC's audio processing. Only what DuskHope itself plays is known to it: the sound of a game or
  of another app still reaches your microphone. The echo may come up to about a second late, as it does with
  televisions and wireless speakers.
- **Devices**: which microphone and speakers to use. On a Mac, **Automatic** takes the computer's own microphone
  when your headphones would otherwise be both: wireless ones sound like a telephone as soon as their
  microphone is on. **System default** uses what the system says, whatever it is. Which device that is right now is in brackets behind both. While the chosen one is not plugged in, the system's
  own choice stands in for it. Not on Android, which picks a connected headset by itself.
- **Hear people from different sides** gives everyone in your channel their own place from left to right.
  It needs headphones and is off at first.

Closed eyes show who has muted their microphone, or a crossed out microphone if they have a picture. A crossed out ear
is somebody who hears nobody.
Sounds from the soundboard still go out while you are muted; on TeamSpeak you count as not muted while one
plays and for a few seconds after, because its server drops all sound of those who are muted.

On TeamSpeak servers there are more signs, all of them in words in the menu of the person:

- a red dot: they are recording. The chat also says so when somebody in your channel starts, or when you
  come in while they do.
- a crossed out circle: they can't speak here, because the channel needs more talk power than they have. A
  hand: they asked for it. A microphone: somebody let them speak.
- a megaphone for priority speakers, a star for channel commanders.

Where you can't speak yourself, a notice above the chat says so, with a button to ask. Those who
may let others speak see the request in the chat, and do it from the menu of the person.

The app makes quiet voices louder by itself, up to 18 dB: yours before it is sent, and those of others when you hear them,
whatever program they use. It leaves the music bot as it is. Screams and loud sounds from a soundboard are turned down within a
few milliseconds, to about the loudness of somebody who speaks up.

Click a person to change how loud you hear them, up to 200%. The app remembers it by server and name.

You hear a short sound when you come into a channel, and others when somebody comes into yours or leaves
it. Deafen turns them off too.

## Over games

**Show who is talking over other windows**, in the settings under **In games**, lists who is talking in the corner of the screen
while you are in another window. It can't be clicked and never takes the keyboard. After turning it on, open
the app again. A game that takes the whole screen for itself ("exclusive fullscreen") covers it: use its
"borderless window" mode. Not on Android, nor on Wayland, where no window may choose its place.

## Sharing the screen and the camera

On DuskHope and TeamSpeak 6 servers, the button with the screen next to *Mute* shares a screen or a window with your channel.
The one with the camera next to it turns your camera on, on computers but not yet on phones; both can be on at the
same time. A Mac asks you the first time. The camera only runs while somebody watches, and **See yourself**
shows you your picture, mirrored as in a selfie. The others see it the right way round, so they can read what you hold up. If Windows does not allow it, turn on *Let desktop apps access your camera* in its privacy settings:
[the settings](#settings) show whether it does, and open them.
Some new laptops have cameras that Linux only offers through libcamera; those are not found yet.
The dialog shows how each screen and window looks right now. Click one, then **Share**, or double-click it. These
previews stay on your computer. A minimized window has none, and on Wayland and Android the system's own dialog
asks instead.
While you share, a notice above the chat says so and how many are watching, and has the button to stop.
Changing the channel or leaving also stops it. Nothing is sent while nobody watches.

**Share what the computer plays too**, in the same dialog, sends the sound of all apps except DuskHope, so nobody
hears themselves. It works on Windows 10 (version 2004 or newer), macOS 13 or newer, and Linux with
PipeWire or PulseAudio; on Android and older systems only the picture is shared. Those who watch can turn it off with the speaker button on the picture. Server and
viewers need DuskHope 0.4.0 or newer.

Whoever shares has a small screen at their face. Click it, or **Watch** above the chat, to see it; the
button with the corners, or a double click, gives it the whole window.

On **TeamSpeak 6** the pictures go straight from whoever shares to everyone who watches, not through the server:

* They can find out each other's IP address. TeamSpeak's own app does it the same way.
* Whoever shares sends them once for each viewer, so five viewers need five times the upload.
* Behind some routers and with some mobile providers no direct connection is possible. The app says so then. To
  find out how it can be reached from outside, it asks `stun.cloudflare.com` and `stun.l.google.com` when somebody
  shares to, or watches, somebody else.
* For now, only people who use DuskHope can watch what you share: others reported that TeamSpeak's own app can crash
  from pictures that another program made.

TeamSpeak 3 has no video.

On **Android** the same button shares the screen. Android asks you each time, and lets you choose a single app
instead where it can. Everything on the screen is seen by those who watch, notifications too. It goes on while
you are in other apps, and ends when you stop it in DuskHope or in Android's own menu.

The picture has up to 1920×1080 pixels, 15 times per second, and adapts to the slower one of your connection
and what the server allows. On Linux with Wayland, the desktop asks you what to share. That needs PipeWire
and a desktop portal, which the common desktops have. On a Mac, allow
DuskHope to record the screen in the System Settings first; a shared window is shown there without the mouse
pointer. TeamSpeak 3 servers have nothing like it, so the button is not there.

On Windows, macOS and Android the graphics card makes the video if it can, so that it takes less from a game.
The app tries it out first, and leaves it to the processor if anything is wrong. On Linux it is always the processor.

## Notifications

While you are in another app, you get a notification when somebody writes or pokes you, when somebody comes into your
channel, and when the connection is lost. The first two can be turned off in the settings.
A new one replaces the last of its kind. They need a running call: nothing is sent to a phone or computer
that is not connected.

On Android the call, voice included, goes on while another app is in front or the screen is off, and a
notification shows that you are connected. Swiping the app away ends the call.

## Accounts, roles and channels on DuskHope servers

- **Account**: press the button with the person at the bottom left (*Account*) and choose a password. From then on nobody else can use your
  name on that server. The app saves the password like the others.
- **Delete your account**: *Account → Delete my account*, on servers from 0.9.1 on. Your picture goes with it, and so do the
  messages, files and reactions that you sent with the account. What you wrote before you had one stays, and so do bans and what others reported about you.
- **Roles**: guest (no account), member, moderator and admin. Moderators can move, kick and ban; admins can
  also add, change and delete channels, give roles and delete accounts. Nobody can do that to someone of
  their own role or above. The first admin is made with the server's admin key, see
  [server.md](server.md#accounts-and-roles). Whoever has no account gets one with it: the app makes up a password and
  saves it. To sign in on another device, choose your own under *Account*.
- **DJ**: whoever has an account can also be a DJ, whatever their role. Admins choose them in the menu of a person or
  under *Members and bans*, also themselves. Only DJs control the [music](#music).
- **Channels**: right click one, or press its three dots; yours has them next to its large name. A channel is open to everyone, to members, to
  moderators, or only to the people you choose. The first one is always open, because everyone starts there.
  Channels can be inside others, up to four deep: pick **Inside of** when you edit one, or *Add a channel inside*.
  Everyone may enter a channel that is open to them, whatever it is inside of. Deleting one deletes those inside it.
- **The server's name**: click it, then *Rename the server*. From 0.9.0 on, on both sides.
- **Pictures**: click your own face, then *Choose a picture*. You need an account for that. The app cuts out the middle,
  makes it small, and leaves out everything else that was in the file, like the place where a photo was taken. Admins choose
  a banner for the server after a click on its name: it is three times as wide as it is high. From 0.9.2 on, on both sides,
  *Choose a picture* in the same place gives it a small round one, which everybody sees in their list of servers. Moderators can take away
  the pictures of others. [Your avatar](#your-avatar) is there without choosing a picture.
- **Private messages and pokes**: click a person. The server passes them on and does not keep them, so they are gone once
  you disconnect. They are encrypted on their way, but whoever runs the server could read them there.
- **Sound quality** of a channel, when you edit it: *Low* takes half the data, *High* is for singing and instruments. It is
  how everybody in the channel sends their voice, if their app is new enough. On a slow connection the app still takes less.
- **Idle people**: one channel can be the place for those who do nothing. Edit it, turn on *Move them to this channel*, and
  choose after how long. Talking, writing, sharing and watching a screen all count as doing something, and so
  does a microphone that is always open. It can't be the first channel, and people who may not enter it stay where they are.
- Pictures, private messages, pokes, sound quality and idle people need 0.9.0 or newer, on both sides.
- **Move, kick and ban**: click a person. *Members and bans*, under *Account*, is where bans are lifted.
- **Block**: click a person, or open the menu of their message. You no longer hear them or see what they write, and their private
  messages and pokes don't reach you. They are not told. It holds for one server and on this device, for their account
  name, or on TeamSpeak for their identity. *Settings → App → Blocked people* takes it back. The list of files still shows theirs.
- **Report**: in the same menus. Say what is wrong; what they wrote is sent along. On DuskHope servers from 0.9.1 on, moderators
  and admins find it under *Members and bans*, with your name. Nobody sees a report about somebody of their own role or above, except admins.
  On TeamSpeak it becomes a complaint, for which the server has to give you the permission.

When the connection breaks, or you go from Wi-Fi to mobile data, the app connects again by itself and you
stay in your channel. It gives up after a while and says so.

## Soundboard

Open it with **Sounds** at the bottom left. Drop audio files on it, or use **+** (MP3, WAV, OGG,
FLAC, M4A, AAC; up to 2 minutes each), click one to play it to everyone in your channel, click again to
stop. Hover a sound to preview it privately, mark it as a favorite or edit it: its name, emoji, volume,
the part to play, and a hotkey. Hotkeys work while another app is in front, but only while connected;
on Wayland the desktop may ask you first. Sounds are mixed into your own voice stream, so they need no server support and
work on TeamSpeak servers too. They play even while your microphone is muted, push-to-talk is up, or
there is no microphone. Files are copied to `sounds/` in the config dir.

The soundboard and the music can both be open: in a window one is above the other, or beside it where that would be too
low. On a phone one of them is there at a time, and the switch at the top leads to the other.

The **VoiceTeam** tab has the sounds published on
[voiceteam.ir/soundboard](https://voiceteam.ir/soundboard): search, filter by category, play or preview,
no account needed. A sound is downloaded the first time you use it (3 MB at most, checked against the
site's hash) into `site-sounds/` in the config dir, which is capped at 100 MB; downloaded sounds still
play when the site can't be reached. Sounds removed from the site are deleted on the next list refresh.

## TeamSpeak servers

The client can also join a **TeamSpeak 3** server: enter its address like any other, and the client finds
out which kind it is. When TeamSpeak and DuskHope run on the same machine, the plain address means
TeamSpeak, so add DuskHope's port (`host:7878`) for the other one, or give the domain
[a record](server.md#an-address-without-a-port) that says it is DuskHope. Channels (with sub-channels), users, channel
chat, voice and files work. It uses the unofficial
[`tsclientlib`](https://github.com/ReSpeak/tsclientlib) implementation, so a TeamSpeak update could
break it.

- **Private messages and pokes**: click a person. A poke is a short message (100 characters at most) that
  makes a sound on their side. Private chats are listed above the messages. Write to somebody again to
  see your earlier messages.
- **Channels with a password** have a lock. The app asks for the password and remembers it until you
  disconnect.
- **Pictures and icons**: people's pictures and the icons of groups, channels and the server are shown; click
  a person for all their groups, and the picture there to see it large. They are loaded as they come into
  view and kept in the cache folder (50 MB at most). Your own picture has to be set in TeamSpeak's client.

- **Managing**: the same menus add, change and delete channels, move, kick and ban people, and give groups.
  You see what your permissions allow, as far as the server tells; for the rest it answers with a refusal.
- **Bans**: under *Admin key* (the key at the bottom left), if you may see them. TeamSpeak has up to three entries for one
  ban (address, identity, myTeamSpeak account); the app shows them as one and lifts them together. After several
  quick attempts to come back the server refuses an address for a few minutes, with or without a ban.

If you have the server's privilege ("admin") key, connect and press the key at the bottom left: the
server puts you in the key's group. The key is not stored. The group belongs to your TeamSpeak identity,
so keep its file.

A TeamSpeak identity is created on first use and stored next to the saved connections
(`ts_identity.json` in the config dir); servers that require a high identity security level may need it
upgraded.

## Chat

- **Reply** with the arrow next to a message, or from its menu (right click, or hold it on a phone). The
  reply starts with a quote (`> Ali: …`), so people with TeamSpeak's own client can read it too.
- **Change, delete, react**, on DuskHope servers: in the menu of the message. You can change what you wrote, and
  delete it together with its file; moderators and admins can delete anybody's. Without an account, a message is
  yours only until you disconnect. Click a reaction to add yours or take it back.
- **Formatting**: `**bold**`, `*italic*`, `++underlined++`, `~~struck out~~`, `` `code` `` and
  `[name](https://…)`. Ctrl+B and Ctrl+I mark what is selected. Headings (`# `), quotes (`> `), lists and code
  blocks are shown too, and so is BBCode like `[b]bold[/b]` or `[color=red]…[/color]`. To a TeamSpeak server the
  app sends BBCode, which TeamSpeak 3 and 6 (since 6.0.0-beta4) both understand; what BBCode has no mark for,
  like code, goes as typed. Bot commands (`!…`) are never changed. A link always shows the address it opens.
- **Pictures** shared in a channel show up in the chat. For a link to a picture there is a button,
  because the site it is on sees your internet address once the picture is loaded.
- **History**: a DuskHope server gives you the last messages of a channel when you enter it. TeamSpeak
  servers keep none, so the app saves what it sees there on your device: up to 1,000 messages of every
  channel and person, not encrypted. What was written while you were away is not in it. Under *Settings →
  App* you can turn this off and delete everything saved.
- **Search** with the magnifier above the chat, or Ctrl+F. It looks in the open chat only: on DuskHope
  servers in all that the server keeps of the channel, elsewhere in what the app has of it. It finds messages, names of people and of files. Every word has to be there, in any order. Persian is
  found however it was typed: ي or ی, with or without half-space and diacritics, and with any digits. Click a
  result to see it in the chat; Enter goes to the next older one, and Esc closes the search.
- **Away**: click your own name to tell the others that you are away, and why. It also mutes you until you
  are back.

## Servers and names

At the first start the app asks for your name, which every server sees from then on. **+ Add a server** takes an
address or an invite link, and the server's password if it has one. Two more fields are for this server only, and may
stay empty: another name for you, and what the server is called in your list. Without the second you see the name that
the server has itself, and if it has none its address.

## Invite links

The button with the person and the plus, next to the server's name, copies a link like
`https://voiceteam.ir/open#address=example.com&channel=5`. It never contains a password. On Android it opens
the app straight away; elsewhere the page has a button for that, and offers the app to those who don't have
it. The part after the `#` stays in the browser, so the website does not learn where people are invited to.

Opening it brings people to that channel if they have saved the server, and
otherwise fills in a form, where they press Join themselves. An invite can also be pasted as
the address, as can `duskhope://` and TeamSpeak's `ts3server://` links. On macOS it always has to be pasted.

## Staying around

In the settings under **App**:

- **Reconnect to the last server** when the app opens, unless you had left that server yourself. It tries for
  about a minute.
- **Start with the computer**, in the background.
- **Closing the window keeps it running** in the system tray. Where there is no tray, closing still quits.

Opening the app a second time shows the window that is already there. For two at once, give the second its own
`DUSKHOPE_CONFIG_DIR`.

## When something goes wrong

**Copy the report**, in the settings under **About**, puts the end of the app's log on the clipboard, of this time and
of the time before. If the app crashed, it says where, unless the system or a driver ended it: then the log just
stops. Server addresses can be in it, but no passwords and no chat. The app sends it to nobody. The files are `log.txt`
and `log-before.txt` in the config folder, up to 512 KB each.

## Files

The paper clip next to the message box shares files with the channel you are in. On a computer you can also drop
them onto the window (not under Wayland, which our window library doesn't support for this). The others see the
file in the chat, and the button above the chat lists everything shared in the channel, also after the server was
restarted. There you can delete your own files, and moderators and admins anybody's.

A picture that you copied, like a screenshot, goes into the message with Ctrl+V (Cmd+V on a Mac). It waits above the
message box until you send it, and the X on it puts it away. On a Mac and on Linux that works with copied files too; on Windows
drop those onto the window.

On TeamSpeak servers these are the channel's own files, and TeamSpeak's own client shows ours as a download too:

- The server decides who may send files. By default guests may not: they need the permission
  `i_ft_file_upload_power`.
- Files go through a port of their own (TCP 30033 unless the server is set up differently), which has to be
  reachable.
- A file with a name that is taken gets a number: `photo (2).jpg`.
- What TeamSpeak 5 and 6 attach with *their* paper clip is stored at TeamSpeak's own cloud and can't be opened
  here. Files in the channel's file browser can.

## Passwords

Saved passwords are in the system's own store: Keychain, Credential Manager, Secret Service, or on Android
encrypted with a key from its keystore.

## New versions

The app asks voiceteam.ir for the newest version when it starts and every six hours, and gets it from there. Only if
voiceteam.ir does not answer, or the download fails, does it go to GitHub. The requests say nothing about you beyond
what any visit to a web page does.

On Windows, macOS (Apple Silicon) and Linux (x64) it then downloads the new version by itself, but not during a
call unless you ask for it. When it is ready, the first screen, the channel list and **About** offer to restart.
Nothing is installed before you click that. If you were in a call, the app goes back to that server.

On a Mac, an app that still is where it was downloaded can't be changed there. The new version is then put into
Applications, in place of an older DuskHope if there is one, and starts from there. You can delete the downloaded one.

It only installs what was signed with DuskHope's key. Where that is not possible, the same places link to
the download page instead:

- on Android, where the link is the APK itself. An app from Google Play does not ask, as Play updates it,
- if you may not change the folder that the app is in,
- if you built the app yourself, for another system or without optimizations.

On a Mac the system may ask for the microphone and the screen again after an update, because the app has no
certificate from Apple.

## Music

DuskHope servers hosted by [VoiceTeam](https://voiceteam.ir) on a plan with music have a bot of their own. The button
with the music notes opens its panel, which everyone can look at: what plays, what comes next, and a volume that is only
for you.

DJs also get the controls: play, pause, back, next, a place in the song, shuffle, and repeat of the queue or of one
song. A click on a song in the queue plays it, and its handle or arrows move it. *Add songs* takes

- the audio files that were shared in the chat (MP3, M4A, AAC, FLAC, Ogg Vorbis and WAV),
- a direct HTTPS link to such a file,
- and what the search finds by name.

A click puts a song at the end, and its play button plays it at once. *Playlists* keeps the queue under a name on the
server, for all its DJs. The bot plays in one channel at a time; *Bring the bot here* moves it to yours. It waits
while nobody is there to listen, and leaves after 20 minutes without music.

The owner of the server needs no DJ role: *Sign in with the browser* in the panel, with their account at voiceteam.ir, gives
them the search, the queue and the controls, as on [TeamSpeak servers](#music-bot-on-teamspeak-servers). That works on older
servers too.

From 0.9.3 on, the owner has the same bot on the server's music and soundboard pages at voiceteam.ir: the same queue, and a short
sound from there stops the song for as long as it takes. There the owner can also let everybody in the channel control it
with chat commands such as `!play`. On older servers the website sends another bot, which this panel does not control.

People with an app from before 0.8.1 hear the bot like anybody else, but have no panel.

## Music bot on TeamSpeak servers

On TeamSpeak servers hosted by [VoiceTeam](https://voiceteam.ir), the music notes button opens the
bot's controls: search, play in your channel, queue, pause, next and stop. Drag a waiting song by its handle to
move it, or use the arrows that show when the pointer is on it. Two kinds of people get them:

- **DJs**: anyone with a server group named `DJ` (`🎧 DJ` works too). No account needed: the app proves
  who you are by signing a challenge with your TeamSpeak identity, and the website checks the role on
  the server. DJs start the bot in the channel they are in.
- **The owner**, by signing in once through the browser. The token is kept in the OS keychain.

Everyone else gets buttons for the bot's chat commands while it is in their channel. The app always
starts the bot with chat commands on; one started from the website may have them off. `DUSKHOPE_SITE`
points the app at another copy of the website, for development.

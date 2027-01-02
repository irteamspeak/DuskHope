# Server

Linux, with Docker. The [README](../README.md#run-a-server) has the install and update commands.

## Settings

`server.sh install` writes `.env`: `DUSKHOPE_CHANNELS` (comma separated, everyone starts in the first)
and `DUSKHOPE_PASSWORD`. After editing it, run `docker compose up -d`. Shared files and the server
certificate live in a Docker volume and survive updates.

`DUSKHOPE_NAME` (or `--name`) is what the server is called in the app, for people who gave it no name of their own.
Without it they see its address. Once an admin renames the server in the app, that name counts, also after a restart.

Without Docker: `cargo run --release -p duskhope-server`. `--help` lists every option. The server runs
one UDP socket per CPU core (`SO_REUSEPORT`).

## An address without a port

The client tries port 7878 when the address has none. For a server on another port, give the domain an SRV
record, and people only type `voice.example.com`:

```
_duskhope._tcp.voice.example.com.  SRV  0 0 9001 voice.example.com.
```

The port is for both TCP and UDP. Clients that know these records (0.8.4 and later) follow them; older ones still
need `voice.example.com:9001`, which keeps working in all of them. The record also says that the domain means
DuskHope where a TeamSpeak server runs on the same machine. The certificate is checked against the domain that
was typed, not the one the record points to.

When the computer's own DNS has no answer, the client asks Cloudflare, Google and Shecan, and after that goes where the
server was the last time (`places` in its config dir). It knows the IP address of `*.voiceteam.ir` and goes there without
asking; only the port is looked up if it was not typed. DNS counts again if nothing answers there.

## Updates

`./server.sh update` installs the newest `v*` release (`main` until there is one), unless the server
already runs something newer. `./server.sh rollback` goes back to the version before it. An update
disconnects users, who then reconnect.

With `./server.sh auto on`, cron checks every 15 minutes and installs a new `v*` release (never
unreleased commits) once nobody has been connected for 10 minutes. A release that fails to start is
rolled back and not retried. See `update.log`; `./server.sh auto off` turns it off.

## Password

`DUSKHOPE_PASSWORD` (or `--password`) sets it, e.g.
`DUSKHOPE_PASSWORD=your-secret docker compose up -d`. Without one the server generates a password,
keeps it in `--tls-dir` and prints it at startup (`docker compose logs duskhope`). For a server anyone
may join, set `DUSKHOPE_OPEN=true` (or pass `--open`). Ten wrong passwords from one address block it
for a minute. Clients save the password in the OS keychain (Keychain / Credential Manager / Secret
Service), never in a plain file.

Apps from 0.9.1 on show how many people are online before they join. The server says so to whoever could come in: with a password, only
to those who have it. A wrong one counts like a wrong one at the door.

## Accounts and roles

Anyone may make an account for their name in the app, up to 5,000 accounts. Passwords are stored as
Argon2id hashes in `roster.json` in `--tls-dir` (`/data/tls` in Docker), together with roles, bans and the
channels. Keep that directory when you move the server.

Until there is an admin, the server prints an **admin key** at startup and keeps it in the file `admin-key`
in the same directory. Enter it in the app under *Account*: that also makes an account for your name, if you have none. It works once.

- After an admin has changed the channels in the app, `roster.json` decides, not `DUSKHOPE_CHANNELS`.
- A ban holds for the account, if there is one, and for the internet address. So it also keeps out others
  behind the same address, except moderators and admins.
- Whoever has an account can delete it in the app. Their messages, files, reactions and picture go with it. If the only admin does,
  the server prints an admin key again at its next start.
- Reports about people are in `roster.json`, too: 200 at most, and 10 from one person, until a moderator deals with them.
- People who can't enter a channel still see that it exists and who is in it, but not its chat or files.

## Connections

Clients ping every 3 seconds; one that sends nothing for 30 seconds (`--idle-secs`) is disconnected. At
most 256 connections, 32 from one address, may be open without having logged in. The place of someone whose
connection broke is kept for a short while, so that they can go on where they were.

`DUSKHOPE_MAX_USERS` (or `--max-users`) says how many people may be connected at the same time. Without it, or with
`0`, there is no limit. On a full server the app says so. Admins always get in, and so does somebody whose connection
broke a moment ago. The music bot takes no place. Until there is an admin, a full server keeps out whoever has the
admin key, too: raise the limit or restart the server then.

## Shared files

One file may be 512 MiB (`--max-file-mib`) and all of them 10 GiB (`--max-storage-mib`); further
uploads are refused. The newest 1000 files are listed at login, also after a restart: `file-list.json` in the
files directory (`/data/files` in Docker) says what they are. Whoever shared a file can delete it in the app, and so
can moderators and admins. That frees the space, and so does deleting the channel.

The pictures of accounts and of the server are not among them. They are in `looks` in `--tls-dir`, small (100 KiB, a banner
400 KiB), and may take 64 MiB together.

Files from before version 0.4.0 are not in the list, but still count. Delete those by hand and restart to free the space.

## Music

Servers hosted by [VoiceTeam](https://voiceteam.ir) can have a music bot that DJs call into their channel
([how it is used](client.md#music)). VoiceTeam gives each of its servers a key, and the server asks there every few
minutes whether its plan has music. The search for songs is there, too. It also asks there what the owner wants from the bot on
the website, and says what the bot does: what plays, what waits, and, if the owner turned chat commands on, the messages in
its channel that begin with `!`. A server that you run yourself has no music bot.

A song may be 100 MiB, and 200 can wait. It is read from the disk while it plays, so a long one takes no more memory; one
from a link is in the files folder until it is over. The bot sends each listener about 100 kbit/s, or about 20 to those with a slow
connection. The server fetches links itself, takes only HTTPS, and nothing that leads into private networks. Each song
is read in a process of its own, so a broken file can't stop the server. The playlists are in `music.json` in
`--tls-dir`, readable only by the server's user.

## Shared screens

People can show their screen to others in their channel. The server passes the pictures on as they come: it
does not look into them and stores nothing. This takes far more internet than voice: up to 4000 kbit/s
(`DUSKHOPE_VIDEO_KBPS` or `--video-kbps`) from whoever shares, and as much again to everyone who watches.
Usually it is much less, and nothing while nobody watches or nothing on the screen changes. `0` turns it off.
Four people can share in a channel at the same time, and 64 can watch each of them. Whoever has a slow
connection sees fewer pictures; the others and the voice are not held up.

`DUSKHOPE_VIDEO_TOTAL_KBPS` (or `--video-total-kbps`) limits what goes to all viewers of the server together. When they
need more, those who share send less, so everybody goes on seeing something, but less sharp. One viewer counts as
150 kbit/s at least; when there is no room for another, the app says that too many people are watching. `0`, the default,
is no limit. Voice, files and what the server receives do not count.

## Chat history

People who enter a channel are sent its last 200 messages. `DUSKHOPE_HISTORY` (or `--history`) sets another
number; `0` keeps none and deletes what was stored. The server keeps 10,000 messages of each channel for
searching, or as many as `DUSKHOPE_OLDER` (`--older`) says.

They are stored unencrypted in `chat-log` in the files directory, readable only by the server's user, and are there
again after a restart. Versions before 0.4.0 used `chat-history`, which is taken over once. A message that was deleted
or changed can't be seen by anybody any more, but its old text stays in the file until the server tidies it up, at the
latest when it is restarted. A channel that is renamed in the app keeps its history; one that is renamed in
`DUSKHOPE_CHANNELS` loses it.

## TLS

Control and file connections run over TLS 1.2/1.3 (rustls); the per-session voice key is delivered
inside it.

* **Self-hosted default:** the server generates a self-signed certificate in `--tls-dir` (`/data/tls`
  in Docker) and logs its SHA-256 fingerprint. Clients pin it on first use and refuse the connection if
  it ever changes, also when the name then points to another IP address (`known_hosts` in the client
  config dir).
* **Real certificate:** pass `--tls-cert fullchain.pem --tls-key privkey.pem` (e.g. Let's Encrypt).
  Clients then verify it against public CAs, no pinning needed.

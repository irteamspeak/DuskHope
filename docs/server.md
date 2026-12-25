# Server

Linux, with Docker. The [README](../README.md#run-a-server) has the install and update commands.

## Settings

`server.sh install` writes `.env`: `DUSKHOPE_CHANNELS` (comma separated, everyone starts in the first)
and `DUSKHOPE_PASSWORD`. After editing it, run `docker compose up -d`. Shared files and the server
certificate live in a Docker volume and survive updates.

Without Docker: `cargo run --release -p duskhope-server`. `--help` lists every option. The server runs
one UDP socket per CPU core (`SO_REUSEPORT`).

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

## Connections

Clients ping every 3 seconds; one that sends nothing for 30 seconds (`--idle-secs`) is disconnected. At
most 256 connections, 32 from one address, may be open without having logged in.

## Shared files

One file may be 512 MiB (`--max-file-mib`) and all of them 10 GiB (`--max-storage-mib`); further
uploads are refused. The newest 1000 files are listed at login. Files stay on disk after a restart and still count, though they are no longer
listed: delete them from the files directory (`/data/files` in Docker) and restart to free the space.

## Chat history

The server keeps the last 200 messages of each channel and sends them to people who enter it. They are
stored unencrypted in `chat-history` in the files directory, readable only by the server's user, and are
there again after a restart. `DUSKHOPE_HISTORY` (or `--history`) sets another number; `0` keeps none and
deletes what was stored. History belongs to a channel's name, so it is lost to a channel that is renamed.

## TLS

Control and file connections run over TLS 1.2/1.3 (rustls); the per-session voice key is delivered
inside it.

* **Self-hosted default:** the server generates a self-signed certificate in `--tls-dir` (`/data/tls`
  in Docker) and logs its SHA-256 fingerprint. Clients pin it on first use and refuse the connection if
  it ever changes, also when the name then points to another IP address (`known_hosts` in the client
  config dir).
* **Real certificate:** pass `--tls-cert fullchain.pem --tls-key privkey.pem` (e.g. Let's Encrypt).
  Clients then verify it against public CAs, no pinning needed.

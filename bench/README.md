# Server benchmark: DuskHope against TeamSpeak 3

```bash
bench/run.sh                     # by default 5 runs of every scenario, about 45 minutes
REPS=1 SECS=10 bench/run.sh      # quick look
python3 bench/chart.py bench/2026-12-26   # redraw docs/benchmark.svg from recorded runs
```

Needs Linux with cgroup v2, Docker, bash and python3. It accepts the TeamSpeak 3 server license. Results
go to `bench/results/` (`machine.txt`, `runs.csv`, `summary.txt`).

## Bad connections

```bash
cargo build --release -p duskhope-server
cargo test --release --no-run -p duskhope-client-core --lib     # prints where the program is
bench/line.sh target/release/duskhope-server target/release/.../duskhope_client_core-...
```

Two real client engines talk through a server for 40 seconds. One has a good connection, and the other one that
`netem` makes slow, uneven or lossy in both directions. Both say a melody that never repeats, so each knows what it
should hear. They print how late it is from mouth to ear, how much of it was right, what went over the network and
what CPU they used. Needs Linux and Docker; the connections are only made bad inside containers of its own.

One run of each on 2026-12-27 (`SECS=25`, the second half of it), as the one with the bad connection hears it.
Before is commit 436f962. Sent and received are kbit/s with all headers:

| Connection | Late before | now | Right before | now | Received / sent before | now |
|---|---|---|---|---|---|---|
| good | 50 ms | 50 ms | 100 % | 100 % | 56 / 57 | 57 / 57 |
| 64 kbit/s | 90 ms | 90 ms | 100 % | 100 % | 56 / 57 | 56 / 57 |
| 32 kbit/s | 1470 ms | 350 ms | 96 % | 92 % | 32 / 32 | 11 / 12 |
| 16 kbit/s | 2170 ms | 370 ms | 70 % | 92 % | 16 / 16 | 11 / 12 |
| 12 kbit/s | 3070 ms | 630 ms | 67 % | 92 % | 12 / 12 | 11 / 12 |
| 10 % lost | 270 ms | 70 ms | 99 % | 99 % | 48 / 51 | 82 / 65 |
| 25 % lost | 110 ms | 70 ms | 95 % | 97 % | 43 / 45 | 68 / 54 |
| uneven, 80 ± 40 ms | 230 ms | 170 ms | 100 % | 100 % | 56 / 56 | 91 / 73 |

It is one run, and with losses the delay differs between runs: before, 10 % lost gave 90 ms in another. The light
version, below 64 kbit/s, never gets all of the melody right, as it is made for speech. In the first five seconds more
is missing on the slow ones. This is not a test of how good it sounds.

## The published runs

[`2026-12-26/`](2026-12-26/) holds the runs behind the main README, the first with short voice packets
(`crates/protocol/src/voice.rs`). It was stopped after one run of each case, because other work began on that
machine. 30 clients with 5 speaking then ran again, once for DuskHope and twice for TeamSpeak, for 15 seconds after a
warm-up of 6. Other programs
used up to 0.45 cores during accepted runs; 2 runs were rejected. TeamSpeak's CPU with 5 speaking was 82, 53
and 52 percent, so take the CPU figures as rough.

## Earlier runs

[`2026-12-23/`](2026-12-23/) holds runs from before short voice packets, on another machine: 25 accepted ones, stopped there
before the default 5 per case were done, and 9 rejected ones. Each case ran 3 or 2 times:

| Clients, speaking | DuskHope | TeamSpeak 3 |
|---|---|---|
| 0 | 3 | 3 |
| 30, 0 | 3 | 3 |
| 10, 1 | 3 | 2 |
| 30, 1 | 2 | 2 |
| 30, 5 | 2 | 2 |

The server was built from commit 6f4031a; #5, merged after it, changed only the client. Other programs
used up to 1.85 cores during accepted runs, and CPU time differs by up to about 2x between runs of the
same case (DuskHope, 30 clients and 5 speaking: 6.9 and 14.8 percent), so read small CPU differences as
noise.

## Method

* Each run starts a fresh server container: DuskHope built from this checkout, TeamSpeak from
  `teamspeak:3.13.9`. Both on the same Docker bridge network, one at a time, taking turns to go first.
* `src/main.rs` connects headless clients to the default channel, 100 ms apart. Speakers send an 80 byte
  voice packet every 20 ms (what Opus at 32 kbit/s produces). DuskHope clients speak its protocol
  directly; TeamSpeak clients use `tsclientlib`, as the DuskHope app does.
* After a warm-up (10 s, or 30 s with no clients) the window is 30 s. CPU is the server container's
  cgroup CPU time, as percent of one core. Memory is the resident set of its processes at the end of the
  window (`rss_mib`); `cgroup_mib` is what `docker stats` would show. Network is what the server's
  interface received and sent, headers included.
* Delivered is voice packets received against sent x (clients - 1).
* Voice is encrypted in both: every packet the TeamSpeak clients received had encryption on.
* A run is thrown away (`rejected.csv`) and repeated if other programs used more than `MAX_OTHER`
  percent of one core (default 200) during the window.
* TeamSpeak's anti-flood limits are raised over ServerQuery, or it bans 30 clients from one address.

## Limits

* One machine, one kind of traffic: 80 byte packets, one channel, at most 30 clients (an unlicensed
  TeamSpeak server has 32 slots). Nothing about more clients, many channels, or a WAN with loss.
* The load generator also prints how long packets take through the server (`us_p50` to `us_max`). It is not compared with
  TeamSpeak: the two client libraries queue differently, so the difference would not be the server's.
* Not measured: audio quality, chat, file transfer, reconnecting, and the client apps.
* The official TeamSpeak client does not encrypt voice in a channel that does not ask for it.
  `tsclientlib` always does, so TeamSpeak without voice encryption was not measured.
* TeamSpeak 6 was not measured.
* DuskHope runs one UDP socket per CPU core, so its idle memory depends on the machine.

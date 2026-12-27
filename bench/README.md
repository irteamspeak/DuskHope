# Server benchmark: DuskHope against TeamSpeak 3

```bash
bench/run.sh                     # by default 5 runs of every scenario, about 45 minutes
REPS=1 SECS=10 bench/run.sh      # quick look
python3 bench/chart.py bench/2026-12-26   # redraw docs/benchmark.svg from recorded runs
```

Needs Linux with cgroup v2, Docker, bash and python3. It accepts the TeamSpeak 3 server license. Results
go to `bench/results/` (`machine.txt`, `runs.csv`, `summary.txt`).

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
* Not measured: latency (the two client libraries queue differently, so the difference would not be the
  server's), audio quality, chat, file transfer, reconnecting, and the client apps.
* The official TeamSpeak client does not encrypt voice in a channel that does not ask for it.
  `tsclientlib` always does, so TeamSpeak without voice encryption was not measured.
* TeamSpeak 6 was not measured.
* DuskHope runs one UDP socket per CPU core, so its idle memory depends on the machine.

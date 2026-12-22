#!/usr/bin/env bash
# DuskHope server against a TeamSpeak 3 server on this machine. See bench/README.md.
#   bench/run.sh            5 runs of every scenario, about 45 minutes
#   REPS=1 SECS=10 bench/run.sh    quick look
# Needs Linux with cgroup v2, Docker, bash and python3. Running it accepts the TeamSpeak 3 server
# license (TS3SERVER_LICENSE=accept). Publishes no ports.
set -euo pipefail
cd "$(dirname "$0")/.."

REPS=${REPS:-5}
SECS=${SECS:-30}
WARMUP=${WARMUP:-10}
IDLE_WARMUP=${IDLE_WARMUP:-30}
TS_IMAGE=${TS_IMAGE:-teamspeak:3.13.9}
RUST_IMAGE=${RUST_IMAGE:-rust:1-bookworm}
OUT=${OUT:-bench/results}
# Other programs may use at most this much CPU (percent of one core), before and during a run.
MAX_OTHER=${MAX_OTHER:-200}
# "clients speakers": at most 30, under the 32 slots of an unlicensed TeamSpeak server.
SCENARIOS=("0 0" "30 0" "10 1" "30 1" "30 5")

NET=dhbench-net SERVER=dhbench-server LOAD=dhbench-load
cleanup() { docker rm -f "$SERVER" "$LOAD" >/dev/null 2>&1 || true; docker network rm "$NET" >/dev/null 2>&1 || true; }
for name in "$SERVER" "$LOAD"; do
  if docker container inspect "$name" >/dev/null 2>&1; then echo "a container named $name already exists" >&2; exit 1; fi
done

echo "building the server image and the load generator" >&2
docker build -q -t dhbench-duskhope . >/dev/null
docker run --rm -v "$PWD:/src:ro" -v dhbench-cargo:/usr/local/cargo/registry -v dhbench-git:/usr/local/cargo/git \
  -v dhbench-target:/target -e CARGO_TARGET_DIR=/target -w /src/bench "$RUST_IMAGE" \
  sh -c 'apt-get update -qq && apt-get install -y -qq cmake >/dev/null && cargo build -q --release --locked'
docker image inspect "$TS_IMAGE" >/dev/null 2>&1 || docker pull -q "$TS_IMAGE" >/dev/null

mkdir -p "$OUT"
trap cleanup EXIT
docker network create "$NET" >/dev/null

{
  date '+date: %F'
  grep -m1 'model name' /proc/cpuinfo | sed 's/.*: /cpu: /'
  echo "threads: $(nproc)"
  awk '/MemTotal/ {printf "memory: %.0f GiB\n", $2/1048576}' /proc/meminfo
  echo "kernel: $(uname -r)"
  echo "docker: $(docker version -f '{{.Server.Version}}')"
  echo "load at start: $(cut -d' ' -f1-3 /proc/loadavg)"
  echo "commit: $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
  for image in dhbench-duskhope "$TS_IMAGE"; do
    echo "image $image: $(docker image inspect -f '{{.Size}}' "$image") bytes, $(docker save "$image" | gzip -9 | wc -c) bytes gzipped"
  done
} > "$OUT/machine.txt"

# cpu_usec rx_bytes tx_bytes rss_kib cgroup_bytes of the server container, read from the host.
# rss is that of its processes; cgroup is what `docker stats` shows (it also has kernel socket
# buffers, but page cache is charged to whoever read a file first).
sample() {
  local pid cg
  pid=$(docker inspect -f '{{.State.Pid}}' "$SERVER")
  cg=/sys/fs/cgroup$(cut -d: -f3 "/proc/$pid/cgroup")
  echo "$(awk '/^usage_usec/ {print $2}' "$cg/cpu.stat")" \
    "$(awk '/eth0:/ {sub(/.*:/, ""); print $1, $9}' "/proc/$pid/net/dev")" \
    "$(sed 's|.*|/proc/&/status|' "$cg/cgroup.procs" | xargs awk '/^VmRSS/ {s += $2} END {print s}')" \
    "$(($(cat "$cg/memory.current") - $(awk '/^inactive_file / {print $2}' "$cg/memory.stat")))"
}

# Clock ticks (1/100 s) the whole machine has spent busy.
busy() { awk '/^cpu / {print $2 + $3 + $4 + $7 + $8 + $9}' /proc/stat; }

# CPU microseconds of a container.
cpu_usec() {
  local cg
  cg=/sys/fs/cgroup$(cut -d: -f3 "/proc/$(docker inspect -f '{{.State.Pid}}' "$1")/cgroup")
  awk '/^usage_usec/ {print $2}' "$cg/cpu.stat"
}

wait_quiet() {
  local a b
  while :; do
    a=$(busy); sleep 5; b=$(busy)
    [ $(((b - a) / 5)) -gt "$MAX_OTHER" ] || return 0
    echo "waiting: the machine is busy ($(((b - a) / 5))% of one core)" >&2
    sleep 10
  done
}

# Start a fresh server of kind $1 and set addr and password.
start_server() {
  docker rm -f "$SERVER" >/dev/null 2>&1 || true
  if [ "$1" = dusk ]; then
    docker run -d --name "$SERVER" --network "$NET" -e DUSKHOPE_PASSWORD=bench dhbench-duskhope >/dev/null
    addr=$SERVER:7878 password=bench
    sleep 5
  else
    docker run -d --name "$SERVER" --network "$NET" -e TS3SERVER_LICENSE=accept \
      -e TS3SERVER_SERVERADMIN_PASSWORD=benchadmin "$TS_IMAGE" >/dev/null
    addr=$SERVER:9987 password=
    sleep 5
    # Otherwise 30 clients from one address are banned as a flood.
    docker exec "$SERVER" sh -c '(sleep 1; echo "login serveradmin benchadmin"; echo "use sid=1";
      echo "serveredit virtualserver_antiflood_points_needed_command_block=65535 virtualserver_antiflood_points_needed_ip_block=65535";
      sleep 1; echo quit) | nc 127.0.0.1 10011' > "$OUT/query.txt"
    if grep -q 'error id=[1-9]' "$OUT/query.txt" || [ "$(grep -c 'error id=0 ' "$OUT/query.txt")" -lt 3 ]; then
      echo "could not configure TeamSpeak:" >&2; cat "$OUT/query.txt" >&2; return 1
    fi
    rm "$OUT/query.txt"
  fi
}

echo "rep,server,clients,speakers,secs,cpu_pct,rss_mib,cgroup_mib,rx_kbyte_s,tx_kbyte_s,sent,received,encrypted,lost_clients,other_cpu_pct" > "$OUT/runs.csv"
: > "$OUT/rejected.csv"
for rep in $(seq "$REPS"); do
  for scenario in "${SCENARIOS[@]}"; do
    read -r clients speakers <<< "$scenario"
    # Alternate who goes first.
    order="dusk ts"; [ $((rep % 2)) = 1 ] || order="ts dusk"
    for kind in $order; do
      while :; do
        wait_quiet
        start_server "$kind"
        warmup=$WARMUP; [ "$clients" != 0 ] || warmup=$IDLE_WARMUP
        stats= after=
        while read -r line; do
          case "$line" in
            START) host=$(busy) load=$(cpu_usec "$LOAD") before=$(sample) ;;
            END) after=$(sample) load=$(($(cpu_usec "$LOAD") - load)) host=$(($(busy) - host)) ;;
            secs=*) stats=$line ;;
          esac
        done < <(docker run --rm --name "$LOAD" --network "$NET" -v dhbench-target:/target:ro "$RUST_IMAGE" \
          /target/release/duskhope-bench "$kind" "$addr" "$clients" "$speakers" "$warmup" "$SECS" "$password")
        [ -n "$stats" ] && [ -n "${after:-}" ] || { echo "run failed: $kind $scenario" >&2; docker logs --tail 20 "$SERVER" >&2; exit 1; }
        row=$(echo "$rep $kind $clients $speakers $before $after $host $load $stats" | awk '{
          for (i = 17; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
          t = v["secs"]
          server = ($10 - $5) / t / 10000
          printf "%s,%s,%s,%s,%s,%.3f,%.1f,%.1f,%.1f,%.1f,%d,%d,%d,%d,%.0f\n", $1, $2, $3, $4, t,
            server, $13 / 1024, $14 / 1048576, ($11 - $6) / t / 1000, ($12 - $7) / t / 1000,
            v["sent"], v["received"], v["encrypted"], v["lost_clients"], $15 / t - server - $16 / t / 10000
        }')
        if [ "${row##*,}" -le "$MAX_OTHER" ]; then
          echo "$row" | tee -a "$OUT/runs.csv" >&2
          break
        fi
        echo "$row" >> "$OUT/rejected.csv"
        echo "rejected, the machine was busy: $row" >&2
      done
    done
  done
done

python3 -I - "$OUT/runs.csv" <<'PY' | tee "$OUT/summary.txt"
import csv, statistics, sys
groups = {}
for r in csv.DictReader(open(sys.argv[1])):
    n, s = int(r["clients"]), int(r["speakers"])
    expected = int(r["sent"]) * (n - 1)
    r["delivered_pct"] = 100 * int(r["received"]) / expected if expected else None
    groups.setdefault((n, s, r["server"]), []).append(r)
for (n, s, server), runs in sorted(groups.items()):
    print(f"{n} clients, {s} speaking, {server} ({len(runs)} runs): median (min to max)")
    for key in ("cpu_pct", "rss_mib", "cgroup_mib", "rx_kbyte_s", "tx_kbyte_s", "delivered_pct", "lost_clients", "other_cpu_pct"):
        values = [float(r[key]) for r in runs if r[key] is not None]
        if values:
            print(f"  {key:14} {statistics.median(values):9.2f}  ({min(values):.2f} to {max(values):.2f})")
PY

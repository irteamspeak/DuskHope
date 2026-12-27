#!/usr/bin/env bash
# Two clients talk over a bad connection. See bench/README.md.
#   bench/line.sh SERVER TESTS [name of a line]...
# SERVER is the server program, and TESTS that with the tests of crates/client-core:
#   cargo build --release -p duskhope-server && cargo test --release --no-run -p duskhope-client-core --lib
# "a" has a good connection, and "b" the one that is named. Needs Linux and Docker. Publishes no ports, and what makes
# connections bad is only set inside its own containers.
set -euo pipefail

SERVER=$(realpath "$1") TESTS=$(realpath "$2")
shift 2
SECS=${SECS:-40} CHAT=${CHAT:-0} TAG=${TAG:-dhline}
# Everything that netem knows, for each direction.
declare -A LINES=(
  [good]="delay 10ms"
  [64k]="rate 64kbit delay 40ms limit 60"
  [32k]="rate 32kbit delay 50ms limit 40"
  [16k]="rate 16kbit delay 80ms limit 30"
  [12k]="rate 12kbit delay 80ms limit 30"
  [loss10]="delay 40ms loss 10%"
  [loss25]="delay 40ms loss 25%"
  [jitter]="delay 80ms 40ms distribution normal"
)
[ $# -gt 0 ] || set -- good 64k 32k 16k 12k loss10 loss25 jitter

docker image inspect dhline-image >/dev/null 2>&1 || docker build -q -t dhline-image - >/dev/null <<'EOF'
FROM debian:bookworm-slim
RUN apt-get update -qq && apt-get install -y -qq iproute2 libasound2 >/dev/null && rm -rf /var/lib/apt/lists
EOF

one() {
  local line=$1 net="$TAG-$1" b
  local run=(docker run -d --cap-add NET_ADMIN --network "$net" -v "$SERVER:/server:ro" -v "$TESTS:/tests:ro")
  local talk=(${LOGS:+-e LINE_LOG=1} -e LINE_SERVER="$net-s:47000" dhline-image)
  docker network create "$net" >/dev/null
  "${run[@]}" --name "$net-s" dhline-image /server --bind 0.0.0.0:47000 --password line --files-dir /tmp/f --tls-dir /tmp/t >/dev/null
  # It waits until the way to it is as bad as it should be.
  "${run[@]}" --name "$net-b" -e LINE_NAME=b -e LINE_SECS="$SECS" "${talk[@]}" sh -c "tc qdisc add dev eth0 root netem ${LINES[$line]} && sleep $((6 + CHAT / 6)) && exec /tests over_a_line --ignored --nocapture" >/dev/null
  b=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$net-b")
  docker exec "$net-s" sh -c "tc qdisc add dev eth0 root handle 1: prio bands 4 && tc qdisc add dev eth0 parent 1:4 handle 40: netem ${LINES[$line]} &&
    tc filter add dev eth0 parent 1: protocol ip u32 match ip dst $b/32 flowid 1:4"
  "${run[@]}" --name "$net-a" -e LINE_NAME=a -e LINE_SECS=$((SECS + 14 + CHAT / 6)) -e LINE_CHAT="$CHAT" "${talk[@]}" /tests over_a_line --ignored --nocapture >/dev/null
  docker wait "$net-a" "$net-b" >/dev/null
  { docker logs "$net-a"; docker logs "$net-b"; } 2>&1 | grep -E "^(RESULT )?[ab]: |panicked" | sed "s/^/$line: /"
  [ -z "${LOGS:-}" ] || docker logs "$net-b" 2>&1 | grep -E "voice: |handshake: " | sed "s/^/$line: /"
}
cleanup() {
  for line in "$@"; do
    docker rm -f "$TAG-$line-s" "$TAG-$line-a" "$TAG-$line-b" >/dev/null 2>&1 || true
    docker network rm "$TAG-$line" >/dev/null 2>&1 || true
  done
}
trap 'cleanup "$@"' EXIT
for line in "$@"; do one "$line" & done
wait

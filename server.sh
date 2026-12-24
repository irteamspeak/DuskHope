#!/usr/bin/env bash
# Install, update and roll back a DuskHope server running with Docker Compose.
#   ./server.sh install [gaming|community|team|minimal]
#   ./server.sh update | rollback | status
#   ./server.sh auto on|off     update to new releases by itself, only while nobody is connected
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=duskhope-server
# How long the server must have been empty before an automatic update restarts it.
IDLE_MINUTES=${IDLE_MINUTES:-10}
CRON_MARK="# duskhope-auto-update $PWD"

die() { echo "error: $*" >&2; exit 1; }
commit() { git rev-parse "$1^{commit}"; }
# The commit the running server was built from.
deployed() { cat .deployed 2>/dev/null || commit HEAD; }
# Without the suffix setting, v1.0.0-rc1 would count as newer than v1.0.0.
newest_release() { git -c versionsort.suffix=- tag --list 'v*' --sort=-v:refname | head -1; }

# The first channel is where everyone lands.
template() {
  case "$1" in
    gaming)    echo "Lobby,Squad 1,Squad 2,Squad 3,Music,AFK" ;;
    community) echo "Lobby,General,Gaming,Music,AFK" ;;
    team)      echo "Lobby,Stand-up,Meeting room,Focus,Break" ;;
    minimal)   echo "Lobby" ;;
    *) die "unknown template '$1' (gaming, community, team, minimal)" ;;
  esac
}

# Start, then make sure it did not exit right away.
start() {
  docker compose up -d "$@"
  sleep 3
  [ -n "$(docker compose ps --status running -q duskhope)" ] || { docker compose logs --tail 20 duskhope; return 1; }
}

# True once nobody has been connected for IDLE_MINUTES. A server that can't say counts as busy.
idle() {
  docker compose exec -T duskhope sh -c '
    [ "$(cat /data/users)" = 0 ] && { [ "$1" -eq 0 ] || [ -n "$(find /data/users -mmin +$(($1 - 1)))" ]; }
  ' idle "$IDLE_MINUTES" 2>/dev/null
}

install() {
  [ ! -e .env ] || die ".env already exists: edit it and run 'docker compose up -d', or use './server.sh update'"
  local name="${1:-}" password="${DUSKHOPE_PASSWORD:-}" channels
  if [ -z "$name" ] && [ -t 0 ]; then
    read -rp "Template (gaming, community, team, minimal) [community]: " name
  fi
  channels=$(template "${name:-community}")
  if [ -z "$password" ] && [ -t 0 ]; then
    read -rsp "Password (empty: generate one): " password; echo
  fi
  [[ "$password" != *"'"* ]] || die "the password cannot contain a single quote"
  (umask 077; printf "DUSKHOPE_CHANNELS='%s'\nDUSKHOPE_PASSWORD='%s'\n" "$channels" "$password" > .env)
  start --build || die "the server did not start"
  commit HEAD > .deployed
  echo "Running on port 7878 (open TCP and UDP). Channels: $channels"
  [ -n "$password" ] || docker compose logs duskhope | grep -i "generated" | tail -1
}

# Build $1 while the old server keeps running, keeping what runs now for a rollback.
build() {
  local target container running
  target=$(commit "$1")
  container=$(docker compose ps -q duskhope)
  if [ -n "$container" ]; then
    running=$(docker inspect --format '{{.Image}}' "$container")
    docker tag "$running" "$IMAGE:previous"
    deployed > .previous
  fi
  git checkout --quiet --detach "$target"
  docker compose build || die "build failed; the old server is still running"
}

# Restart on the image just built.
switch() {
  local target
  target=$(commit HEAD)
  if ! start; then
    echo "$target" > .bad-release
    restore
    die "the new version did not start, so the previous one is running again"
  fi
  echo "$target" > .deployed
  echo "$(date '+%F %T') updated to $(git log -1 --format='%h %s'). Users reconnect; files and settings are kept."
}

fetch() {
  git diff --quiet HEAD || die "there are local changes; commit or stash them first"
  # --force: the "latest" tag moves with every push to main, which git refuses otherwise.
  git fetch --quiet --tags --force --prune origin
}

update() {
  fetch
  local target
  # The newest release; main until there is one.
  target=$(newest_release)
  target=${target:-origin/main}
  # Also when what runs is newer: a server installed from main is ahead of the last release.
  if git merge-base --is-ancestor "$(commit "$target")" "$(deployed)"; then
    echo "Already up to date ($target)."
    return
  fi
  build "$target"
  switch
}

# Releases only, never unreleased commits, and never while somebody is connected.
auto_update() {
  fetch
  local target
  target=$(newest_release)
  [ -n "$target" ] || return 0
  target=$(commit "$target")
  # Nothing newer than what runs, or a release that already failed to start.
  if git merge-base --is-ancestor "$target" "$(deployed)"; then return 0; fi
  [ "$target" != "$(cat .bad-release 2>/dev/null)" ] || return 0
  if [ "$target" != "$(cat .built 2>/dev/null)" ]; then
    build "$target"
    echo "$target" > .built
  fi
  # Checked after the build, which takes minutes. Otherwise the next run tries again.
  idle || return 0
  git checkout --quiet --detach "$target"
  switch
}

# Put the previous image and its code back.
restore() {
  docker image inspect "$IMAGE:previous" >/dev/null 2>&1 || die "there is no previous version to go back to"
  docker tag "$IMAGE:previous" "$IMAGE"
  start --no-build --force-recreate || die "the previous version did not start either"
  if [ -e .previous ]; then
    git checkout --quiet --detach "$(cat .previous)"
    cp .previous .deployed
  fi
  rm -f .built
}

rollback() {
  # Don't let the automatic update put the abandoned version straight back.
  deployed > .bad-release
  restore
}

auto() {
  local others
  others=$(crontab -l 2>/dev/null | grep -vF "$CRON_MARK" || true)
  case "$1" in
    on)
      printf '%s\n' "$others" "*/15 * * * * cd '$PWD' && ./server.sh auto-update >> update.log 2>&1 $CRON_MARK" | sed '/^$/d' | crontab -
      echo "On: new releases install after $IDLE_MINUTES minutes with nobody connected. Log: $PWD/update.log" ;;
    off)
      printf '%s\n' "$others" | sed '/^$/d' | crontab -
      echo "Off." ;;
    *) die "usage: ./server.sh auto on|off" ;;
  esac
}

main() {
  case "${1:-}" in
    status)
      git log -1 --format='%h %s' "$(deployed)"
      docker compose ps
      echo "connected: $(docker compose exec -T duskhope cat /data/users 2>/dev/null || echo unknown)"
      return ;;
    auto) auto "${2:-}"; return ;;
    install | update | rollback | auto-update) ;;
    *) die "usage: ./server.sh install [template] | update | rollback | status | auto on|off" ;;
  esac
  # One change at a time: the timer must not run into an update that is still building.
  exec 9> .lock
  flock -n 9 || die "another update is running"
  case "$1" in
    install) install "${2:-}" ;;
    update) update ;;
    rollback) rollback ;;
    auto-update) auto_update ;;
  esac
}

# On one line, so an update that rewrites this file can't change what runs next.
main "$@"; exit

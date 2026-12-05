#!/usr/bin/env bash
# Edit, build, restart, read the logs, without a system rebuild.
#
#   ./dev.sh run     on a tty (not inside getaway): runs target/dev/getaway in a
#                    loop and restarts it whenever a new build lands there, with
#                    debug logging, a stats line every 5s (fps, scanout, missed
#                    vblanks, cpu/gpu time, latency per output) and a trace
#   ./dev.sh build   anywhere: incremental release build into target/dev/getaway
#
# Everything lands in target/dev/:
#   getaway          the binary under test (vulkan-loader on its rpath)
#   getaway.log      stderr/stdout of the current run, getaway.log.1 the previous
#   journal.log      the user journal since the current run started (services)
#   trace.json       trace of the current run for ui.perfetto.dev, trace.json.1
#                    the previous
#   env              optional KEY=VALUE lines read before every start; they
#                    override the defaults RUST_LOG=debug, GETAWAY_STATS=5 and
#                    GETAWAY_TRACE=target/dev/trace.json
#
# The loop has no CAP_SYS_NICE, so no SCHED_RR; everything else is the session
# the installed wrapper gives.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
dev=$root/target/dev
mkdir -p "$dev"

build() {
  cd "$root"
  nix develop "$root/../..#rust" -c bash -euc '
    cargo build --release -p getaway
    install -m755 target/release/getaway "$1/getaway.new"
    # what default.nix patches in for the package
    patchelf --add-rpath "${LD_LIBRARY_PATH%%:*}" "$1/getaway.new"
    mv "$1/getaway.new" "$1/getaway"
  ' _ "$dev"
}

stamp() { stat -c %Y.%i "$dev/getaway" 2>/dev/null || echo none; }

run() {
  [ -x "$dev/getaway" ] || build
  local pid='' jpid='' seen
  trap 'kill $pid $jpid 2>/dev/null; wait; exit' INT TERM
  while true; do
    seen=$(stamp)
    [ -f "$dev/getaway.log" ] && mv "$dev/getaway.log" "$dev/getaway.log.1"
    [ -f "$dev/trace.json" ] && mv "$dev/trace.json" "$dev/trace.json.1"
    journalctl --user -f -n0 -o short-precise >"$dev/journal.log" 2>&1 &
    jpid=$!
    (
      export RUST_LOG=debug GETAWAY_STATS=5 GETAWAY_TRACE=$dev/trace.json
      [ -f "$dev/env" ] && set -a && . "$dev/env"
      exec "$dev/getaway"
    ) >"$dev/getaway.log" 2>&1 &
    pid=$!
    echo "getaway $pid started ($(date +%T))"

    # restart on a new build; after an exit, wait for one (or Enter)
    while kill -0 $pid 2>/dev/null && [ "$(stamp)" = "$seen" ]; do sleep 0.3; done
    if kill -0 $pid 2>/dev/null; then
      echo "new build, restarting"
      kill -TERM $pid
    fi
    wait $pid && status=0 || status=$?
    echo "getaway exited with $status" | tee -a "$dev/getaway.log"
    sleep 0.5 && kill $jpid 2>/dev/null; wait $jpid 2>/dev/null || true
    if [ "$(stamp)" = "$seen" ]; then
      echo "waiting for a new build (Enter: restart now, Ctrl+C: stop)"
      while [ "$(stamp)" = "$seen" ] && ! read -r -t 0.3; do :; done
    fi
  done
}

usage() {
  sed -n '2,/^set -euo/p' "$0" | sed '$d' | cut -c3-
  exit 1
}

case ${1-} in
build) build ;;
run) run ;;
*) usage ;;
esac

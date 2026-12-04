!/usr/bin/env bash
# Edit, build, restart, read the logs, without a system rebuild.
#
#   ./dev.sh run     on a tty (not inside getaway): runs target/dev/getaway in a
#                    loop and restarts it whenever a new build lands there
#   ./dev.sh build   anywhere: incremental release build into target/dev/getaway
#
# Everything lands in target/dev/:
#   getaway          the binary under test (vulkan-loader on its rpath)
#   getaway.log      stderr/stdout of the current run, getaway.log.1 the previous
#   journal.log      the user journal since the current run started (services)
#   env              optional KEY=VALUE lines read before every start, e.g.
#                    RUST_LOG=debug or GETAWAY_STATS=5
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
    journalctl --user -f -n0 -o short-precise >"$dev/journal.log" 2>&1 &
    jpid=$!
    (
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

case ${1-} in
build) build ;;
run) run ;;
*) sed -n '2,15p' "$0" | cut -c3- && exit 1 ;;
esac

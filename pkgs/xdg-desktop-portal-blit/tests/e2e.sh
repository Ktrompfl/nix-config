#!/usr/bin/env bash
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
pkgs=$(cd "$here/../.." && pwd)
work=${E2E_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/blit-e2e.XXXXXX")}
rm -rf "$work/run" "$work/config" "$work/shots"
mkdir -p "$work/run" "$work/config/xdg-desktop-portal-blit" "$work/shots"
chmod 700 "$work/run"

failures=0
pass() { printf '  ok    %s\n' "$1"; }
fail() { printf '  FAIL  %s\n' "$1"; failures=$((failures + 1)); }

echo "building"
reconfigure=()
if [ -f "$work/build/build.ninja" ]; then reconfigure=(--reconfigure); fi
meson setup "${reconfigure[@]}" "$work/build" "$pkgs/xdg-desktop-portal-blit" --buildtype=debugoptimized -Db_sanitize=address,undefined >/dev/null
ninja -C "$work/build" >/dev/null
read -ra pipewire_flags <<<"$(pkg-config --cflags --libs libpipewire-0.3)"
cc -O1 -o "$work/consumer" "$here/consumer.c" "${pipewire_flags[@]}"
read -ra systemd_flags <<<"$(pkg-config --cflags --libs libsystemd)"
cc -O1 -Wall -Werror -o "$work/frontend" "$here/frontend.c" "${systemd_flags[@]}"
host=$(cd "$pkgs/getaway" && cargo test -q -p getaway-tests --test portal_host --no-run --message-format=json \
  | jq -r 'select(.executable != null and .target.name == "portal_host") | .executable')

export XDG_RUNTIME_DIR=$work/run XDG_CONFIG_HOME=$work/config XDG_CURRENT_DESKTOP=getaway
export DBUS_SESSION_BUS_ADDRESS=unix:path=$work/run/bus
export PORTAL_HOST_DIR=$work PORTAL_HOST_SECONDS=300
rm -f "$work/socket" "$work/toplevel"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT

"$host" --ignored --exact portal_host >"$work/host.log" 2>&1 &
for _ in $(seq 100); do [ -s "$work/socket" ] && break; sleep 0.1; done
WAYLAND_DISPLAY=$(cat "$work/socket")
export WAYLAND_DISPLAY
toplevel=$(cat "$work/toplevel")
session_conf=$(dirname "$(readlink -f "$(command -v dbus-daemon)")")/../share/dbus-1/session.conf
dbus-daemon --config-file="$session_conf" --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile >"$work/dbus.log" 2>&1 &
sleep 0.3
pipewire >"$work/pipewire.log" 2>&1 &
sleep 0.3
wireplumber >"$work/wireplumber.log" 2>&1 &
sleep 0.5

configure() { printf '%s\n' "$@" >"$work/config/xdg-desktop-portal-blit/config"; }
configure '[default]' 'log=debug' "screenshots=$work/shots" '[getaway]' 'chooser=echo output:HEADLESS-1'
(ASAN_OPTIONS=detect_leaks=0 "$work/build/xdg-desktop-portal-blit"; echo "exit $?") >"$work/portal.log" 2>&1 &
sleep 1

portal() { busctl --user --json=short call org.freedesktop.impl.portal.desktop.blit /org/freedesktop/portal/desktop "$@"; }
property() { busctl --user get-property org.freedesktop.impl.portal.desktop.blit /org/freedesktop/portal/desktop "$@"; }
response() { jq -r '.data[0]'; }
sessions=0
coproc FRONTEND { "$work/frontend"; }
front() { printf '%s\n' "$*" >&"${FRONTEND[1]}"; IFS= read -r reply <&"${FRONTEND[0]}"; }
cast() {
  local types=$1 cursor=$2 restore=("${@:3}") s
  sessions=$((sessions + 1)); s=$sessions
  front create $s
  front select $s "$types" "$cursor" "${restore[@]}"
  selected=${reply#selected }
  started="" node=""
  if [ "$selected" = 0 ]; then
    front start $s
    started=$reply
    node=$(awk '$2 == 0 && $3 != 0 { print $3 }' <<<"$reply")
  fi
}
consume() { timeout 30 "$work/consumer" "$node" "$@" 2>/dev/null | tail -2 | tr '\n' ' '; }
field() { sed -n "s/.*\b$1 \([^ ]*\).*/\1/p" <<<"$2"; }
shot() {
  local reply
  reply=$(portal org.freedesktop.impl.portal.Screenshot Screenshot 'ossa{sv}' /r/shot$RANDOM app "" 1 interactive b "$1")
  shot_response=$(response <<<"$reply")
  shot_file=$(jq -r '.data[1].uri.data // empty' <<<"$reply" | sed 's|^file://||')
}
png_size() { od -An -tu1 -j16 -N8 "$1" | awk '{ print $3 * 256 + $4 "x" $7 * 256 + $8 }'; }
red_or_blue() { local p=$(( $1 & 0xffffff )); [ $p = $((0xff0000)) ] || [ $p = $((0x0000ff)) ]; }

echo "capabilities"
[ "$(property org.freedesktop.impl.portal.ScreenCast AvailableSourceTypes)" = "u 3" ] && pass "all source types are offered" || fail "all source types are offered"
[ "$(property org.freedesktop.impl.portal.ScreenCast AvailableCursorModes)" = "u 7" ] && pass "all cursor modes are offered" || fail "all cursor modes are offered"

echo "streams"
for target in output:HEADLESS-1 workspace:1 "toplevel:$toplevel"; do
  configure '[default]' 'log=debug' '[getaway]' "chooser=echo $target"
  cast 3 1
  result=$(consume 20 30)
  [ "$(field frames "$result")" = 20 ] && pass "$target streams frames" || fail "$target streams frames"
  red_or_blue "$(field pixel "$result")" && pass "$target shows the window" || fail "$target shows the window"
done
if [ -e /dev/dri/renderD128 ]; then
  configure '[getaway]' 'chooser=echo output:HEADLESS-1'
  cast 1 1
  result=$(consume 20 30 0)
  [ "$(field dmabuf "$result")" = 1 ] && [ "$(field frames "$result")" = 20 ] && pass "dmabuf with a negotiated modifier" || fail "dmabuf with a negotiated modifier"
fi

echo "pacing and configuration"
configure '[default]' 'max-fps=10' '[getaway]' 'chooser=echo output:HEADLESS-1'
cast 1 1
result=$(consume 10 30)
[ "$(field maxfps "$result")" = 10/1 ] && pass "max-fps caps the negotiated rate" || fail "max-fps caps the negotiated rate"
awk "BEGIN { exit !($(field seconds "$result") >= 0.8) }" && pass "frames arrive no faster than the cap" || fail "frames arrive no faster than the cap"

echo "cursor metadata"
configure '[getaway]' 'chooser=echo output:HEADLESS-1'
cast 1 4
result=$(consume 40 30)
[ "$(field cursor-visible "$result")" -gt 0 ] && pass "cursor position is sent" || fail "cursor position is sent"
[ "$(field cursor-bitmaps "$result")" -gt 0 ] && pass "cursor image is sent" || fail "cursor image is sent"
[ "$(field cursor-only "$result")" -gt 0 ] && pass "cursor moves arrive without new frames" || fail "cursor moves arrive without new frames"
cast 1 2
result=$(consume 10 30)
[ "$(field cursor-visible "$result")" = 0 ] && pass "embedded cursors carry no metadata" || fail "embedded cursors carry no metadata"

echo "restore"
configure '[getaway]' "chooser=echo toplevel:$toplevel"
cast 2 1
grep -q org.example.portal <<<"$started" && pass "window restore data names the app" || fail "window restore data names the app"
configure '[getaway]' 'chooser=exit 1'
cast 1 1 blit 1 output:HEADLESS-1
[ -n "$node" ] && pass "version 1 restore data skips the chooser" || fail "version 1 restore data skips the chooser"
cast 2 1 blit 2 toplevel:closed org.example.portal
[ -n "$node" ] && grep -q "toplevel:$toplevel" <<<"$started" && pass "a closed window restores to the only window of its app" || fail "a closed window restores to the only window of its app"
sessions=$((sessions + 1))
front create $sessions
front select $sessions 1 1 blit 2 output:HEADLESS-1
front select $sessions 1 1
selected=${reply#selected }
[ "$selected" = 1 ] && pass "restore data applies only to the call that carries it" || fail "restore data applies only to the call that carries it"
cast 1 1 someone-else 1 output:HEADLESS-1
[ "$selected" = 1 ] && pass "foreign restore data falls back to the chooser" || fail "foreign restore data falls back to the chooser"

echo "chooser"
configure '[getaway]' "chooser=cat >$work/stdin; echo \"\$BLIT_TYPES\" >$work/types; echo output:HEADLESS-1"
cast 2 1
[ "$(cat "$work/types")" = "toplevel " ] && ! grep -qv "^toplevel:" "$work/stdin" && pass "windows only are offered for a window cast" || fail "windows only are offered for a window cast"
cast 1 1
grep -q "^output:HEADLESS-1	" "$work/stdin" && grep -q "^workspace:1	" "$work/stdin" && grep -q "^workspace:2	" "$work/stdin" && pass "outputs and all workspaces are offered for a monitor cast" || fail "outputs and all workspaces are offered for a monitor cast"
configure '[getaway]' 'chooser=head -n1'
cast 1 1
[ -n "$node" ] && pass "a dmenu-style line is accepted" || fail "a dmenu-style line is accepted"
configure '[getaway]' 'chooser=echo "Monitor: HEADLESS-1"'
cast 1 1
[ -n "$node" ] && pass "an xdg-desktop-portal-wlr answer is accepted" || fail "an xdg-desktop-portal-wlr answer is accepted"
configure '[getaway]' 'chooser=echo region:0,0,800,600'
cast 1 1
[ -n "$node" ] && pass "a region covering an output casts that output" || fail "a region covering an output casts that output"
configure '[getaway]' 'chooser=echo region:0,0,10,10'
cast 1 1
[ "$selected" = 2 ] && pass "a partial region is refused for casts" || fail "a partial region is refused for casts"
configure '[sway]' 'chooser=echo output:HEADLESS-1'
cast 1 1
[ "$selected" = 2 ] && pass "a desktop without a chooser fails" || fail "a desktop without a chooser fails"
configure '[sway]' 'chooser=exit 1' '[default]' 'chooser=echo output:HEADLESS-1'
cast 1 1
[ -n "$node" ] && pass "[default] applies to other desktops" || fail "[default] applies to other desktops"
busctl --user call org.freedesktop.impl.portal.desktop.blit /s/$sessions org.freedesktop.impl.portal.Session Close
! busctl --user introspect org.freedesktop.impl.portal.desktop.blit /s/$sessions >/dev/null 2>&1 && pass "a session can be closed" || fail "a session can be closed"
configure '[getaway]' 'chooser=echo output:HEADLESS-1'
gone=$(printf 'create gone\nselect gone 1 1\nstart gone\n' | "$work/frontend")
sleep 0.5
grep -q "^started 0 [1-9]" <<<"$gone" && ! busctl --user introspect org.freedesktop.impl.portal.desktop.blit /s/gone >/dev/null 2>&1 \
  && grep -q "the portal frontend disconnected, closing its session /s/gone" "$work/portal.log" \
  && pass "a session ends when its frontend disconnects" || fail "a session ends when its frontend disconnects"

echo "screenshots"
configure '[default]' "screenshots=$work/shots" '[getaway]' "chooser=echo toplevel:$toplevel"
shot false
[ "$shot_response" = 0 ] && [ "$(dirname "$shot_file")" = "$work/shots" ] && [ "$(png_size "$shot_file")" = 800x600 ] && pass "the desktop is saved in the configured directory" || fail "the desktop is saved in the configured directory"
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 800x600 ] && pass "a window can be picked" || fail "a window can be picked"
configure '[default]' "screenshots=$work/shots" '[getaway]' 'chooser=echo region:10,20,100,50'
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 100x50 ] && pass "a region is cropped" || fail "a region is cropped"
configure '[default]' "screenshots=$work/shots" '[getaway]' "chooser=echo '5,5 40x30'"
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 40x30 ] && pass "slurp's format is a region" || fail "slurp's format is a region"
configure '[default]' "screenshots=$work/shots" '[getaway]' 'chooser=echo nonsense'
shot true
[ "$shot_response" = 1 ] && pass "an unknown answer cancels" || fail "an unknown answer cancels"
configure '[default]' "screenshots=$work/shots" '[getaway]' "chooser=cat >$work/stdin; echo workspace:1"
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 800x600 ] && pass "a shown workspace can be picked" || fail "a shown workspace can be picked"
grep -q "^workspace:1	" "$work/stdin" && ! grep -q "^workspace:2	" "$work/stdin" && pass "hidden workspaces are not offered for screenshots" || fail "hidden workspaces are not offered for screenshots"
configure '[default]' "screenshots=$work/shots" '[getaway]' 'chooser=echo workspace:2'
started_at=$(date +%s)
shot true
[ "$shot_response" = 2 ] && [ $(( $(date +%s) - started_at )) -lt 5 ] && grep -q "workspace 2 is hidden" "$work/portal.log" && pass "a hidden workspace fails at once" || fail "a hidden workspace fails at once"
configure '[default]' "screenshots=$work/shots" '[getaway]' 'chooser=echo workspace:9'
shot true
[ "$shot_response" = 2 ] && pass "a missing source fails" || fail "a missing source fails"

temporary=$XDG_RUNTIME_DIR/xdg-desktop-portal-blit
mkdir -p "$temporary"
touch -d '10 minutes ago' "$temporary/screenshot-old123.png" "$temporary/notes.png" "$work/shots/screenshot-old123.png"
touch "$temporary/screenshot-new123.png"
configure '[getaway]' 'chooser=echo output:HEADLESS-1'
shot true
[ "$shot_response" = 0 ] && [ "$(dirname "$shot_file")" = "$temporary" ] && [ ! -e "$temporary/screenshot-old123.png" ] \
  && [ -e "$temporary/screenshot-new123.png" ] && [ -e "$temporary/notes.png" ] \
  && pass "old screenshots are removed from the runtime directory" || fail "old screenshots are removed from the runtime directory"
configure '[default]' "screenshots=$work/shots" '[getaway]' 'chooser=echo output:HEADLESS-1'
shot true
[ -e "$work/shots/screenshot-old123.png" ] && pass "a configured directory is never cleaned" || fail "a configured directory is never cleaned"

echo "portal"
! grep -q "^exit" "$work/portal.log" && pass "the portal is still running" || fail "the portal is still running"
! grep -qE "ERROR: AddressSanitizer|runtime error" "$work/portal.log" && pass "the sanitizers found nothing" || fail "the sanitizers found nothing"
grep -q "^debug: running the chooser" "$work/portal.log" && pass "debug logging is configurable" || fail "debug logging is configurable"

echo
if [ $failures -gt 0 ]; then
  echo "$failures checks failed, logs in $work"
  exit 1
fi
echo "all checks passed"

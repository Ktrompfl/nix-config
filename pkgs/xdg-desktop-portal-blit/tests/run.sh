#!/usr/bin/env bash
set -u
portal=$1 client=$2 window=$3
work=$(mktemp -d "${TMPDIR:-/tmp}/blit-test.XXXXXX")
mkdir -p "$work/run" "$work/config/xdg-desktop-portal-blit" "$work/shots"
chmod 700 "$work/run"
export HOME=$work XDG_RUNTIME_DIR=$work/run XDG_CONFIG_HOME=$work/config XDG_CURRENT_DESKTOP=sway
export DBUS_SESSION_BUS_ADDRESS=unix:path=$work/run/bus
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export ASAN_OPTIONS=${ASAN_OPTIONS:+$ASAN_OPTIONS:}detect_leaks=0
trap 'kill $(jobs -p) 2>/dev/null; wait 2>/dev/null' EXIT

failures=0
check() {
	if [ $? = 0 ]; then
		printf '  ok    %s\n' "$1"
	else
		printf '  FAIL  %s\n' "$1"
		sed 's/^/        /' <<<"${out:-}"
		failures=$((failures + 1))
	fi
}
wait_for() {
	for _ in $(seq 100); do eval "$1" && return; sleep 0.1; done
	echo "timed out waiting for: $1"; tail -n 5 "$work"/*.log; exit 1
}

cat >"$work/sway.conf" <<EOF
xwayland disable
default_border none
output HEADLESS-1 resolution 800x600 position 0 0
output HEADLESS-2 resolution 400x300 position 800 0
workspace 1 output HEADLESS-1
assign [app_id="^org.example"] workspace 1
for_window [app_id="float|doomed"] floating enable, resize set 320 240, move position 40 40
EOF
sway -c "$work/sway.conf" >"$work/sway.log" 2>&1 &
wait_for '[ -S "$XDG_RUNTIME_DIR/wayland-1" ] && ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock >/dev/null 2>&1'
export WAYLAND_DISPLAY=wayland-1 SWAYSOCK=$(echo "$XDG_RUNTIME_DIR"/sway-ipc.*.sock)
swaymsg -q create_output
cat >"$work/bus.conf" <<EOF
<busconfig>
	<listen>$DBUS_SESSION_BUS_ADDRESS</listen>
	<policy context="default"><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/></policy>
</busconfig>
EOF
dbus-daemon --config-file="$work/bus.conf" --nofork --nopidfile >"$work/dbus.log" 2>&1 &
wait_for '[ -S "$XDG_RUNTIME_DIR/bus" ]'
pipewire >"$work/pipewire.log" 2>&1 &
"$window" org.example.tile ff00ff00 &
tile=$!
"$window" org.example.float ffff0000 pointer &
float=$!
wait_for '[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]'
wait_for 'swaymsg -t get_tree | grep -q org.example.float'

configure() { printf '%s\n' "$@" >"$work/config/xdg-desktop-portal-blit/config"; }
chooser() { configure '[default]' 'log=debug' "screenshots=$work/shots" '[sway]' "chooser=$1"; }
chooser 'grep -m1 output:HEADLESS-1'
"$portal" >"$work/portal.log" 2>&1 &
portal_pid=$!
wait_for 'busctl --user status org.freedesktop.impl.portal.desktop.blit >/dev/null 2>&1'

property() { busctl --user get-property org.freedesktop.impl.portal.desktop.blit /org/freedesktop/portal/desktop "$@"; }
field() { sed -n "s/.*\b$1 \([^ ]*\).*/\1/p" <<<"$2" | tail -1; }
shot() {
	local reply
	reply=$(busctl --user call org.freedesktop.impl.portal.desktop.blit /org/freedesktop/portal/desktop \
		org.freedesktop.impl.portal.Screenshot Screenshot 'ossa{sv}' /r/shot$RANDOM app "" 1 interactive b "$1")
	shot_response=$(awk '{ print $2 }' <<<"$reply")
	shot_file=$(sed -n 's|.*"uri" s "file://\([^"]*\)".*|\1|p' <<<"$reply")
}
pick() {
	busctl --user call org.freedesktop.impl.portal.desktop.blit /org/freedesktop/portal/desktop \
		org.freedesktop.impl.portal.Screenshot PickColor 'ossa{sv}' /r/pick$RANDOM app "" 0
}
png_size() { od -An -tu1 -j16 -N8 "$1" | awk '{ print $3 * 256 + $4 "x" $7 * 256 + $8 }'; }
gone() { ! busctl --user introspect org.freedesktop.impl.portal.desktop.blit "$1" >/dev/null 2>&1; }

echo "capabilities"
[ "$(property org.freedesktop.impl.portal.ScreenCast AvailableSourceTypes)" = "u 3" ]; check "outputs and windows are offered"
[ "$(property org.freedesktop.impl.portal.ScreenCast AvailableCursorModes)" = "u 7" ]; check "all cursor modes are offered"

echo "streams"
out=$("$client" -n 20)
[ "$(field frames "$out")" = 20 ] && [ "$(field pixel "$out")" = 0xff00 ]; check "an output streams what it shows"
chooser 'grep -m1 org.example.float'
out=$("$client" -t 2 -n 20)
[ "$(field format "$out")" = 320x240 ] && [ "$(field frames "$out")" = 20 ] && [ "$(field pixel "$out")" = 0xff0000 ]; check "a window streams its contents"
"$client" -t 2 -n 120 -w 10 >"$work/resize" &
sleep 1
swaymsg -q '[app_id=org.example.float] resize set 400 300'
wait $!
out=$(cat "$work/resize")
[ "$(field format "$out")" = 400x300 ] && [ "$(field frames "$out")" = 120 ]; check "a resized window renegotiates its stream"
swaymsg -q '[app_id=org.example.float] resize set 320 240'
"$window" org.example.doomed ff0000ff &
wait_for 'swaymsg -t get_tree | grep -q org.example.doomed'
chooser 'grep -m1 org.example.doomed'
"$client" -t 2 -n 100000 -w 20 >"$work/doomed" &
cast=$!
sleep 1
swaymsg -q '[app_id=org.example.doomed] kill'
wait $cast
out=$(cat "$work/doomed")
grep -q '^closed' <<<"$out" && gone "$(field session "$out")"; check "closing a window ends its session"

echo "pacing"
configure '[default]' 'max-fps=10' '[sway]' 'chooser=grep -m1 output:HEADLESS-1'
out=$("$client" -n 10 -f 30)
[ "$(field maxfps "$out")" = 10/1 ]; check "max-fps caps the negotiated rate"
awk "BEGIN { exit !($(field seconds "$out") >= 0.8) }"; check "frames arrive no faster than the cap"
chooser 'grep -m1 output:HEADLESS-1'
out=$("$client" -n 30 -f 30)
[ "$(field frames "$out")" = 30 ] && awk "BEGIN { exit !($(field seconds "$out") < 2) }"; check "frames keep up with a lower consumer rate"

echo "cursors"
out=$("$client" -c 4 -n 30)
[ "$(field cursor-visible "$out")" -gt 0 ]; check "the cursor position is sent"
[ "$(field cursor-bitmaps "$out")" -gt 0 ]; check "the cursor image is sent"
kill -USR1 $tile $float
out=$("$client" -c 4 -n 2 -w 2)
kill -USR1 $tile $float
[ "$(field cursor-only "$out")" -gt 0 ]; check "cursor moves arrive without new frames"
out=$("$client" -c 2 -n 10)
[ "$(field cursor-visible "$out")" = 0 ]; check "an embedded cursor carries no metadata"

echo "restore"
chooser 'grep -m1 org.example.float'
out=$("$client" -t 2)
float_id=$(field target "$out")
[ "$(field app_id "$out")" = org.example.float ]; check "window restore data names the app"
chooser 'exit 1'
out=$("$client" -r blit,output:HEADLESS-2)
[ "$(field target "$out")" = output:HEADLESS-2 ]; check "restore data skips the chooser"
out=$("$client" -t 2 -r blit,toplevel:closed,org.example.float)
[ "$(field target "$out")" = "$float_id" ]; check "a closed window restores to the only window of its app"
out=$("$client" -r blit,output:HEADLESS-1 -R)
[ "$(field selected "$out")" = 1 ]; check "restore data applies only to the call that carries it"
out=$("$client" -r someone-else,output:HEADLESS-1)
[ "$(field selected "$out")" = 1 ]; check "foreign restore data falls back to the chooser"

echo "chooser"
chooser "tee $work/stdin | grep -m1 toplevel; echo \"\$BLIT_TYPES\" >$work/types"
"$client" -t 2 >/dev/null
[ "$(cat "$work/types")" = "toplevel " ] && ! grep -qv '^toplevel:' "$work/stdin"; check "a window cast offers only windows"
chooser "tee $work/stdin | head -n1"
out=$("$client" -t 1)
grep -q '^output:HEADLESS-1	' "$work/stdin" && grep -q '^output:HEADLESS-2	' "$work/stdin" && ! grep -qv '^output:' "$work/stdin"; check "a monitor cast offers the outputs"
[ "$(field selected "$out")" = 0 ]; check "a dmenu-style line is accepted"
chooser 'echo "Monitor: HEADLESS-1"'
[ "$(field selected "$("$client")")" = 0 ]; check "an xdg-desktop-portal-wlr answer is accepted"
chooser 'echo region:0,0,800,600'
[ "$(field target "$("$client")")" = output:HEADLESS-1 ]; check "a region covering an output casts that output"
chooser 'echo region:0,0,10,10'
[ "$(field selected "$("$client")")" = 2 ]; check "a partial region is refused"
chooser 'echo point:10,10'
[ "$(field selected "$("$client")")" = 2 ]; check "a point is refused"
configure '[other]' 'chooser=echo output:HEADLESS-1'
[ "$(field selected "$("$client")")" = 2 ]; check "a desktop without a chooser fails"
configure '[sway]' 'chooser=exit 1' '[default]' 'chooser=echo output:HEADLESS-1'
[ "$(field selected "$("$client")")" = 1 ]; check "the desktop's section comes before [default]"
configure '[default]' 'chooser=echo output:HEADLESS-1'
[ "$(field selected "$("$client")")" = 0 ]; check "[default] applies to every desktop"

echo "sessions"
out=$("$client" -x)
gone "$(field session "$out")"; check "a session can be closed"
out=$("$client")
sleep 0.5
gone "$(field session "$out")" && grep -q "the portal frontend disconnected, closing its session $(field session "$out")" "$work/portal.log"; check "a session ends with its frontend"

echo "screenshots"
chooser 'grep -m1 org.example.float'
shot false
[ "$shot_response" = 0 ] && [ "$(dirname "$shot_file")" = "$work/shots" ] && [ "$(png_size "$shot_file")" = 1200x600 ]; check "the desktop spans every output"
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 320x240 ]; check "a window can be picked"
chooser 'echo region:10,20,100,50'
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 100x50 ]; check "a region is cropped"
chooser 'echo region:700,100,200,50'
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 200x50 ]; check "a region can span outputs"
chooser "echo '5,5 40x30'"
shot true
[ "$shot_response" = 0 ] && [ "$(png_size "$shot_file")" = 40x30 ]; check "slurp's format is a region"
chooser 'echo nonsense'
shot true
[ "$shot_response" = 1 ]; check "an unknown answer cancels"
chooser 'echo toplevel:nothing'
shot true
[ "$shot_response" = 2 ]; check "a missing source fails"
temporary=$XDG_RUNTIME_DIR/xdg-desktop-portal-blit
mkdir -p "$temporary"
touch -d '10 minutes ago' "$temporary/screenshot-old123.png" "$temporary/notes.png" "$work/shots/screenshot-old123.png"
touch "$temporary/screenshot-new123.png"
configure '[sway]' 'chooser=echo output:HEADLESS-1'
shot true
[ "$shot_response" = 0 ] && [ "$(dirname "$shot_file")" = "$temporary" ] && [ ! -e "$temporary/screenshot-old123.png" ] \
	&& [ -e "$temporary/screenshot-new123.png" ] && [ -e "$temporary/notes.png" ]; check "old screenshots are removed from the runtime directory"
[ -e "$work/shots/screenshot-old123.png" ]; check "a configured directory is never cleaned"

echo "colors"
chooser "echo point:60,60; echo \"\$BLIT_TYPES\" >$work/types"
out=$(pick)
[ "$out" = 'ua{sv} 0 1 "color" (ddd) 1 0 0' ] && [ "$(cat "$work/types")" = "point " ]; check "a point's color is picked"
chooser "echo '700,550 1x1'"
out=$(pick)
[ "$out" = 'ua{sv} 0 1 "color" (ddd) 0 1 0' ]; check "slurp's point format is accepted"
chooser 'echo output:HEADLESS-1'
out=$(pick)
[ "$out" = 'ua{sv} 2 0' ]; check "a source that is no point fails"
chooser 'echo point:5000,5000'
out=$(pick)
[ "$out" = 'ua{sv} 2 0' ]; check "a point on no output fails"
chooser 'exit 1'
out=$(pick)
[ "$out" = 'ua{sv} 1 0' ]; check "a cancelled chooser cancels"

echo "portal"
kill -0 $portal_pid; check "the portal is still running"
! grep -qE 'ERROR: AddressSanitizer|runtime error' "$work/portal.log"; check "the sanitizers found nothing"
grep -q '^debug: running the chooser' "$work/portal.log"; check "debug logging is configurable"

if [ $failures -gt 0 ]; then
	echo "$failures checks failed, logs in $work"
	exit 1
fi
rm -rf "$work"

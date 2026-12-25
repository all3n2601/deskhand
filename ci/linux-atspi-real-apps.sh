#!/bin/sh
# R2.10 beyond the fixtures: real applications from the Ubuntu archive, read through the real `deskhand` CLI over AT-SPI
# (ci/linux/real_apps_check.py). One fixture per toolkit has one layout; these are layouts nobody wrote for deskhand.
# Run inside:  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x1024x24" sh ci/linux-atspi-real-apps.sh
# Never on a person's desktop: the apps are started here, under Xvfb, and killed when their checks end.
set -u
DH=${DH:-./target/debug/deskhand}
export DH

export NO_AT_BRIDGE=0 GNOME_ACCESSIBILITY=1 GTK_A11Y=atspi
# no dconf in this session: GSettings in memory, so an app starts with its defaults and writes nothing anywhere
export GSETTINGS_BACKEND=memory
dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
  org.freedesktop.DBus.Properties.Set string:org.a11y.Status string:IsEnabled variant:boolean:true >/dev/null 2>&1 || true

openbox >/dev/null 2>&1 &
WM=$!
trap 'kill $WM 2>/dev/null || true' EXIT
for i in $(seq 1 20); do
  xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "window id" && break
  sleep 0.5
done

python3 -u ci/linux/real_apps_check.py "$@"

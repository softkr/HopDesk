#!/bin/sh
# Fetches the Lucide icons the launcher draws (assets/icons/lucide, ISC licensed) at a pinned version.
# The SVGs stay as published (24 px grid) except that the stroke is white, so egui can tint them to
# any palette color, and 1.5 px wide rather than 2, which matches the weight of the UI text. To add an icon: append its name (see lucide.dev) to ICONS, run
# this script, and add a variant to `widgets::Icon`.
set -eu

VERSION=1.74.0
ICONS="circle-alert circle-check ellipsis info laptop monitor pause play plus search server
settings shield-check square-terminal trash-2 refresh-cw sliders-horizontal
arrow-up hand lock mouse-pointer-2 screen-share"
BASE="https://unpkg.com/lucide-static@$VERSION"

cd "$(dirname "$0")/../assets/icons/lucide"
for name in $ICONS; do
    curl -sfL "$BASE/icons/$name.svg" | sed -e 's/currentColor/#fff/' -e 's/stroke-width="2"/stroke-width="1.5"/' > "$name.svg"
done
curl -sfL "$BASE/LICENSE" > LICENSE
echo "Fetched $(echo $ICONS | wc -w | tr -d ' ') icons from lucide-static $VERSION"

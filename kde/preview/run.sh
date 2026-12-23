#!/bin/sh
# Opens the preview. "run.sh light" or "run.sh dark" shows it in KDE's Breeze colours,
# without an argument it uses the current ones.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
case "${1:-}" in
    light) scheme=BreezeLight ;;
    dark) scheme=BreezeDark ;;
    "") scheme= ;;
    *) echo "usage: run.sh [light|dark]" >&2; exit 2 ;;
esac
if [ -n "$scheme" ]; then
    config=$(mktemp -d)
    trap 'rm -r "$config"' EXIT
    cp "/usr/share/color-schemes/$scheme.colors" "$config/kdeglobals"
    export XDG_CONFIG_HOME="$config"
fi
QT_QUICK_CONTROLS_STYLE=org.kde.desktop "${QML:-qml6}" "$here/Preview.qml"

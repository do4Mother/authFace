#!/bin/bash
# Adds or removes face unlock for the KDE lock screen.
#
#   lock-screen.sh install|remove
#
# Exit codes:
#   0  done
#   1  failed
#   3  nothing to do: not supported here, or not installed. Says why, unless
#      there is no KDE lock screen at all
#   4  a kde-face file that authFace did not create was left alone
#
# KDE's own `kde` file, which checks the password, is never touched. The PAM file
# is there only while the socket is: it goes in last and is removed first.
set -euo pipefail
export LC_ALL=C

SOURCE="$(dirname "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")")"
UNIT_DIR="/etc/systemd/system"
SOCKET="face-auth.socket"
SERVICE="face-auth@.service"
PAM_FILE="/etc/pam.d/kde-face"
VENDOR_FILE="/usr/lib/pam.d/kde-face"

NEW_FILE=""
WANTED_STATUS=0

# As in login-manager.sh: only a deliberate die() may report 3 or 4.
cleanup() {
    local status=$?
    [ -z "$NEW_FILE" ] || rm -f "$NEW_FILE"
    if [ "$status" -ne 0 ] && [ "$status" -ne "$WANTED_STATUS" ]; then
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT

die() {
    WANTED_STATUS="$1"
    echo "$2" >&2
    exit "$1"
}

exists() { [ -e "$1" ] || [ -L "$1" ]; }

is_ours() { [ -f "$1" ] && [ ! -L "$1" ] && grep -q '^# authface-created: ' "$1"; }

# replace_file <source> <destination> — atomically, mode 0644.
replace_file() {
    NEW_FILE="$(mktemp "$(dirname "$2")/.face-auth.XXXXXX")"
    cat "$1" >"$NEW_FILE"
    chmod 0644 "$NEW_FILE"
    # On disk before the rename, or a power loss could leave an empty file.
    sync "$NEW_FILE"
    mv -fT "$NEW_FILE" "$2"
    NEW_FILE=""
}

# Exits unless the lock screen looks for a kde-face service.
require_greeter() {
    local greeter found=""
    for greeter in /usr/lib/kscreenlocker_greet /usr/libexec/kscreenlocker_greet \
                   /usr/lib/*/libexec/kscreenlocker_greet; do
        [ -f "$greeter" ] || continue
        found=1
        # Qt stores the name as UTF-16, so drop the zero bytes. Not grep -q: it
        # stops reading early, and pipefail would report that as a failure.
        [ "$(tr -d '\0' <"$greeter" | grep -acF kde-face)" = 0 ] || return 0
    done
    [ -n "$found" ] || { WANTED_STATUS=3; exit 3; }
    die 3 "This version of the KDE lock screen does not support face unlock, skipping."
}

selinux_on() {
    [ -e /sys/fs/selinux/enforce ] \
        || { command -v selinuxenabled >/dev/null && selinuxenabled; }
}

# The socket unit goes last. systemctl cannot stop the socket without it, so an
# interrupted removal can still be finished.
remove_units() {
    if exists "$UNIT_DIR/$SOCKET"; then
        systemctl disable --now "$SOCKET" || return 1
    fi
    rm -f "$UNIT_DIR/$SERVICE" || return 1
    rm -f "$UNIT_DIR/$SOCKET" || return 1
    systemctl daemon-reload
}

# start_socket <changed>
start_socket() {
    systemctl daemon-reload || return 1
    systemctl enable --now "$SOCKET" || return 1
    # An active socket keeps its old settings until then.
    [ -z "$1" ] || systemctl restart "$SOCKET"
}

install_lock_screen() {
    local changed=""
    require_greeter
    [ -f /etc/pam.d/kde ] || [ -f /usr/lib/pam.d/kde ] \
        || die 3 "The KDE lock screen has no PAM file, skipping."
    command -v systemctl >/dev/null && systemctl show -p Version >/dev/null 2>&1 \
        || die 3 "systemd is not running, skipping the KDE lock screen."
    if selinux_on; then
        die 3 "SELinux is on, which is not supported for the KDE lock screen, skipping."
    fi

    if exists "$PAM_FILE"; then
        is_ours "$PAM_FILE" || die 4 "Warning: $PAM_FILE was not created by authFace; leaving it alone."
    elif exists "$VENDOR_FILE"; then
        die 4 "Warning: $VENDOR_FILE was not created by authFace; leaving it alone."
    fi

    if exists "$UNIT_DIR/$SOCKET" && ! cmp -s "$SOURCE/systemd/$SOCKET" "$UNIT_DIR/$SOCKET"; then
        changed=1
    fi
    replace_file "$SOURCE/systemd/$SERVICE" "$UNIT_DIR/$SERVICE"
    replace_file "$SOURCE/systemd/$SOCKET" "$UNIT_DIR/$SOCKET"
    if ! start_socket "$changed"; then
        rm -f "$PAM_FILE"
        remove_units || true
        die 1 "$SOCKET could not be started."
    fi
    replace_file "$SOURCE/pam/kde-face" "$PAM_FILE"
    echo "Created $PAM_FILE"
}

remove_lock_screen() {
    local foreign="" found=""
    if is_ours "$PAM_FILE"; then
        rm "$PAM_FILE"
        echo "Removed $PAM_FILE"
        found=1
    elif exists "$PAM_FILE"; then
        foreign=1
    fi

    if exists "$UNIT_DIR/$SOCKET" || exists "$UNIT_DIR/$SERVICE"; then
        remove_units || die 1 "$SOCKET and $SERVICE could not be removed from $UNIT_DIR."
        echo "Removed $SOCKET and $SERVICE"
        found=1
    fi

    [ -z "$foreign" ] || die 4 "Note: $PAM_FILE was not created by authFace; leaving it alone."
    [ -n "$found" ] || die 3 "Face unlock for the KDE lock screen is not installed."
}

[ "$#" -eq 1 ] || die 1 "Usage: lock-screen.sh install|remove"
case "$1" in
    install|remove) "${1}_lock_screen" ;;
    *) die 1 "Usage: lock-screen.sh install|remove" ;;
esac

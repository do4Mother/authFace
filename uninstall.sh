#!/bin/bash
set -euo pipefail

PURGE=false
GUI_ONLY=false
KDE_ONLY=false

for arg in "$@"; do
    case "$arg" in
        --purge) PURGE=true ;;
        --gui)   GUI_ONLY=true ;;
        --kde)   KDE_ONLY=true ;;
    esac
done

# ---- Detect actual user (handles sudo) ----
if [ -n "${SUDO_USER:-}" ]; then
    ACTUAL_USER="$SUDO_USER"
    ACTUAL_HOME=$(getent passwd "$SUDO_USER" | cut -d: -f6)
else
    ACTUAL_USER="${USER:-$(id -un)}"
    ACTUAL_HOME="${HOME:-$(getent passwd "$ACTUAL_USER" | cut -d: -f6)}"
fi

# ---- Check if /usr is writable (immutable FS detection) ----
USR_WRITABLE=false
if touch /usr/share/.face-auth-write-test 2>/dev/null; then
    rm -f /usr/share/.face-auth-write-test
    USR_WRITABLE=true
fi

BIN_DIR="/usr/local/bin"
SHARE_DIR="/usr/local/share/face-auth"
CONFIG_DIR="/etc"
PAM_DIR="/etc/pam.d"
VAR_DIR="/var/lib/face-auth"
MODULE="/usr/local/lib/security/pam_authface.so"
SCRIPT_DIR="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
LOGIN_MANAGER="$SCRIPT_DIR/pam/login-manager.sh"
LOCK_SCREEN="$SCRIPT_DIR/pam/lock-screen.sh"

if [ "$USR_WRITABLE" = true ]; then
    ICON_DIR="/usr/share/icons/hicolor/scalable/apps"
    APP_DIR="/usr/share/applications"
    GUI_DATA_DIR="/usr/local/share/face-auth-gtk"
else
    ICON_DIR="${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/icons/hicolor/scalable/apps"
    APP_DIR="${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/applications"
    GUI_DATA_DIR="${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/face-auth-gtk"
fi

# The page of KDE's System Settings. The program that runs as root goes first.
remove_kde_page() {
    local dir
    rm -f /usr/local/libexec/face-setup /usr/local/libexec/face-setup.new
    rm -f /usr/share/polkit-1/actions/com.github.pfalkingham.authface.policy
    rm -f /usr/share/applications/kcm_authface.desktop
    for dir in /usr/lib /usr/lib64 /usr/lib/*; do
        rm -f "$dir/qt6/plugins/plasma/kcms/systemsettings/"kcm_authface.so{,.new}
    done
    rmdir /usr/local/libexec 2>/dev/null || true
}

if [ "$KDE_ONLY" = true ]; then
    echo "Removing the page from KDE's System Settings..."
    remove_kde_page
    echo "Done. Face unlock and your registered face are unchanged."
    exit 0
fi

if [ "$GUI_ONLY" = true ]; then
    echo "Removing GUI binary..."
    rm -f "$BIN_DIR/face-auth-gtk"
    rm -f "${XDG_BIN_HOME:-$ACTUAL_HOME/.local/bin}/face-auth-gtk"

    echo "Removing desktop file..."
    rm -f "$APP_DIR/com.github.pfalkingham.face-auth-gtk.desktop"

    echo "Removing icon..."
    rm -f "$ICON_DIR/com.github.pfalkingham.face-auth-gtk.svg"

    echo "Removing GUI data..."
    rm -rf "$GUI_DATA_DIR"

    echo ""
    echo "GUI uninstall complete!"
    exit 0
fi

# ---- Stored login passwords ----
#
# These always go, also without --purge, and first, so that no later failure can
# leave them behind. Looking for the files covers users whose account is gone
# and what an interrupted `face-wallet store` left.

# stored_passwords <find actions...> — never follows links inside the store.
stored_passwords() {
    [ -d "$VAR_DIR" ] || return 0
    find -P "$VAR_DIR/" -mindepth 2 -maxdepth 2 ! -type d \
        \( -name password.cred -o -name '.password.cred.*' \) "$@"
}

echo "Removing stored login passwords..."
PASSWORDS_LEFT=false
PASSWORDS_REMOVED="$(stored_passwords -delete -print)" || PASSWORDS_LEFT=true

# ---- KDE lock screen ----

LOCK_SCREEN_PROBLEM=""
if [ -f "$LOCK_SCREEN" ]; then
    status=0
    output="$(bash "$LOCK_SCREEN" remove 2>&1)" || status=$?
    # 3: nothing to remove. 4: another program's file, which stays.
    if [ "$status" -ne 3 ]; then
        echo "Removing face unlock from the KDE lock screen..."
        [ -z "$output" ] || echo "$output"
    fi
    case "$status" in
        0|3|4) ;;
        *) LOCK_SCREEN_PROBLEM="the error is shown above" ;;
    esac
elif [ -e /etc/systemd/system/face-auth.socket ] \
    || [ -e /etc/systemd/system/face-auth@.service ] \
    || grep -qs '^# authface-created: ' "$PAM_DIR/kde-fingerprint"; then
    LOCK_SCREEN_PROBLEM="$LOCK_SCREEN is missing"
fi

# ---- Login managers ----
#
# The PAM files are cleaned before any program is deleted, and the module is only
# deleted once nothing in /etc/pam.d mentions it.

# Does this file mention the module? One that cannot be read counts as if it
# does; a missing one, or a dangling symlink, does not.
mentions_module() {
    local status=0
    [ -f "$1" ] || return 1
    grep -qF "$(basename "$MODULE")" "$1" || status=$?
    [ "$status" -ne 1 ]
}

# Files in /etc/pam.d that mention the module, through symlinks too.
module_references() {
    local file
    [ -d "$PAM_DIR" ] || return 0
    find -L "$PAM_DIR" -type f -print0 | while IFS= read -r -d '' file; do
        ! mentions_module "$file" || echo "$file"
    done
}

KEEP_REASONS=()
if [ -f "$LOGIN_MANAGER" ]; then
    echo "Removing face login from the login managers..."
    for service in plasmalogin sddm; do
        # login-manager.sh refuses every symlink, even one without our block.
        if [ -L "$PAM_DIR/$service" ] && ! mentions_module "$PAM_DIR/$service"; then
            continue
        fi
        status=0
        output="$(bash "$LOGIN_MANAGER" remove "$service" 2>&1)" || status=$?
        # 3: nothing to remove.
        [ "$status" -ne 3 ] || continue
        [ -z "$output" ] || echo "$output"
        [ "$status" -eq 0 ] \
            || KEEP_REASONS+=("the authFace block could not be removed from $PAM_DIR/$service")
    done
elif [ -e "$MODULE" ] || [ -n "$(module_references)" ]; then
    KEEP_REASONS+=("$LOGIN_MANAGER is missing, so the login managers were not cleaned up")
fi

while IFS= read -r file; do
    [ -z "$file" ] || KEEP_REASONS+=("$file still refers to it")
done <<<"$(module_references)"

if [ "${#KEEP_REASONS[@]}" -eq 0 ]; then
    rm -f "$MODULE"
fi

echo "Removing binaries..."
rm -f "$BIN_DIR/face-auth"
rm -f "$BIN_DIR/face-enroll"
rm -f "$BIN_DIR/face-wallet"
rm -f "$BIN_DIR/face-auth-gtk"

echo "Removing the page from KDE's System Settings..."
remove_kde_page

echo "Removing model and SELinux policy..."
rm -rf "$SHARE_DIR"

echo "Removing config..."
rm -f "$CONFIG_DIR/face-auth.toml"

echo "Removing desktop entry and icon..."
rm -f "$APP_DIR/com.github.pfalkingham.face-auth-gtk.desktop"
rm -f "${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/applications/com.github.pfalkingham.face-auth-gtk.desktop"
rm -f "$ICON_DIR/com.github.pfalkingham.face-auth-gtk.svg"
rm -f "${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/icons/hicolor/scalable/apps/com.github.pfalkingham.face-auth-gtk.svg"
rm -rf "$GUI_DATA_DIR"
rm -rf "${XDG_DATA_HOME:-$ACTUAL_HOME/.local/share}/face-auth-gtk"

echo "Restoring PAM configs..."
for service in sudo swaylock gdm-password; do
    conf="$PAM_DIR/$service"
    if [ -f "$conf.face-auth.bak" ]; then
        mv "$conf.face-auth.bak" "$conf"
        echo "Restored $conf from backup"
    else
        # Anchored to our own stanza: a bare /face-auth/d would delete any
        # unrelated line that happens to mention it.
        sed -i '/pam_exec\.so.*face-auth/d' "$conf" 2>/dev/null || true
        echo "Cleaned $conf"
    fi
done

# Content as in deploy.sh. Anything else is not ours.
SUDO_TIMEOUT="/etc/sudoers.d/face-auth-timeout"
if [ ! -L "$SUDO_TIMEOUT" ] && [ -f "$SUDO_TIMEOUT" ] \
    && [ "$(cat "$SUDO_TIMEOUT")" = "Defaults timestamp_timeout=0" ]; then
    rm -f "$SUDO_TIMEOUT"
    echo "Removed $SUDO_TIMEOUT: sudo remembers a success again"
elif [ -L "$SUDO_TIMEOUT" ] || [ -e "$SUDO_TIMEOUT" ]; then
    echo "$SUDO_TIMEOUT has other settings than ours and was kept."
fi

echo "Removing SELinux policy module..."
semodule -r face_auth 2>/dev/null || true

PURGE_FAILED=false
echo ""
if [ "$PURGE" = true ]; then
    echo "Removing user embeddings..."
    if rm -rf /var/lib/face-auth/; then
        PASSWORDS_LEFT=false
    else
        PURGE_FAILED=true
    fi
else
    echo "Note: User embeddings in /var/lib/face-auth/ were preserved."
    echo "Remove them manually with: sudo rm -rf /var/lib/face-auth/"
    echo "Or run again with --purge to remove them automatically."
fi

if [ "$PASSWORDS_LEFT" = false ] && [ -n "$PASSWORDS_REMOVED" ]; then
    echo "The stored login passwords (for KWallet) were removed."
fi

NOT_FINISHED=false
if [ "$PASSWORDS_LEFT" = true ] || [ "$PURGE_FAILED" = true ] \
    || [ -n "$LOCK_SCREEN_PROBLEM" ] || [ "${#KEEP_REASONS[@]}" -gt 0 ]; then
    NOT_FINISHED=true
    echo ""
    echo "=== Uninstall is NOT finished ==="
fi

if [ "$PASSWORDS_LEFT" = true ]; then
    echo ""
    echo "Deleting the stored login passwords in $VAR_DIR failed. Files left:"
    stored_passwords -printf '  %p\n' || true
    echo "The error is shown above. Delete the files as root, or solve the problem"
    echo "and run uninstall.sh again with sudo."
fi

if [ "$PURGE_FAILED" = true ]; then
    echo ""
    echo "Deleting $VAR_DIR, where the face templates are, failed. The error is"
    echo "shown above. Solve the problem and run uninstall.sh --purge again with sudo."
fi

if [ -n "$LOCK_SCREEN_PROBLEM" ]; then
    echo ""
    echo "Removing face unlock from the KDE lock screen failed: $LOCK_SCREEN_PROBLEM."
    echo "Password unlock is unchanged. Solve the problem and run uninstall.sh again"
    echo "with sudo, from a complete copy of the repository."
fi

if [ "${#KEEP_REASONS[@]}" -gt 0 ]; then
    echo ""
    if [ -e "$MODULE" ]; then
        echo "$MODULE was kept, because:"
    else
        echo "$MODULE is not installed, but:"
    fi
    printf '  - %s\n' "${KEEP_REASONS[@]}"
    echo ""
    echo "Password login is unchanged. To finish:"
    echo "  1. In each PAM file named above, put back the line quoted after"
    echo "     \"original:\" in the \"# authface-begin\" marker, and delete everything"
    echo "     from that marker to \"# authface-end\". Remove any other line that"
    echo "     mentions $(basename "$MODULE")."
    echo "  2. Run uninstall.sh again, from a complete copy of the repository."
fi

if [ "$NOT_FINISHED" = true ]; then
    exit 1
fi

echo ""
if [ "$PURGE" = true ]; then
    echo "Uninstall complete (including user embeddings)."
else
    echo "Uninstall complete!"
fi

#!/bin/bash
set -euo pipefail

# Both models are in InsightFace's buffalo_sc package.
MODEL_URL="https://github.com/deepinsight/insightface/releases/download/v0.7/buffalo_sc.zip"
MODEL_CHECKSUM="9cc6e4a75f0e2bf0b1aed94578f144d15175f357bdc05e815e5c4a02b319eb4f"
DETECTOR_CHECKSUM="5e4447f50245bbd7966bd6c0fa52938c61474a04ec7def48753668a9d8b4ea3a"

BIN_DIR="/usr/local/bin"
SHARE_DIR="/usr/local/share/face-auth"
CONFIG_DIR="/etc"
PAM_DIR="/etc/pam.d"
VAR_DIR="/var/lib/face-auth"
SELINUX_DIR="/usr/local/share/face-auth/selinux"
MODULE="/usr/local/lib/security/pam_authface.so"

# Also in uninstall.sh, which removes the file only if it has this content.
SUDO_TIMEOUT="/etc/sudoers.d/face-auth-timeout"
SUDO_TIMEOUT_LINE="Defaults timestamp_timeout=0"

PAM_LINE="auth       sufficient  pam_exec.so quiet /usr/local/bin/face-auth"

if [ "$(id -u)" -ne 0 ]; then
    echo "Error: this script installs into /usr/local, /etc and /var/lib — run it with sudo."
    exit 1
fi

ACTUAL_USER="${SUDO_USER:-${USER:-$(id -un)}}"

# ---- Build ----
MUSL_TARGET="x86_64-unknown-linux-musl"
ARTIFACT_DIR="target/$MUSL_TARGET/release"
# glibc, for the host: the login process loads it.
MODULE_ARTIFACT="target/release/libpam_authface.so"

# Locate cargo. This script runs under sudo, and root's PATH normally does not
# include the invoking user's rustup installation, so look there as well.
find_cargo() {
    if command -v cargo &>/dev/null; then
        command -v cargo
        return 0
    fi
    if [ -n "${SUDO_USER:-}" ]; then
        local user_home
        user_home="$(getent passwd "$SUDO_USER" | cut -d: -f6)"
        if [ -n "$user_home" ] && [ -x "$user_home/.cargo/bin/cargo" ]; then
            echo "$user_home/.cargo/bin/cargo"
            return 0
        fi
    fi
    return 1
}

# Build as the invoking user, never as root: cargo fetches crates and runs
# build scripts, and root-owned files left in target/ break their next build.
as_user() {
    if [ -n "${SUDO_USER:-}" ] && [ "$(id -u)" -eq 0 ]; then
        sudo -u "$SUDO_USER" -H "$@"
    else
        "$@"
    fi
}

build_with_cargo() {
    local cargo="$1"
    if ! as_user "$cargo" build --release --target "$MUSL_TARGET" \
            -p face-auth -p face-enroll; then
        echo ""
        echo "Build failed. If the error mentions a missing target, add it with:"
        echo "  rustup target add $MUSL_TARGET"
        echo "or, with Arch's own rust package:"
        echo "  sudo pacman -S --needed rust-musl musl"
        return 1
    fi
}

# artifact_state <file>... — missing, stale (a build input is newer than one of
# them) or current. Without this an upgrade would install the previous build.
artifact_state() {
    local artifact
    for artifact in "$@"; do
        [ -f "$artifact" ] || { echo missing; return; }
    done
    for artifact in "$@"; do
        if [ -n "$(find Cargo.toml Cargo.lock crates -type f \
                ! -name '*~' ! -name '*.sw[op]' \
                -newer "$artifact" -print -quit 2>/dev/null)" ]; then
            echo stale
            return
        fi
    done
    echo current
}

BINARIES_STATE="$(artifact_state "$ARTIFACT_DIR/face-auth" "$ARTIFACT_DIR/face-enroll")"
if [ "$BINARIES_STATE" = current ] && [ -z "${FACE_AUTH_FORCE_BUILD:-}" ]; then
    echo "Using pre-built binaries from $ARTIFACT_DIR/"
elif CARGO_BIN="$(find_cargo)"; then
    echo "Building face-auth with $CARGO_BIN..."
    build_with_cargo "$CARGO_BIN" || exit 1
else
    CONTAINER_ENGINE=""
    for engine in podman docker; do
        command -v "$engine" &>/dev/null && { CONTAINER_ENGINE="$engine"; break; }
    done

    if [ "$BINARIES_STATE" = stale ]; then
        echo "Error: the binaries in $ARTIFACT_DIR/ are older than the sources,"
        echo "and no Rust toolchain was found to rebuild them."
        echo ""
        echo "If you have just rebuilt them and cargo had nothing to do, mark them current:"
        echo "  touch $ARTIFACT_DIR/face-auth $ARTIFACT_DIR/face-enroll"
    else
        echo "Error: no Rust toolchain found, and no pre-built binaries in $ARTIFACT_DIR/."
    fi
    echo ""

    if [ -n "$CONTAINER_ENGINE" ]; then
        # Deliberately not run from here: this script is under sudo, and
        # rootless $CONTAINER_ENGINE driven through `sudo -u` frequently fails
        # on a missing XDG_RUNTIME_DIR. Running it directly is reliable, and
        # keeps the build artifacts owned by you.
        echo "Option 1 — build in a container, no toolchain needed."
        echo "Run this as yourself (NOT with sudo), then re-run sudo ./deploy.sh:"
        echo ""
        echo "  $CONTAINER_ENGINE run --rm -v \"\$PWD\":/src:Z -w /src \\"
        echo "    docker.io/library/rust:alpine \\"
        echo "    sh -c 'apk add --no-cache musl-dev && \\"
        echo "           cargo build --release --target $MUSL_TARGET \\"
        echo "             -p face-auth -p face-enroll && \\"
        echo "           touch $ARTIFACT_DIR/face-auth $ARTIFACT_DIR/face-enroll'"
        echo ""
        echo "Option 2 — install a Rust toolchain:"
    else
        echo "Install a Rust toolchain:"
    fi

    echo "  Arch/CachyOS:  sudo pacman -S --needed rust rust-musl musl"
    echo "  Fedora:        sudo dnf install rust cargo"
    echo "  Or rustup:     curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
    echo "  With rustup, then:  rustup target add $MUSL_TARGET"
    echo ""
    echo "Either way, re-run sudo ./deploy.sh afterwards."
    exit 1
fi

for bin in face-auth face-enroll; do
    if [ ! -f "$ARTIFACT_DIR/$bin" ]; then
        echo "Error: expected $ARTIFACT_DIR/$bin after the build, but it is missing."
        exit 1
    fi
done

# The module is only needed by the login managers, so without it the rest of
# the install goes ahead.
MODULE_PROBLEM=""
MODULE_STATE="$(artifact_state "$MODULE_ARTIFACT")"
if [ "$MODULE_STATE" = current ] && [ -z "${FACE_AUTH_FORCE_BUILD:-}" ]; then
    echo "Using pre-built PAM module $MODULE_ARTIFACT"
elif CARGO_BIN="$(find_cargo)"; then
    echo "Building the PAM module with $CARGO_BIN..."
    if ! as_user "$CARGO_BIN" build --release -p pam-authface; then
        MODULE_PROBLEM="the PAM module could not be built"
    elif [ ! -f "$MODULE_ARTIFACT" ]; then
        MODULE_PROBLEM="the build did not produce $MODULE_ARTIFACT"
    fi
elif [ "$MODULE_STATE" = stale ]; then
    MODULE_PROBLEM="$MODULE_ARTIFACT is older than the sources and there is no Rust toolchain to rebuild it"
else
    MODULE_PROBLEM="there is no $MODULE_ARTIFACT and no Rust toolchain to build it"
fi

# ---- Install models ----
# Before the binaries, which need them: if this fails, an installed earlier
# version keeps working.
# Staged in a private mktemp directory. A fixed /tmp path can be pre-created by
# another user, who then owns it and can swap the file between the checksum
# check and the install.
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# GitHub release downloads redirect to a CDN that intermittently resets the
# connection mid-handshake ("TLS connect error: unexpected eof while reading").
# Retry rather than abandoning a half-finished install; --retry-all-errors so
# a reset connection counts, not just a retryable HTTP status.
# verify <file> <expected-sha256> — applied to every model, however it arrived.
# A file staged in models/ is no more trusted than one off the network.
verify() {
    local file="$1" want="$2"
    if ! echo "$want  $file" | sha256sum -c --status -; then
        echo "Error: checksum mismatch for $file"
        echo "  expected: $want"
        echo "  actual:   $(sha256sum "$file" | cut -d' ' -f1)"
        echo "Refusing to install a model that is not the one this release pins."
        return 1
    fi
    echo "  checksum OK: $(basename "$file")"
}

# fetch <url> <dest> <manual-recovery-hint>
fetch() {
    local url="$1" dest="$2" hint="$3"
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors \
         --connect-timeout 20 -o "$dest" "$url" && return 0

    echo ""
    echo "Download failed after retries: $url"
    echo ""
    echo "This script prefers a local copy over downloading, so you can place the"
    echo "file yourself and re-run:"
    echo ""
    echo "$hint"
    return 1
}

# install_model <name> <expected-sha256> — from models/ if there, or else from
# the package, which is downloaded at most once.
install_model() {
    local name="$1" want="$2" source="models/$1"
    if [ -f "$SHARE_DIR/$name" ]; then
        if verify "$SHARE_DIR/$name" "$want"; then
            echo "$name is already installed"
            return 0
        fi
        echo "Replacing it."
    fi
    if [ ! -f "$source" ]; then
        source="$WORK_DIR/$name"
        if [ ! -f "$WORK_DIR/buffalo_sc.zip" ]; then
            echo "Downloading models from InsightFace..."
            fetch "$MODEL_URL" "$WORK_DIR/buffalo_sc.zip" \
                "  mkdir -p models
  curl -fL -o /tmp/buffalo_sc.zip '$MODEL_URL'
  unzip -j /tmp/buffalo_sc.zip '*.onnx' -d models/" || return 1
        fi
        unzip -ojq "$WORK_DIR/buffalo_sc.zip" "*$name" -d "$WORK_DIR/" || return 1
    fi
    verify "$source" "$want" || return 1
    # Checked one by one: the caller's `||` turns `set -e` off in here. Renamed
    # into place, so that a full disk cannot leave half a model.
    install -Dm644 "$source" "$SHARE_DIR/$name.new" || return 1
    mv -f "$SHARE_DIR/$name.new" "$SHARE_DIR/$name" || return 1
    echo "Installed $name"
}

echo "Installing models..."
install_model w600k_mbf.onnx "$MODEL_CHECKSUM" || exit 1
install_model det_500m.onnx "$DETECTOR_CHECKSUM" || exit 1
# ---- Install binaries ----
echo "Installing binaries..."
install -Dm755 "$ARTIFACT_DIR/face-auth" "$BIN_DIR/face-auth"
install -Dm755 "$ARTIFACT_DIR/face-enroll" "$BIN_DIR/face-enroll"
install -Dm755 wallet/face-wallet "$BIN_DIR/face-wallet"

# The detector of earlier versions, which nothing uses any more.
rm -f "$SHARE_DIR/version-slim-320.onnx"

echo "Installing config..."
if [ -f "$CONFIG_DIR/face-auth.toml" ]; then
    echo "Keeping existing $CONFIG_DIR/face-auth.toml"
else
    install -Dm644 config/face-auth.toml.example "$CONFIG_DIR/face-auth.toml"
fi

# ---- PAM setup ----
echo "Installing PAM configs..."
for service in sudo swaylock gdm-password; do
    conf="$PAM_DIR/$service"
    if [ ! -f "$conf" ]; then
        echo "Warning: $conf not found, skipping"
        continue
    fi
    # Our line from an earlier install goes first, so the backup never has it.
    # Not before this point: a build or download that fails must leave a
    # working setup alone.
    sed -i '/pam_exec\.so.*face-auth/d' "$conf" 2>/dev/null || true
    cp "$conf" "$conf.face-auth.bak"

    if [ "$service" = "gdm-password" ] && grep -q "pam_selinux_permit\.so" "$conf"; then
        # Insert after pam_selinux_permit.so (Fedora lock screen)
        sed -i "/^auth.*pam_selinux_permit\.so\$/a $PAM_LINE" "$conf"
    else
        # Insert after #%PAM-1.0, which must remain the first line
        sed -i "/^#%PAM-1\.0/a $PAM_LINE" "$conf"
    fi

    # sed silently does nothing when the anchor is absent, which would leave
    # the service unconfigured while the script still reported success.
    if grep -q "pam_exec\.so.*face-auth" "$conf"; then
        echo "Updated $conf (backup at $conf.face-auth.bak)"
    else
        echo "Warning: could not find an insertion point in $conf."
        echo "         Add this line manually, after the first line:"
        echo "           $PAM_LINE"
    fi
done

# ---- Login managers ----
LOGIN_CONFIGURED=()
# Repeated at the end.
WARNINGS=()

warn() {
    echo "Warning: $1"
    WARNINGS+=("Warning: $1")
}

# ---- sudo ----
#
# face-auth asks before it scans for sudo, but sudo does not run it again for
# about 5 minutes after a success in the same terminal. A program there could use
# sudo unnoticed in that time.

# Fails without touching what is there. A broken file would stop sudo from working,
# so it is checked first. sudo ignores names with a dot, such as the temporary one.
install_sudo_timeout() {
    local checked
    [ -d "$(dirname "$SUDO_TIMEOUT")" ] || return 1
    checked="$(mktemp)" || return 1
    if echo "$SUDO_TIMEOUT_LINE" >"$checked" && visudo -cf "$checked" >/dev/null \
        && install -o root -g root -m 0440 "$checked" "$SUDO_TIMEOUT.new" \
        && mv -f "$SUDO_TIMEOUT.new" "$SUDO_TIMEOUT"; then
        rm -f "$checked"
        return 0
    fi
    rm -f "$checked" "$SUDO_TIMEOUT.new"
    return 1
}

if grep -qs "pam_exec\.so.*face-auth" "$PAM_DIR/sudo"; then
    if [ -L "$SUDO_TIMEOUT" ] || { [ -e "$SUDO_TIMEOUT" ] \
        && [ "$(cat "$SUDO_TIMEOUT")" != "$SUDO_TIMEOUT_LINE" ]; }; then
        echo "$SUDO_TIMEOUT has other settings than ours and was kept."
    elif [ -e "$SUDO_TIMEOUT" ] || install_sudo_timeout; then
        echo "sudo now asks every time, also for a password ($SUDO_TIMEOUT)"
    else
        warn "sudo still remembers a success for a few minutes, because $SUDO_TIMEOUT could not be installed. Programs in the same terminal can use sudo unnoticed in that time."
    fi
    [ -x /usr/bin/notify-send ] \
        || warn "/usr/bin/notify-send is missing, so sudo cannot ask before a face scan and will want the password. Install libnotify."
fi

if grep -qE '^[[:space:]]*detector_model_path[[:space:]]*=.*version-slim-320' "$CONFIG_DIR/face-auth.toml"; then
    warn "remove the detector_model_path line from $CONFIG_DIR/face-auth.toml. It names the detector of an earlier version, and face unlock does not work until it is gone."
fi

login_manager_present() {
    local service dir
    for service in plasmalogin sddm; do
        for dir in "$PAM_DIR" /usr/lib/pam.d; do
            [ ! -e "$dir/$service" ] || return 0
        done
    done
    return 1
}

# A login process may have the installed module mapped, so the new one is
# renamed into place instead of being written over it.
install_module() {
    local dir new
    dir="$(dirname "$MODULE")"
    [ -d "$dir" ] || install -d -o root -g root -m 0755 "$dir" || return 1
    new="$(mktemp "$dir/.pam_authface.XXXXXX")" || return 1
    if install -o root -g root -m 0755 "$MODULE_ARTIFACT" "$new" \
       && sync "$new" && mv -fT "$new" "$MODULE"; then
        return 0
    fi
    rm -f "$new"
    return 1
}

if [ -z "$MODULE_PROBLEM" ]; then
    echo "Installing PAM module..."
    install_module || MODULE_PROBLEM="$MODULE could not be written"
fi

if [ -z "$MODULE_PROBLEM" ]; then
    # Only now that the module is in place may a PAM file refer to it.
    for service in plasmalogin sddm; do
        status=0
        output="$(bash pam/login-manager.sh install "$service" 2>&1)" || status=$?
        # 3: this login manager is not installed.
        [ "$status" -ne 3 ] || continue
        [ -z "$output" ] || echo "$output"
        case "$status" in
            0) LOGIN_CONFIGURED+=("$service") ;;
            4) warn "$service was not configured for face login: $PAM_DIR/$service has an unsupported layout or an edited authFace block. Its password login is unchanged." ;;
            *) warn "$service was not configured for face login: updating $PAM_DIR/$service failed. Its password login is unchanged." ;;
        esac
    done
elif login_manager_present; then
    warn "login managers (Plasma Login Manager, SDDM) were skipped: $MODULE_PROBLEM. Their password login is unchanged."
    if [ -f "$MODULE" ]; then
        echo "The PAM module from an earlier install stays in place."
    else
        # Do not leave a block from an earlier install without its module.
        for service in plasmalogin sddm; do
            grep -qsF "$MODULE" "$PAM_DIR/$service" || continue
            bash pam/login-manager.sh remove "$service" \
                || warn "$PAM_DIR/$service refers to $MODULE, which is not installed, and could not be cleaned up. Fix that file by hand, as described above, before logging out."
        done
    fi
fi

# ---- SELinux policy (for lock screen) ----
if command -v checkmodule &>/dev/null && command -v semodule_package &>/dev/null; then
    echo "Installing SELinux policy module for lock-screen camera access..."
    mkdir -p "$SELINUX_DIR"
    cp selinux/face-auth.te "$SELINUX_DIR/face_auth.te"
    checkmodule -M -m -o "$SELINUX_DIR/face_auth.mod" "$SELINUX_DIR/face_auth.te"
    semodule_package -o "$SELINUX_DIR/face_auth.pp" -m "$SELINUX_DIR/face_auth.mod"
    semodule -i "$SELINUX_DIR/face_auth.pp"
    echo "SELinux policy installed"
else
    echo "Warning: SELinux tools not found. To enable lock-screen support, install:"
    echo "  sudo dnf install policycoreutils"
    echo "Then compile and install the policy from selinux/face-auth.te"
fi

# ---- Embeddings directory ----
#
# Face templates are authentication data. Anything that can write them can
# choose whose face unlocks an account, so the store is root-owned and 0700 and
# enrolment goes through sudo/pkexec. Earlier versions made this 1777 with
# user-owned subdirectories, which let any local user create a template
# directory for an account that had not enrolled yet.
echo "Securing embeddings directory..."
install -d -o root -g root -m 0700 "$VAR_DIR"

if [ -n "$(find "$VAR_DIR" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]; then
    # Existing templates are kept; only their ownership and modes change.
    #
    # This directory may have been world-writable before this release, so treat
    # what is in it as untrusted. Anything that is not a regular file or a
    # directory (symlinks especially) is removed first: `chown -R` dereferences
    # symlinks, so a planted link could otherwise redirect it at a file
    # elsewhere on the system.
    echo "Re-securing existing templates..."

    STRAY="$(find "$VAR_DIR" -mindepth 1 ! -type d ! -type f -print 2>/dev/null || true)"
    if [ -n "$STRAY" ]; then
        echo "Removing unexpected entries from $VAR_DIR:"
        echo "$STRAY" | sed 's/^/  /'
        find "$VAR_DIR" -mindepth 1 ! -type d ! -type f -delete 2>/dev/null || true
    fi

    # -h so the chown applies to entries themselves, never through a link.
    find "$VAR_DIR" -mindepth 1 \( -type d -o -type f \) -exec chown -h root:root {} +
    find "$VAR_DIR" -mindepth 1 -type d -exec chmod 0700 {} +
    find "$VAR_DIR" -mindepth 1 -type f -exec chmod 0600 {} +

    # Version 1 files hold the whole picture instead of the face.
    for store in "$VAR_DIR"/*/embeddings.bin; do
        [ -f "$store" ] || continue
        if [ "$(od -An -tu4 -N4 "$store" | tr -d ' ')" = 1 ]; then
            # The store was once writable by everyone, so a name may be made up
            # to look like something else. Only a real account gets a command.
            account="$(basename "$(dirname "$store")")"
            if [[ "$account" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]*$ ]] && getent passwd "$account" >/dev/null; then
                warn "the saved face of $account is from an older version and is no longer accepted. Until it is enrolled again, use the password: sudo face-enroll --user $account"
            else
                warn "$VAR_DIR has a saved face from an older version for $(printf '%q' "$account"), which is not an account here. It is not used."
            fi
        fi
    done

    echo "If this system had the old world-writable store and you want to be"
    echo "certain no one planted a template, purge and re-enrol:"
    echo "  sudo rm -rf $VAR_DIR && sudo ./deploy.sh"
fi

# ---- KDE lock screen ----
LOCK_SCREEN_CONFIGURED=false
status=0
output="$(bash pam/lock-screen.sh install 2>&1)" || status=$?
# The warning for 4 includes the reason.
[ -z "$output" ] || [ "$status" -eq 4 ] || echo "$output"
case "$status" in
    0) LOCK_SCREEN_CONFIGURED=true ;;
    # Not supported here. The script says why if there is a KDE lock screen.
    3) ;;
    4) warn "face unlock for the KDE lock screen was not installed or updated: $output Password unlock is unchanged." ;;
    *) warn "the KDE lock screen was not configured for face unlock: the error is shown above. Its password unlock is unchanged." ;;
esac

# Can a configured login manager open KWallet with a stored password?
kwallet_possible() {
    local service
    systemd-analyze has-tpm2 &>/dev/null || return 1
    for service in "${LOGIN_CONFIGURED[@]}"; do
        ! grep -qE '^[[:space:]]*-?auth[[:space:]].*pam_kwallet5\.so' "$PAM_DIR/$service" \
            || return 0
    done
    return 1
}

echo ""
echo "=== Install complete! ==="
echo ""
echo "Enrol your face (enrolment writes a root-owned store, so it needs sudo):"
echo ""
echo "  sudo face-enroll --user $ACTUAL_USER"
echo ""
echo "Then test:"
echo "  sudo true    # press Allow in the notification, and look at the camera"
echo "  (lock screen: Super+L, then press a key to unlock)"
echo ""
if [ "${#LOGIN_CONFIGURED[@]}" -gt 0 ]; then
    echo "Face login is set up for: ${LOGIN_CONFIGURED[*]}"
    echo "  At the login screen, press Enter with an empty password to scan your face."
    echo "  Typing a password works as before."
    if kwallet_possible; then
        echo "  KWallet asks for its password after a face login, unless you store your"
        echo "  login password. Once your face is enrolled, you can do that with:"
        echo "    sudo face-wallet store"
        echo "  It explains the risks before it asks for the password."
    else
        echo "  KWallet still asks for its password after a face login."
    fi
    echo ""
fi
if [ "$LOCK_SCREEN_CONFIGURED" = true ]; then
    echo "Face unlock is set up for the KDE lock screen."
    echo "  Press a key or move the mouse, and look at the camera."
    echo "  KDE's hint says to scan your fingerprint, but it is your face that is scanned."
    echo "  Typing a password works as before. To turn it off:"
    echo "    sudo rm /etc/pam.d/kde-fingerprint"
    echo ""
fi
if [ -e /usr/local/libexec/face-setup ]; then
    echo "The page in KDE's System Settings has its own copy of the recogniser. Update it too:"
    echo "  sudo ./deploy-kde.sh"
    echo ""
fi
if [ "${#WARNINGS[@]}" -gt 0 ]; then
    printf '%s\n' "${WARNINGS[@]}"
    echo ""
fi
echo "To uninstall: sudo ./uninstall.sh"

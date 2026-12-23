#!/bin/bash
# Installs the Face Unlock page of KDE's System Settings, and the program it needs to
# register a face. Run deploy.sh first. Face unlock itself does not need this.
set -euo pipefail

HELPER="/usr/local/libexec/face-setup"
POLICY="/usr/share/polkit-1/actions/com.github.pfalkingham.authface.policy"
DESKTOP="/usr/share/applications/kcm_authface.desktop"
BUILD_DIR="target/kde"
STAGE="$BUILD_DIR/stage"

cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"

if [ "$(id -u)" -ne 0 ]; then
    echo "Error: this script installs into /usr. Run it with sudo."
    exit 1
fi
if [ ! -x /usr/local/bin/face-auth ]; then
    echo "Error: face unlock is not installed yet. Run this first: sudo ./deploy.sh"
    exit 1
fi

# Build as the invoking user, never as root, as deploy.sh does.
as_user() {
    if [ -n "${SUDO_USER:-}" ]; then
        sudo -u "$SUDO_USER" -H "$@"
    else
        "$@"
    fi
}

find_cargo() {
    local user_home
    if command -v cargo; then
        return 0
    fi
    [ -n "${SUDO_USER:-}" ] || return 1
    user_home="$(getent passwd "$SUDO_USER" | cut -d: -f6)"
    [ -n "$user_home" ] && [ -x "$user_home/.cargo/bin/cargo" ] || return 1
    echo "$user_home/.cargo/bin/cargo"
}

packages() {
    echo "It needs a compiler, CMake and the development files of Qt 6.10 or later and KDE:"
    echo "  Arch/CachyOS:  sudo pacman -S --needed rust gcc cmake extra-cmake-modules kcmutils kirigami"
    echo "  Fedora:        sudo dnf install rust cargo gcc-c++ cmake extra-cmake-modules \\"
    echo "                   qt6-qtdeclarative-devel kf6-kcmutils-devel kf6-kirigami-devel"
    echo "Nothing was installed, and face unlock works as before."
}

CARGO="$(find_cargo)" || { echo "Error: no Rust toolchain was found."; packages; exit 1; }
command -v cmake >/dev/null || { echo "Error: CMake was not found."; packages; exit 1; }

echo "Building..."
if ! as_user "$CARGO" build --release -p face-enroll --bin face-setup \
    || ! as_user cmake -S kde -B "$BUILD_DIR" -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF \
        -DCMAKE_INSTALL_PREFIX=/usr -DKDE_INSTALL_USE_QT_SYS_PATHS=ON \
    || ! as_user cmake --build "$BUILD_DIR" --parallel \
    || ! as_user env DESTDIR="$PWD/$STAGE" cmake --install "$BUILD_DIR"; then
    echo ""
    echo "Error: the build failed, see above."
    packages
    exit 1
fi

# Where Qt looks for plugins differs between distributions, and CMake knows it.
# The list is of this run, while the folder may hold older builds.
PAGE="$(grep -m1 '/plasma/kcms/systemsettings/kcm_authface\.so$' "$BUILD_DIR/install_manifest.txt" || true)"
if [ -z "$PAGE" ] || [ ! -f "$STAGE$PAGE" ] \
    || [ ! -f target/release/face-setup ] || [ ! -f "$STAGE$DESKTOP" ]; then
    echo "Error: the build did not produce what was expected. Nothing was installed."
    exit 1
fi

echo "Installing..."
# The page last: without the other two it could only show an error.
install -Dm644 kde/com.github.pfalkingham.authface.policy "$POLICY"
# By rename, so that one that is running is not disturbed.
install -Dm755 target/release/face-setup "$HELPER.new"
mv -f "$HELPER.new" "$HELPER"
install -Dm755 "$STAGE$PAGE" "$PAGE.new"
mv -f "$PAGE.new" "$PAGE"
install -Dm644 "$STAGE$DESKTOP" "$DESKTOP"

echo ""
echo "=== The settings page is installed ==="
echo ""
echo "Open System Settings, then Security & Privacy, then Face Unlock."
echo "If System Settings is open, close it first."
echo ""
echo "After a large update of Plasma the page may be missing. Run this script again then."
echo "To remove only the page: sudo ./uninstall.sh --kde"

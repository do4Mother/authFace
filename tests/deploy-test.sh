#!/bin/bash
# Tests for deploy.sh and uninstall.sh. Both scripts use fixed paths and need
# root, so every case runs in its own unprivileged user and mount namespace,
# with scratch directories mounted over /etc, /run, /sys/fs, /usr/local, /usr/share,
# /usr/lib and /var/lib. systemctl is a stub, also at its real path. Nothing
# reaches the real system, and no root is needed.
set -euo pipefail

MODULE=/usr/local/lib/security/pam_authface.so
MUSL_DIR=target/x86_64-unknown-linux-musl/release
HOST_SO=target/release/libpam_authface.so
COVERED="/etc /etc/pam.d /etc/sudoers.d /etc/systemd/system /run /sys/fs /usr/local /usr/share /var/lib /usr/lib /usr/lib/pam.d"

# Sources are dated 1 January, so an artifact from the 2nd is current and a
# source from the 3rd makes it stale.
CURRENT="2026-01-02"
NEWER="2026-01-03"

# ---- Fixtures ----

plasma_fixture() {
    cat <<'PAM'
#%PAM-1.0

auth        include     system-login
-auth       optional    pam_kwallet5.so

account     include     system-login
password    include     system-login
session     include     system-login
-session    optional    pam_kwallet5.so         auto_start
PAM
}

unsupported_fixture() {
    printf '#%%PAM-1.0\nauth required pam_unix.so\naccount required pam_unix.so\n'
}

simple_fixture() {
    printf '#%%PAM-1.0\nauth\t\tinclude\t\tsystem-auth\naccount\t\tinclude\t\tsystem-auth\n'
}

gdm_fixture() {
    printf '#%%PAM-1.0\nauth [success=done ignore=ignore default=bad] pam_selinux_permit.so\nauth substack password-auth\n'
}

# ---- Inside the namespace ----

cover() {
    local dir backing
    mkdir -p "$BOX"/{etc,etc.work,share,share.work,lib,lib.work,run,sysfs,units,pam.d,sudoers.d,local/bin,local/lib,varlib,vendor,home}
    mkdir -p "$BOX/local/share/face-auth"
    # Directories the settings page goes to. In the scratch layer they are ours to write to.
    mkdir -p "$BOX"/share/{polkit-1/actions,applications} \
        "$BOX/lib/qt6/plugins/plasma/kcms/systemsettings"
    # Models already in place, so nothing is downloaded.
    echo stub >"$BOX/local/share/face-auth/w600k_mbf.onnx"
    echo stub >"$BOX/local/share/face-auth/det_500m.onnx"

    mount -t overlay overlay -o "userxattr,lowerdir=/etc,upperdir=$BOX/etc,workdir=$BOX/etc.work" /etc
    mount -t overlay overlay -o "userxattr,lowerdir=/usr/share,upperdir=$BOX/share,workdir=$BOX/share.work" /usr/share
    mount -t overlay overlay -o "userxattr,lowerdir=/usr/lib,upperdir=$BOX/lib,workdir=$BOX/lib.work" /usr/lib
    mkdir -p /usr/lib/pam.d
    mkdir -p /etc/systemd/system /etc/sudoers.d
    mount --bind "$BOX/pam.d" /etc/pam.d
    mount --bind "$BOX/sudoers.d" /etc/sudoers.d
    mount --bind "$BOX/units" /etc/systemd/system
    mount --bind "$BOX/local" /usr/local
    mount --bind "$BOX/varlib" /var/lib
    mount --bind "$BOX/vendor" /usr/lib/pam.d
    mount --bind "$BOX/run" /run
    mount --bind "$BOX/sysfs" /sys/fs
    # This computer's own lock screen and fingerprint software must not decide what
    # the scripts do. Several of these can be the same directory.
    HIDDEN=()
    for dir in /usr/libexec /usr/lib/*/libexec /usr/lib/security /usr/lib64/security \
               /lib/security /usr/lib/*/security /lib/*/security \
               /usr/share/dbus-1/system-services; do
        if [ -d "$dir" ] && ! mountpoint -q "$dir"; then
            backing="hidden/${#HIDDEN[@]}"
            mkdir -p "$BOX/$backing"
            mount --bind "$BOX/$backing" "$dir"
            HIDDEN+=("$dir:$backing")
        fi
    done
    rm -f /usr/lib/kscreenlocker_greet
    # The page may be installed on this computer.
    rm -f "$KDE_POLICY" "$KDE_DESKTOP" "$KDE_PAGE"
    if [ -e /usr/bin/systemctl ]; then
        mount --bind "$TOP/tools/systemctl" "$(readlink -f /usr/bin/systemctl)"
    fi
}

# The scripts under test must never see a real system directory. Each path has
# to be a mount point, and a write to it has to land in the scratch directory.
assert_covered() {
    local pair dir backing
    for pair in /etc:etc /etc/pam.d:pam.d /etc/sudoers.d:sudoers.d /etc/systemd/system:units /usr/local:local /usr/share:share \
                /var/lib:varlib /usr/lib:lib /usr/lib/pam.d:vendor /run:run /sys/fs:sysfs \
                "${HIDDEN[@]}"; do
        dir="${pair%%:*}" backing="$BOX/${pair#*:}"
        mountpoint -q "$dir" || { echo "ABORT: $dir is not covered"; exit 99; }
        touch "$dir/.authface-test"
        [ -e "$backing/.authface-test" ] || { echo "ABORT: $dir is not the scratch copy"; exit 99; }
        rm "${dir:?}/.authface-test"
    done
    [ ! -e /usr/bin/systemctl ] || cmp -s /usr/bin/systemctl "$TOP/tools/systemctl" \
        || { echo "ABORT: the real systemctl is not covered"; exit 99; }
}

# run <directory> <script> [args...] — sets STATUS, output in $OUT.
run() {
    local dir="$1"
    shift
    assert_covered
    STATUS=0
    # shellcheck disable=SC2086 # EXTRA_ENV is a list of assignments
    (cd "$dir" && env -i HOME="$BOX/home" USER=tester PATH="$BOX/bin:$TOP/tools" \
        TMPDIR="$BOX" BOX="$BOX" TOP="$TOP" ${EXTRA_ENV:-} bash "$@") >"$OUT" 2>&1 || STATUS=$?
}

deploy() { run "$REPO" ./deploy.sh; }
uninstall() { run "$REPO" ./uninstall.sh "$@"; }

fail() {
    echo "  $1"
    echo "  --- exit ${STATUS:-?}, last output:"
    sed 's/^/  | /' "$OUT" 2>/dev/null || true
    exit 1
}

expect_status() { [ "$STATUS" -eq "$1" ] || fail "expected exit $1"; }
expect_failure() { [ "$STATUS" -ne 0 ] || fail "expected a non-zero exit"; }
said() { grep -qiE -- "$1" "$OUT" || fail "output does not match: $1"; }
not_said() { ! grep -qiE -- "$1" "$OUT" || fail "output should not match: $1"; }
said_times() { [ "$(grep -ciE -- "$1" "$OUT")" -ge "$2" ] || fail "expected $2 lines matching: $1"; }
present() { [ -e "$1" ] || fail "$1 is missing"; }
absent() { [ ! -e "$1" ] || fail "$1 should not exist"; }
same() { cmp -s "$1" "$2" || fail "$1 differs from $2"; }
has_block() { grep -qF "$MODULE" "/etc/pam.d/$1" 2>/dev/null || fail "no authFace block in $1"; }
no_block() { ! grep -qF "$MODULE" "/etc/pam.d/$1" 2>/dev/null || fail "authFace block in $1"; }

# Names, modes, owners and contents; not timestamps.
snapshot() {
    find "$@" -printf '%p %y %m %U:%G %l\n' | sort
    find "$@" -type f -exec sha256sum {} + | sort -k2
}

prebuilt_binaries() {
    mkdir -p "$REPO/$MUSL_DIR"
    echo "prebuilt face-auth" >"$REPO/$MUSL_DIR/face-auth"
    echo "prebuilt face-enroll" >"$REPO/$MUSL_DIR/face-enroll"
    touch -d "$CURRENT" "$REPO/$MUSL_DIR"/face-*
}

prebuilt_module() {
    mkdir -p "$REPO/target/release"
    cp "$TOP/module.so" "$REPO/$HOST_SO"
    touch -d "$CURRENT" "$REPO/$HOST_SO"
}

change_source() { touch -d "$NEWER" "$REPO/crates/face-auth-core/src/lib.rs"; }

# A cargo that records its arguments. The musl target is often not installed,
# so the binaries are stubs; the module is the real one, built beforehand.
with_cargo() {
    cat >"$BOX/bin/cargo" <<'CARGO'
#!/bin/bash
echo "$*" >>"$BOX/cargo.log"
case "$*" in
    *musl*)
        [ ! -e "$BOX/binaries-build-fails" ] || exit 101
        mkdir -p target/x86_64-unknown-linux-musl/release
        for bin in face-auth face-enroll; do
            echo "rebuilt $bin" >"target/x86_64-unknown-linux-musl/release/$bin"
        done ;;
    *pam-authface*)
        [ ! -e "$BOX/module-build-fails" ] || exit 101
        mkdir -p target/release
        cp "$TOP/module.so" target/release/libpam_authface.so ;;
esac
CARGO
    chmod +x "$BOX/bin/cargo"
}

# Records what is installed each time login-manager.sh is called.
trace_helper() {
    mv "$REPO/pam/login-manager.sh" "$REPO/pam/real.sh"
    cat >"$REPO/pam/login-manager.sh" <<'TRACE'
#!/bin/bash
module=no binary=no
[ ! -e /usr/local/lib/security/pam_authface.so ] || module=yes
[ ! -e /usr/local/bin/face-auth ] || binary=yes
echo "$1 $2 module=$module binary=$binary" >>"$BOX/helper.log"
exec bash "$(dirname "$0")/real.sh" "$@"
TRACE
}

MUSL_BUILD="build --release --target x86_64-unknown-linux-musl -p face-auth -p face-enroll"
MODULE_BUILD="build --release -p pam-authface"

expect_cargo() {
    [ "$(cat "$BOX/cargo.log" 2>/dev/null)" = "$1" ] \
        || fail "cargo was called with: $(cat "$BOX/cargo.log" 2>/dev/null)"
}

# A finished install, to start from.
installed() {
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    has_block plasmalogin
}

# installed, with a face line in sudo, swaylock and gdm-password, and what
# /etc/pam.d looks like in $BOX/pam.before.
unlock_installed() {
    local service
    simple_fixture >/etc/pam.d/swaylock
    gdm_fixture >/etc/pam.d/gdm-password
    installed
    for service in sudo swaylock gdm-password; do
        grep -q "pam_exec.so.*face-auth" "/etc/pam.d/$service" || fail "no face line in $service"
    done
    snapshot /etc/pam.d >"$BOX/pam.before"
}

pam_unchanged() {
    snapshot /etc/pam.d >"$BOX/pam.after"
    same "$BOX/pam.before" "$BOX/pam.after"
}

# store_password <user>... — a face and a stored password, as `face-enroll` and
# `face-wallet store` leave them, and the leftover of an interrupted store.
store_password() {
    local user dir
    for user in "$@"; do
        dir="/var/lib/face-auth/$user"
        mkdir -p "$dir"
        echo "face of $user" >"$dir/embeddings.bin"
        echo "password of $user" >"$dir/password.cred"
        echo "leftover of $user" >"$dir/.password.cred.4711"
        chmod 0600 "$dir"/* "$dir"/.password.cred.*
    done
    chmod -R go= /var/lib/face-auth
}

# Only the face is left for each user.
only_faces_left() {
    local user
    for user in "$@"; do
        [ "$(ls -A "/var/lib/face-auth/$user")" = embeddings.bin ] \
            || fail "left for $user: $(ls -A "/var/lib/face-auth/$user")"
        [ "$(cat "/var/lib/face-auth/$user/embeddings.bin")" = "face of $user" ] \
            || fail "the face of $user was changed"
    done
}

KDE_FINGERPRINT=/etc/pam.d/kde-fingerprint
UNITS=/etc/systemd/system

# A KDE lock screen with a fingerprint slot, and KDE's own file for it. Qt keeps the text as UTF-16.
with_kde_lock_screen() {
    printf 'kde-fingerprint kscreenlocker_worker' | sed 's/./&\x00/g' >/usr/lib/kscreenlocker_greet
    simple_fixture >/usr/lib/pam.d/kde
    printf '#%%PAM-1.0\n-auth required pam_fprintd.so\n' >/usr/lib/pam.d/kde-fingerprint
}

expect_systemctl() {
    [ "$(cat "$BOX/systemctl.log" 2>/dev/null)" = "$1" ] \
        || fail "systemctl was called with: $(cat "$BOX/systemctl.log" 2>/dev/null)"
}

with_tpm() { touch "$BOX/tpm"; }

edit_block() {
    sed -i "s|^auth .*pam_shells.so|&\nauth required pam_mine.so|" /etc/pam.d/plasmalogin
    grep -q pam_mine /etc/pam.d/plasmalogin || fail "fixture edit failed"
}

# ---- deploy.sh ----

case_fresh_install() {
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    not_said "deploy-kde"
    same "$MODULE" "$TOP/module.so"
    [ "$(stat -c '%a %u:%g' "$MODULE")" = "755 0:0" ] || fail "wrong mode or owner"
    [ "$(ls -A /usr/local/lib/security)" = pam_authface.so ] || fail "temporary file left behind"
    has_block plasmalogin
    absent /etc/pam.d/sddm
    said "face login.*plasmalogin"
    said "empty password"
    not_said "sddm"
    not_said "warning: .*plasmalogin"
    grep -q "pam_exec.so quiet" /etc/pam.d/sudo || fail "sudo was not configured"
}

SUDO_TIMEOUT=/etc/sudoers.d/face-auth-timeout

case_sudo_asks_every_time() {
    installed
    [ "$(cat "$SUDO_TIMEOUT")" = "Defaults timestamp_timeout=0" ] || fail "wrong content"
    [ "$(stat -c '%a %u:%g' "$SUDO_TIMEOUT")" = "440 0:0" ] || fail "wrong mode or owner"
    said "sudo.* asks every time"
    snapshot /etc/sudoers.d >"$BOX/first"
    deploy
    expect_status 0
    snapshot /etc/sudoers.d >"$BOX/second"
    same "$BOX/first" "$BOX/second"
}

case_sudoers_check_fails() {
    touch "$BOX/visudo-fails"
    installed
    [ -z "$(ls -A /etc/sudoers.d)" ] || fail "left in /etc/sudoers.d: $(ls -A /etc/sudoers.d)"
    said_times "warning: sudo still remembers" 2
    not_said "asks every time"
    said "install complete"
}

case_own_sudoers_file_is_kept() {
    echo "Defaults timestamp_timeout=2" >"$SUDO_TIMEOUT"
    installed
    said "$SUDO_TIMEOUT.* kept"
    not_said "asks every time"
    uninstall
    expect_status 0
    said "$SUDO_TIMEOUT.* kept"
    [ "$(cat "$SUDO_TIMEOUT")" = "Defaults timestamp_timeout=2" ] || fail "the file was changed"
}

case_no_sudo_installed() {
    rm /etc/pam.d/sudo
    installed
    absent "$SUDO_TIMEOUT"
    not_said "asks every time|sudo still remembers"
}

case_no_notify_send() {
    [ ! -e /usr/bin/notify-send ] || mount --bind /dev/null /usr/bin/notify-send
    installed
    said "warning: .*notify-send.*password"
}

case_uninstall_restores_sudo_memory() {
    installed
    present "$SUDO_TIMEOUT"
    uninstall
    expect_status 0
    [ -z "$(ls -A /etc/sudoers.d)" ] || fail "left in /etc/sudoers.d: $(ls -A /etc/sudoers.d)"
}

case_both_login_managers() {
    plasma_fixture >/etc/pam.d/sddm
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    has_block plasmalogin
    has_block sddm
    said "face login.*plasmalogin.*sddm"
}

case_no_login_manager() {
    rm /usr/lib/pam.d/plasmalogin
    with_tpm
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    not_said "plasmalogin|sddm|face login|kwallet|face-wallet"
}

case_install_twice() {
    installed
    snapshot /etc/pam.d /usr/local >"$BOX/first"
    deploy
    expect_status 0
    snapshot /etc/pam.d /usr/local >"$BOX/second"
    same "$BOX/first" "$BOX/second"
}

case_builds_when_nothing_prebuilt() {
    with_cargo
    deploy
    expect_status 0
    expect_cargo "$MUSL_BUILD
$MODULE_BUILD"
    same "$MODULE" "$TOP/module.so"
    has_block plasmalogin
}

case_module_installed_before_pam() {
    trace_helper
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    [ "$(cat "$BOX/helper.log")" = "install plasmalogin module=yes binary=yes
install sddm module=yes binary=yes" ] || fail "order: $(cat "$BOX/helper.log")"
}

case_upgrade_replaces_module_by_rename() {
    installed
    exec 3<"$MODULE"
    echo "new module" >"$REPO/$HOST_SO"
    deploy
    expect_status 0
    same "$MODULE" "$REPO/$HOST_SO"
    cmp -s - "$TOP/module.so" <&3 || fail "the old module was overwritten in place"
}

case_no_module_no_cargo() {
    prebuilt_binaries
    deploy
    expect_status 0
    said_times "warning.*login manager" 2
    not_said "face login is set up"
    absent "$MODULE"
    absent /etc/pam.d/plasmalogin
    present /usr/local/bin/face-auth
    grep -q "pam_exec.so quiet" /etc/pam.d/sudo || fail "sudo was not configured"
}

case_skip_keeps_working_setup() {
    installed
    snapshot /etc/pam.d /usr/local/lib >"$BOX/before"
    rm "${REPO:?}/${HOST_SO:?}"
    deploy
    expect_status 0
    snapshot /etc/pam.d /usr/local/lib >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_skip_removes_block_without_module() {
    installed
    rm "${MODULE:?}" "${REPO:?}/${HOST_SO:?}"
    deploy
    expect_status 0
    no_block plasmalogin
    said "warning.*login manager"
}

case_module_build_failure_is_not_fatal() {
    with_cargo
    touch "$BOX/module-build-fails"
    prebuilt_binaries
    # An old module must not be used instead.
    prebuilt_module
    touch -d "2025-12-01" "$REPO/$HOST_SO"
    deploy
    expect_status 0
    said_times "warning.*login manager" 2
    absent "$MODULE"
    absent /etc/pam.d/plasmalogin
}

case_module_install_failure_is_not_fatal() {
    prebuilt_binaries
    prebuilt_module
    echo "not a directory" >/usr/local/lib/security
    deploy
    expect_status 0
    said_times "warning.*login manager" 2
    absent /etc/pam.d/plasmalogin
}

case_stale_artifacts_are_rebuilt() {
    with_cargo
    prebuilt_binaries
    prebuilt_module
    change_source
    deploy
    expect_status 0
    expect_cargo "$MUSL_BUILD
$MODULE_BUILD"
    grep -q rebuilt /usr/local/bin/face-auth || fail "the old face-auth was installed"
}

case_one_stale_binary_is_enough() {
    with_cargo
    prebuilt_binaries
    prebuilt_module
    touch -d "2025-12-01" "$REPO/$MUSL_DIR/face-enroll"
    deploy
    expect_status 0
    expect_cargo "$MUSL_BUILD"
}

case_stale_module_alone_is_rebuilt() {
    with_cargo
    prebuilt_binaries
    prebuilt_module
    touch -d "2025-12-01" "$REPO/$HOST_SO"
    deploy
    expect_status 0
    expect_cargo "$MODULE_BUILD"
}

case_current_artifacts_are_kept() {
    with_cargo
    prebuilt_binaries
    prebuilt_module
    touch -d "$NEWER" "$REPO/README.md"
    deploy
    expect_status 0
    absent "$BOX/cargo.log"
}

case_force_build() {
    with_cargo
    prebuilt_binaries
    prebuilt_module
    EXTRA_ENV="FACE_AUTH_FORCE_BUILD=1" deploy
    expect_status 0
    expect_cargo "$MUSL_BUILD
$MODULE_BUILD"
}

case_stale_binaries_no_cargo() {
    unlock_installed
    change_source
    snapshot /usr/local >"$BOX/before"
    deploy
    expect_failure
    said "older than the sources"
    said "pacman -S --needed rust rust-musl musl"
    pam_unchanged
    snapshot /usr/local >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_failed_build_keeps_pam() {
    unlock_installed
    with_cargo
    touch "$BOX/binaries-build-fails"
    change_source
    deploy
    expect_failure
    said "build failed"
    pam_unchanged
}

case_failed_download_keeps_pam() {
    unlock_installed
    rm /usr/local/share/face-auth/w600k_mbf.onnx
    deploy
    expect_failure
    said "download failed"
    pam_unchanged
}

case_failed_checksum_keeps_pam() {
    unlock_installed
    rm /usr/local/share/face-auth/det_500m.onnx
    mkdir "$REPO/models"
    echo "wrong model" >"$REPO/models/det_500m.onnx"
    deploy
    expect_failure
    said "checksum mismatch"
    pam_unchanged
}

# getent that knows only this account.
with_account() {
    printf '#!/bin/bash\n[ "$1 $2" = "passwd %s" ] && echo "%s:x:1000:1000::/home/%s:/bin/sh"\n' \
        "$1" "$1" "$1" >"$BOX/bin/getent"
    chmod +x "$BOX/bin/getent"
}

case_old_detector_is_removed() {
    installed
    echo old >/usr/local/share/face-auth/version-slim-320.onnx
    deploy
    expect_status 0
    present /usr/local/share/face-auth/det_500m.onnx
    absent /usr/local/share/face-auth/version-slim-320.onnx
}

# A failed upgrade must not take away what the installed version needs.
case_failed_checksum_keeps_old_detector() {
    installed
    echo old >/usr/local/share/face-auth/version-slim-320.onnx
    rm /usr/local/share/face-auth/det_500m.onnx
    echo "installed before" >/usr/local/bin/face-auth
    cp /usr/local/bin/face-auth "$BOX/before"
    mkdir "$REPO/models"
    echo "wrong model" >"$REPO/models/det_500m.onnx"
    deploy
    expect_failure
    present /usr/local/share/face-auth/version-slim-320.onnx
    same /usr/local/bin/face-auth "$BOX/before"
}

# As on a full disk. The step must not be reported as done.
case_failed_model_copy_stops_the_install() {
    installed
    echo old >/usr/local/share/face-auth/version-slim-320.onnx
    rm /usr/local/share/face-auth/det_500m.onnx
    mkdir "$REPO/models"
    echo stub >"$REPO/models/det_500m.onnx"
    cat >"$BOX/bin/install" <<'INSTALL'
#!/bin/bash
case "$*" in
    *det_500m*) echo "install: No space left on device" >&2; exit 1 ;;
esac
exec "$TOP/tools/install" "$@"
INSTALL
    chmod +x "$BOX/bin/install"
    deploy
    expect_failure
    not_said "installed det_500m|install complete"
    absent /usr/local/share/face-auth/det_500m.onnx
    present /usr/local/share/face-auth/version-slim-320.onnx
}

case_damaged_model_is_replaced() {
    installed
    echo "half a mod" >/usr/local/share/face-auth/det_500m.onnx
    mkdir "$REPO/models"
    echo stub >"$REPO/models/det_500m.onnx"
    deploy
    expect_status 0
    same /usr/local/share/face-auth/det_500m.onnx "$REPO/models/det_500m.onnx"
}

case_pinned_old_detector_is_reported() {
    installed
    # This computer's own file, if it has one, belongs to the real root.
    rm -f /etc/face-auth.toml
    echo 'detector_model_path = "/usr/local/share/face-auth/version-slim-320.onnx"' >/etc/face-auth.toml
    cp /etc/face-auth.toml "$BOX/before"
    deploy
    expect_status 0
    said "warning:.*remove.*detector_model_path.*/etc/face-auth.toml"
    same /etc/face-auth.toml "$BOX/before"
}

case_old_saved_face_is_reported() {
    installed
    not_said "older version"
    mkdir -p /var/lib/face-auth/anna
    printf '\1\0\0\0rest' >/var/lib/face-auth/anna/embeddings.bin
    with_account anna
    cp /var/lib/face-auth/anna/embeddings.bin "$BOX/before"
    deploy
    expect_status 0
    said "warning:.*anna.*older version"
    said "sudo face-enroll --user anna"
    same /var/lib/face-auth/anna/embeddings.bin "$BOX/before"
    printf '\2\0\0\0rest' >/var/lib/face-auth/anna/embeddings.bin
    deploy
    not_said "older version"
}

# The store was once writable by everyone, so its names cannot be trusted.
case_planted_name_is_not_in_a_command() {
    local name=$'x; touch pwned\e[2J'
    installed
    with_account anna
    mkdir -p "/var/lib/face-auth/$name" /var/lib/face-auth/nobody-here
    printf '\1\0\0\0rest' | tee "/var/lib/face-auth/$name/embeddings.bin" \
        >/var/lib/face-auth/nobody-here/embeddings.bin
    deploy
    expect_status 0
    said "warning:.*older version"
    not_said "--user (x|nobody-here)"
    ! grep -q $'\e' "$OUT" || fail "raw escape character in the output"
}

case_backups_never_contain_our_line() {
    local service
    unlock_installed
    deploy
    expect_status 0
    pam_unchanged
    simple_fixture >"$BOX/simple"
    gdm_fixture >"$BOX/gdm"
    same /etc/pam.d/sudo.face-auth.bak "$BOX/simple"
    same /etc/pam.d/swaylock.face-auth.bak "$BOX/simple"
    same /etc/pam.d/gdm-password.face-auth.bak "$BOX/gdm"
    for service in sudo swaylock gdm-password; do
        [ "$(grep -c "pam_exec.so.*face-auth" "/etc/pam.d/$service")" -eq 1 ] \
            || fail "expected one face line in $service"
    done
}

case_no_warning_without_login_manager() {
    rm /usr/lib/pam.d/plasmalogin
    prebuilt_binaries
    deploy
    expect_status 0
    not_said "login manager|plasmalogin|sddm"
}

# Only a file in /etc/pam.d, no packaged one.
case_warning_with_etc_file_only() {
    rm /usr/lib/pam.d/plasmalogin
    plasma_fixture >/etc/pam.d/sddm
    prebuilt_binaries
    deploy
    expect_status 0
    said_times "warning.*login manager" 2
}

case_stale_module_no_cargo() {
    installed
    snapshot /etc/pam.d /usr/local/lib >"$BOX/before"
    touch -d "2025-12-01" "$REPO/$HOST_SO"
    deploy
    expect_status 0
    said "older than the sources"
    said_times "warning.*login manager" 2
    same "$MODULE" "$TOP/module.so"
    has_block plasmalogin
    snapshot /etc/pam.d /usr/local/lib >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_unsupported_layout() {
    unsupported_fixture | tee /etc/pam.d/plasmalogin >"$BOX/before"
    plasma_fixture >/usr/lib/pam.d/sddm
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    same /etc/pam.d/plasmalogin "$BOX/before"
    has_block sddm
    said_times "warning:.*plasmalogin.*password login is unchanged" 2
    not_said "face login is set up.*plasmalogin"
    said "face login.*sddm"
}

case_helper_failure_is_reported() {
    printf '#!/bin/bash\necho broken >&2\nexit 1\n' >"$REPO/pam/login-manager.sh"
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    said_times "warning:.*plasmalogin.*password login is unchanged" 2
    said_times "warning:.*sddm.*password login is unchanged" 2
    not_said "face login is set up"
}

case_face_wallet_installed() {
    installed
    same /usr/local/bin/face-wallet "$REPO/wallet/face-wallet"
    [ "$(stat -c '%a %u:%g' /usr/local/bin/face-wallet)" = "755 0:0" ] || fail "wrong mode or owner"
}

KWALLET_ASKS="KWallet still asks for its password after a face login\\."

case_kwallet_hint() {
    with_tpm
    installed
    said "sudo face-wallet store"
    not_said "$KWALLET_ASKS"
    # A face has to be enrolled first.
    [ "$(grep -n "sudo face-enroll" "$OUT" | cut -d: -f1)" -lt \
      "$(grep -n "sudo face-wallet store" "$OUT" | cut -d: -f1)" ] || fail "wrong order"
}

case_kwallet_hint_for_second_login_manager() {
    with_tpm
    plasma_fixture | grep -v kwallet >/usr/lib/pam.d/plasmalogin
    plasma_fixture >/usr/lib/pam.d/sddm
    installed
    said "sudo face-wallet store"
}

case_no_kwallet_hint_without_tpm() {
    installed
    said "$KWALLET_ASKS"
    not_said "face-wallet store"
}

case_no_kwallet_hint_without_pam_kwallet() {
    with_tpm
    plasma_fixture | sed 's/^-auth/#&/' >/usr/lib/pam.d/plasmalogin
    installed
    said "$KWALLET_ASKS"
    not_said "face-wallet store"
}

# pam_kwallet5 is only in the file of a login manager that was not configured.
case_no_kwallet_hint_for_skipped_login_manager() {
    with_tpm
    { unsupported_fixture; echo "auth optional pam_kwallet5.so"; } >/etc/pam.d/plasmalogin
    plasma_fixture | grep -v kwallet >/usr/lib/pam.d/sddm
    prebuilt_binaries
    prebuilt_module
    deploy
    expect_status 0
    has_block sddm
    said "$KWALLET_ASKS"
    not_said "face-wallet store"
}

case_reinstall_keeps_stored_password() {
    local cred=/var/lib/face-auth/anna/password.cred
    installed
    store_password anna
    cp "$cred" "$BOX/before"
    deploy
    expect_status 0
    same "$cred" "$BOX/before"
    [ "$(stat -c '%a %u:%g' "$cred")" = "600 0:0" ] || fail "wrong mode or owner"
}

case_lock_screen_installed_last() {
    with_kde_lock_screen
    installed
    expect_systemctl "daemon-reload pam=no binary=yes
enable --now face-auth.socket pam=no binary=yes"
    same "$KDE_FINGERPRINT" "$REPO/pam/kde-fingerprint"
    said "KDE lock screen"
    said "sudo rm $KDE_FINGERPRINT"
    not_said "warning: .*lock screen"
}

case_no_kde_lock_screen() {
    installed
    absent "$KDE_FINGERPRINT"
    absent "$UNITS/face-auth.socket"
    absent "$BOX/systemctl.log"
    not_said "KDE lock screen"
}

case_lock_screen_skip_reason() {
    with_kde_lock_screen
    mkdir /sys/fs/selinux
    echo 1 >/sys/fs/selinux/enforce
    installed
    absent "$KDE_FINGERPRINT"
    said "SELinux is on.*KDE lock screen"
    not_said "face unlock is set up"
}

case_lock_screen_foreign_file() {
    with_kde_lock_screen
    echo "auth required pam_howdy.so" | tee "$KDE_FINGERPRINT" >"$BOX/before"
    installed
    same "$KDE_FINGERPRINT" "$BOX/before"
    absent "$UNITS/face-auth.socket"
    said_times "warning:.*KDE lock screen.*$KDE_FINGERPRINT.*password unlock is unchanged" 2
}

# The warning gives the reason, at the end too.
case_lock_screen_fingerprint_software() {
    with_kde_lock_screen
    mkdir -p /usr/lib/security
    touch /usr/lib/security/pam_fprintd.so
    installed
    absent "$KDE_FINGERPRINT"
    said_times "warning:.*KDE lock screen.*fingerprint software.*password unlock is unchanged" 2
    not_said "face unlock is set up"
}

case_lock_screen_socket_failure() {
    with_kde_lock_screen
    touch "$BOX/fail.enable"
    installed
    absent "$KDE_FINGERPRINT"
    said "systemctl enable broke"
    said_times "warning:.*KDE lock screen.*password unlock is unchanged" 2
    not_said "face unlock is set up"
}

# ---- deploy-kde.sh ----

KDE_HELPER=/usr/local/libexec/face-setup
KDE_POLICY=/usr/share/polkit-1/actions/com.github.pfalkingham.authface.policy
KDE_DESKTOP=/usr/share/applications/kcm_authface.desktop
KDE_PAGE=/usr/lib/qt6/plugins/plasma/kcms/systemsettings/kcm_authface.so

deploy_kde() { run "$REPO" ./deploy-kde.sh; }

# A cargo and a cmake that produce stubs. $BOX/kde-fails names the step that fails.
with_kde_tools() {
    cat >"$BOX/bin/cargo" <<'CARGO'
#!/bin/bash
[ "$*" = "build --release -p face-enroll --bin face-setup" ] || exit 1
[ "$(cat "$BOX/kde-fails" 2>/dev/null)" != cargo ] || exit 101
mkdir -p target/release
echo "face-setup $(cat "$BOX/version" 2>/dev/null)" >target/release/face-setup
CARGO
    cat >"$BOX/bin/cmake" <<'CMAKE'
#!/bin/bash
step="$1"
[ "$(cat "$BOX/kde-fails" 2>/dev/null)" != "cmake $step" ] || exit 1
[ "$step" = --install ] || exit 0
mkdir -p "$DESTDIR/usr/lib/qt6/plugins/plasma/kcms/systemsettings" "$DESTDIR/usr/share/applications"
echo page >"$DESTDIR/usr/lib/qt6/plugins/plasma/kcms/systemsettings/kcm_authface.so"
echo entry >"$DESTDIR/usr/share/applications/kcm_authface.desktop"
echo /usr/lib/qt6/plugins/plasma/kcms/systemsettings/kcm_authface.so >target/kde/install_manifest.txt
CMAKE
    chmod +x "$BOX/bin/cargo" "$BOX/bin/cmake"
}

no_kde_page() {
    local file
    for file in "$KDE_HELPER" "$KDE_POLICY" "$KDE_DESKTOP" "$KDE_PAGE"; do absent "$file"; done
}

case_kde_page_installed() {
    installed
    snapshot /etc/pam.d /etc/face-auth.toml "$UNITS" >"$BOX/before"
    with_kde_tools
    deploy_kde
    expect_status 0
    for file in "$KDE_HELPER" "$KDE_PAGE"; do
        [ "$(stat -c '%a %u:%g' "$file")" = "755 0:0" ] || fail "wrong mode or owner: $file"
    done
    for file in "$KDE_POLICY" "$KDE_DESKTOP"; do
        [ "$(stat -c '%a %u:%g' "$file")" = "644 0:0" ] || fail "wrong mode or owner: $file"
    done
    same "$KDE_POLICY" "$REPO/kde/com.github.pfalkingham.authface.policy"
    said "Security & Privacy"
    # Nothing that decides who gets in was touched.
    snapshot /etc/pam.d /etc/face-auth.toml "$UNITS" >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    # An update replaces it and leaves nothing else.
    echo 2 >"$BOX/version"
    deploy_kde
    expect_status 0
    [ "$(cat "$KDE_HELPER")" = "face-setup 2" ] || fail "not updated"
    # Even if an older build put the page somewhere else.
    mkdir -p "$REPO/target/kde/stage/usr/old/plasma/kcms/systemsettings"
    echo old >"$REPO/target/kde/stage/usr/old/plasma/kcms/systemsettings/kcm_authface.so"
    deploy_kde
    expect_status 0
    [ "$(cat "$KDE_PAGE")" = page ] || fail "not the new page"
    # An update of face unlock mentions it.
    deploy
    said "deploy-kde.sh"
    [ "$(ls -A /usr/local/libexec)" = face-setup ] || fail "temporary file left behind"
    [ "$(ls "$KDE_PAGE"*)" = "$KDE_PAGE" ] || fail "temporary file left behind"
}

case_kde_page_needs_face_unlock() {
    with_kde_tools
    deploy_kde
    expect_status 1
    said "deploy.sh"
    no_kde_page
}

case_kde_page_failed_build() {
    installed
    with_kde_tools
    for step in cargo "cmake -S" "cmake --build" "cmake --install"; do
        echo "$step" >"$BOX/kde-fails"
        deploy_kde
        expect_status 1
        said "build failed"
        no_kde_page
    done
}

case_kde_page_uninstalled_alone() {
    installed
    snapshot /etc/pam.d /etc/face-auth.toml /usr/local >"$BOX/before"
    with_kde_tools
    deploy_kde
    expect_status 0
    present "$KDE_PAGE"
    uninstall --kde
    expect_status 0
    no_kde_page
    snapshot /etc/pam.d /etc/face-auth.toml /usr/local >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_kde_page_uninstalled_with_the_rest() {
    installed
    with_kde_tools
    deploy_kde
    expect_status 0
    present "$KDE_PAGE"
    uninstall
    expect_status 0
    no_kde_page
    absent /usr/local/bin/face-auth
}

# ---- uninstall.sh ----

case_uninstall_lock_screen() {
    with_kde_lock_screen
    snapshot /etc/pam.d /usr/lib/pam.d >"$BOX/before"
    installed
    rm "$BOX/systemctl.log"
    uninstall
    expect_status 0
    expect_systemctl "disable --now face-auth.socket pam=no binary=yes
daemon-reload pam=no binary=yes"
    absent "$UNITS/face-auth.socket"
    absent "$UNITS/face-auth@.service"
    snapshot /etc/pam.d /usr/lib/pam.d >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_uninstall_lock_screen_foreign_file() {
    with_kde_lock_screen
    installed
    echo "auth required pam_howdy.so" | tee "$KDE_FINGERPRINT" >"$BOX/before"
    uninstall
    expect_status 0
    same "$KDE_FINGERPRINT" "$BOX/before"
    said "$KDE_FINGERPRINT"
    said "uninstall complete"
    absent "$UNITS/face-auth.socket"
}

case_uninstall_lock_screen_failure() {
    with_kde_lock_screen
    installed
    touch "$BOX/fail.disable"
    uninstall
    expect_failure
    said "uninstall is not finished"
    said "KDE lock screen"
    not_said "uninstall complete|was kept"
    absent "$KDE_FINGERPRINT"
    # The rest is still removed.
    absent /usr/local/bin/face-auth

    rm "$BOX/fail.disable"
    uninstall
    expect_status 0
    absent "$UNITS/face-auth.socket"
}

case_uninstall_lock_screen_helper_missing() {
    with_kde_lock_screen
    installed
    rm "${REPO:?}/pam/lock-screen.sh"
    uninstall
    expect_failure
    said "uninstall is not finished"
    said "lock-screen.sh is missing"
}

# What an interrupted removal can leave.
case_uninstall_helper_missing_with_only_the_service_left() {
    with_kde_lock_screen
    installed
    rm "${REPO:?}/pam/lock-screen.sh" "$KDE_FINGERPRINT" "$UNITS/face-auth.socket"
    uninstall
    expect_failure
    said "lock-screen.sh is missing"
}

case_uninstall_gui_keeps_lock_screen() {
    with_kde_lock_screen
    installed
    rm "$BOX/systemctl.log"
    snapshot /etc/pam.d "$UNITS" >"$BOX/before"
    uninstall --gui
    expect_status 0
    snapshot /etc/pam.d "$UNITS" >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$BOX/systemctl.log"
}

case_uninstall_round_trip() {
    plasma_fixture >/etc/pam.d/sddm
    snapshot /etc/pam.d >"$BOX/before"
    installed
    has_block sddm
    uninstall
    expect_status 0
    snapshot /etc/pam.d >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$MODULE"
    absent /usr/local/bin/face-auth
    absent /usr/local/bin/face-wallet
    not_said "stored login password.* removed"
}

case_uninstall_from_another_directory() {
    installed
    mkdir "$BOX/elsewhere"
    run "$BOX/elsewhere" "$REPO/uninstall.sh"
    expect_status 0
    absent "$MODULE"
    absent /etc/pam.d/plasmalogin
}

case_uninstall_pam_before_files() {
    installed
    trace_helper
    uninstall
    expect_status 0
    [ "$(cat "$BOX/helper.log")" = "remove plasmalogin module=yes binary=yes
remove sddm module=yes binary=yes" ] || fail "order: $(cat "$BOX/helper.log")"
}

case_uninstall_edited_block() {
    installed
    edit_block
    cp /etc/pam.d/plasmalogin "$BOX/before"
    uninstall
    expect_failure
    present "$MODULE"
    same /etc/pam.d/plasmalogin "$BOX/before"
    said "$MODULE was kept"
    said "plasmalogin"
    said "authface-begin"
    not_said "uninstall complete"
    # The rest is still removed.
    absent /usr/local/bin/face-auth
    absent /usr/local/share/face-auth
    absent /etc/face-auth.toml
    ! grep -q face-auth /etc/pam.d/sudo || fail "sudo was not restored"

    # Once the edit is undone, a second run finishes the job.
    sed -i /pam_mine/d /etc/pam.d/plasmalogin
    uninstall
    expect_status 0
    absent "$MODULE"
    absent /etc/pam.d/plasmalogin
}

case_uninstall_helper_missing() {
    installed
    rm "${REPO:?}/pam/login-manager.sh"
    uninstall
    expect_failure
    present "$MODULE"
    has_block plasmalogin
    said "$MODULE was kept"
    absent /usr/local/bin/face-auth
}

case_uninstall_other_reference() {
    installed
    echo "auth sufficient $MODULE" >/etc/pam.d/mylocker
    uninstall
    expect_failure
    present "$MODULE"
    said "/etc/pam.d/mylocker"
    absent /etc/pam.d/plasmalogin
}

case_uninstall_symlinked_reference() {
    installed
    echo "auth sufficient $MODULE" >"$BOX/linked"
    ln -s "$BOX/linked" /etc/pam.d/mylocker
    ln -s /nonexistent /etc/pam.d/dangling
    uninstall
    expect_failure
    present "$MODULE"
    said "/etc/pam.d/mylocker"
    not_said "/etc/pam.d/dangling"
}

case_uninstall_unrelated_symlink() {
    installed
    plasma_fixture >"$BOX/linked"
    ln -s "$BOX/linked" /etc/pam.d/sddm
    uninstall
    expect_status 0
    absent "$MODULE"
    absent /etc/pam.d/plasmalogin
    [ -L /etc/pam.d/sddm ] || fail "the symlink was replaced"
    plasma_fixture | cmp -s - "$BOX/linked" || fail "the linked file was changed"
}

case_uninstall_dangling_symlink() {
    installed
    ln -s /nonexistent /etc/pam.d/sddm
    uninstall
    expect_status 0
    absent "$MODULE"
}

case_uninstall_symlinked_login_manager_with_block() {
    installed
    cp /etc/pam.d/plasmalogin "$BOX/linked"
    ln -s "$BOX/linked" /etc/pam.d/sddm
    uninstall
    expect_failure
    present "$MODULE"
    said "$MODULE was kept"
    said "/etc/pam.d/sddm"
    absent /etc/pam.d/plasmalogin
}

case_uninstall_nothing_installed() {
    uninstall
    expect_status 0
    not_said "was kept"
}

# None of these users has an account on this system.
case_uninstall_deletes_stored_passwords() {
    installed
    store_password anna ben
    uninstall
    expect_status 0
    only_faces_left anna ben
    said "stored login passwords.*were removed"
    said "embeddings.*were preserved"
}

case_uninstall_deletes_passwords_when_module_is_kept() {
    installed
    store_password anna ben
    edit_block
    uninstall
    expect_failure
    present "$MODULE"
    only_faces_left anna ben
}

case_uninstall_purge() {
    installed
    store_password anna ben
    uninstall --purge
    expect_status 0
    absent /var/lib/face-auth
}

# Nothing that goes wrong with the login managers or the module may come first.
case_uninstall_deletes_passwords_first() {
    installed
    store_password anna ben
    mount --bind "$MODULE" "$MODULE"
    uninstall
    expect_failure
    present "$MODULE"
    only_faces_left anna ben
}

case_uninstall_reports_failed_purge() {
    installed
    store_password anna ben
    edit_block
    mount --bind /var/lib/face-auth/anna/embeddings.bin /var/lib/face-auth/anna/embeddings.bin
    uninstall --purge
    expect_failure
    only_faces_left anna
    absent /var/lib/face-auth/ben
    said "uninstall is not finished"
    said "deleting /var/lib/face-auth, .*failed"
    said "stored login passwords.*were removed"
    said "$MODULE was kept"
    not_said "uninstall complete"

    # On its own it is a failure too.
    sed -i /pam_mine/d /etc/pam.d/plasmalogin
    uninstall --purge
    expect_failure
    said "deleting /var/lib/face-auth, .*failed"
    not_said "uninstall complete|was kept"

    umount /var/lib/face-auth/anna/embeddings.bin
    uninstall --purge
    expect_status 0
    absent /var/lib/face-auth
}

case_uninstall_stays_inside_the_store() {
    installed
    store_password anna
    mkdir "$BOX/outside"
    echo keep | tee "$BOX/outside/password.cred" >"$BOX/outside/.password.cred.1"
    snapshot "$BOX/outside" >"$BOX/before"
    ln -s "$BOX/outside" /var/lib/face-auth/linked
    ln -sf "$BOX/outside/password.cred" /var/lib/face-auth/anna/password.cred
    uninstall
    expect_status 0
    only_faces_left anna
    snapshot "$BOX/outside" >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

# A file that something is mounted on cannot be deleted, even by root.
undeletable_password() {
    installed
    store_password anna ben
    mount --bind "/var/lib/face-auth/$1/password.cred" "/var/lib/face-auth/$1/password.cred"
}

case_uninstall_reports_undeletable_password() {
    undeletable_password anna
    uninstall
    expect_failure
    said "uninstall is not finished"
    said "^  /var/lib/face-auth/anna/password.cred"
    not_said "uninstall complete|were removed"
    present /var/lib/face-auth/anna/password.cred
    # The rest is still removed.
    only_faces_left ben
    absent /usr/local/bin/face-auth
    absent "$MODULE"

    umount /var/lib/face-auth/anna/password.cred
    uninstall
    expect_status 0
    only_faces_left anna
}

case_uninstall_purge_reports_undeletable_password() {
    undeletable_password anna
    uninstall --purge
    expect_failure
    said "uninstall is not finished"
    said "^  /var/lib/face-auth/anna/password.cred"
    not_said "uninstall complete|were removed"
    absent /var/lib/face-auth/ben
}

case_uninstall_reports_password_and_kept_module() {
    undeletable_password anna
    edit_block
    uninstall
    expect_failure
    said "^  /var/lib/face-auth/anna/password.cred"
    said "$MODULE was kept"
}

case_uninstall_gui_touches_nothing() {
    installed
    store_password anna
    trace_helper
    snapshot /etc/pam.d /usr/local /etc/face-auth.toml /var/lib/face-auth >"$BOX/before"
    uninstall --gui
    expect_status 0
    snapshot /etc/pam.d /usr/local /etc/face-auth.toml /var/lib/face-auth >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$BOX/helper.log"
}

if [ "${1:-}" = --inside ]; then
    TOP="$2" BOX="$2/$3" REPO="$2/$3/repo" OUT="$2/$3/out"
    if [ "$(id -u)" -ne 0 ] || [ "$(readlink /proc/self/ns/mnt)" = "$OUTER_MNT_NS" ]; then
        echo "ABORT: not in a new namespace"
        exit 99
    fi
    cover
    assert_covered
    [ "$3" != probe ] || exit 0
    mkdir -p "$BOX/bin"
    cp -a "$TOP/repo" "$REPO"
    plasma_fixture >/usr/lib/pam.d/plasmalogin
    simple_fixture >/etc/pam.d/sudo
    "case_$3"
    exit 0
fi

# ---- Outside ----

SELF="$(readlink -f "$0")"
SOURCE="$(dirname "$(dirname "$SELF")")"
TOP="$(mktemp -d)"
trap 'chmod -R u+rwx "${TOP:?}"; rm -rf "${TOP:?}"' EXIT
OUTER_MNT_NS="$(readlink /proc/self/ns/mnt)"
export OUTER_MNT_NS

inside() { unshare -rm bash "$SELF" --inside "$TOP" "$1"; }

skip() {
    echo "SKIP: deploy-test.sh: $1"
    exit 0
}

mkdir "$TOP/probe"
command -v cargo >/dev/null || skip "cargo is needed to build the PAM module"
unshare -rm true 2>/dev/null || skip "unprivileged user namespaces are not available"

# The system's tools without the ones whose presence changes what the scripts
# do. curl fails, so a case that tries to download is noticed.
mkdir "$TOP/tools"
for dir in /usr/bin /bin /usr/sbin /sbin; do
    find "$dir/" -maxdepth 1 ! -type d -exec ln -sf -t "$TOP/tools" {} +
done
for tool in cargo rustc podman docker checkmodule semodule_package semodule curl sudo visudo \
            systemd-analyze systemctl selinuxenabled; do
    rm -f "${TOP:?}/tools/${tool:?}"
done
printf '#!/bin/bash\necho "unexpected download"\nexit 1\n' >"$TOP/tools/curl"
# Whether there is a TPM is up to each case, not to this computer.
printf '#!/bin/bash\n[ "$1" = has-tpm2 ] && [ -e "$BOX/tpm" ]\n' >"$TOP/tools/systemd-analyze"
# Reads only the file it is given, like `visudo -cf`.
cat >"$TOP/tools/visudo" <<'STUB'
#!/bin/bash
[ "$1" = -cf ] && [ -r "$2" ] || { echo "unexpected: visudo $*" >&2; exit 1; }
[ ! -e "$BOX/visudo-fails" ] || { echo "$2: syntax error" >&2; exit 1; }
STUB
# Logs each call and what is installed at that moment. "fail.<command>" makes a
# command fail.
cat >"$TOP/tools/systemctl" <<'STUB'
#!/bin/bash
here() { if [ -e "$1" ]; then echo yes; else echo no; fi; }
[ "$1" = show ] || echo "$* pam=$(here /etc/pam.d/kde-fingerprint) binary=$(here /usr/local/bin/face-auth)" \
    >>"$BOX/systemctl.log"
[ ! -e "$BOX/fail.$1" ] || { echo "systemctl $1 broke" >&2; exit 4; }
case "$1" in
    enable|disable|restart)
        [ -e /etc/systemd/system/face-auth.socket ] \
            || { echo "Failed to $1 unit: Unit face-auth.socket does not exist" >&2; exit 1; } ;;
esac
STUB
chmod +x "$TOP/tools/curl" "$TOP/tools/systemd-analyze" "$TOP/tools/systemctl" "$TOP/tools/visudo"

inside probe >"$TOP/probe.log" 2>&1 \
    || skip "cannot cover $COVERED in a user namespace: $(tail -n1 "$TOP/probe.log")"

# What these scripts would change if a case escaped its namespace.
real_system() {
    local path
    for path in /etc/pam.d /etc/sudoers.d /etc/systemd/system /etc/face-auth.toml /usr/local /var/lib/face-auth \
                /usr/libexec /usr/lib/kscreenlocker_greet /usr/lib/*/libexec \
                /usr/lib/security /usr/lib/*/security /usr/share/dbus-1/system-services \
                "$SOURCE/$HOST_SO" "$SOURCE/$MUSL_DIR"; do
        if [ -e "$path" ]; then
            find "$path" -printf '%p %y %m %u:%g %s %T@ %l\n' 2>/dev/null || true
        else
            echo "$path missing"
        fi
    done | sort
}
real_system >"$TOP/real.before"

mkdir "$TOP/repo"
for item in Cargo.toml Cargo.lock README.md crates config pam selinux systemd wallet kde deploy.sh deploy-kde.sh uninstall.sh; do
    cp -a "$SOURCE/$item" "$TOP/repo/"
done

# The models are stubs.
STUB_SUM="$(echo stub | sha256sum | cut -d' ' -f1)"
sed -i -E "s/^(MODEL|DETECTOR)_CHECKSUM=.*/\\1_CHECKSUM=\"$STUB_SUM\"/" "$TOP/repo/deploy.sh"

# The command deploy.sh uses; case_builds_when_nothing_prebuilt checks that.
MODULE_TARGET="${CARGO_TARGET_DIR:-$TOP/target}"
(cd "$TOP/repo" && CARGO_TARGET_DIR="$MODULE_TARGET" cargo build --quiet --release -p pam-authface)
cp "$MODULE_TARGET/release/libpam_authface.so" "$TOP/module.so"
find "$TOP/repo" -exec touch -h -d "2026-01-01" {} +

FAILED=0
CASES="$(compgen -A function case_)"
declare -A PIDS
for name in $CASES; do
    name="${name#case_}"
    mkdir "$TOP/$name"
    inside "$name" >"$TOP/$name.log" 2>&1 &
    PIDS[$name]=$!
done
for name in $CASES; do
    name="${name#case_}"
    if wait "${PIDS[$name]}"; then
        echo "ok   ${name//_/ }"
    else
        echo "FAIL ${name//_/ }"
        cat "$TOP/$name.log"
        FAILED=1
    fi
done

real_system >"$TOP/real.after"
if cmp -s "$TOP/real.before" "$TOP/real.after"; then
    echo "ok   the real system is unchanged"
else
    echo "FAIL the real system changed while the tests ran"
    diff "$TOP/real.before" "$TOP/real.after" || true
    FAILED=1
fi

exit "$FAILED"

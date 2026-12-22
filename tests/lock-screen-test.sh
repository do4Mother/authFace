#!/bin/bash
# Tests for pam/lock-screen.sh. It uses fixed paths and needs root, so every
# case runs in its own unprivileged user and mount namespace, with scratch
# directories mounted over /etc, /run, /sys/fs, /usr/lib and /usr/share.
# systemctl is a stub, also at its real path, and without /run the real systemd is
# out of reach.
set -euo pipefail

UNITS=/etc/systemd/system
SOCKET="$UNITS/face-auth.socket"
SERVICE="$UNITS/face-auth@.service"
PAM_FILE=/etc/pam.d/kde-fingerprint
VENDOR_FILE=/usr/lib/pam.d/kde-fingerprint
GREETER=/usr/lib/kscreenlocker_greet

# ---- Inside the namespace ----

cover() {
    local dir backing
    mkdir -p "$BOX"/{etc,etc.work,lib,lib.work,share,share.work,pam.d,units,vendor,run,sysfs,bin}
    mount -t overlay overlay -o "userxattr,lowerdir=/etc,upperdir=$BOX/etc,workdir=$BOX/etc.work" /etc
    mount -t overlay overlay -o "userxattr,lowerdir=/usr/lib,upperdir=$BOX/lib,workdir=$BOX/lib.work" /usr/lib
    mount -t overlay overlay -o "userxattr,lowerdir=/usr/share,upperdir=$BOX/share,workdir=$BOX/share.work" /usr/share
    mkdir -p "$UNITS" /usr/lib/pam.d
    mount --bind "$BOX/pam.d" /etc/pam.d
    mount --bind "$BOX/units" "$UNITS"
    mount --bind "$BOX/vendor" /usr/lib/pam.d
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
    mount --bind "$BOX/run" /run
    # Whether SELinux is on is up to each case, not to this computer.
    mount --bind "$BOX/sysfs" /sys/fs

    # Logs each call, and what was installed at that moment. "fail.<command>"
    # makes a command fail.
    cat >"$BOX/bin/systemctl" <<STUB
#!/bin/bash
BOX='$BOX'
STUB
    cat >>"$BOX/bin/systemctl" <<'STUB'
units=/etc/systemd/system
wants="$units/sockets.target.wants/face-auth.socket"
here() { if [ -e "$1" ]; then echo yes; else echo no; fi; }
if [ "$1" != show ]; then
    echo "$* pam=$(here /etc/pam.d/kde-fingerprint) socket=$(here $units/face-auth.socket) service=$(here $units/face-auth@.service)" \
        >>"$BOX/systemctl.log"
fi
[ ! -e "$BOX/fail.$1" ] || { echo "systemctl $1 broke" >&2; exit 4; }
case "$1" in
    enable|disable|restart)
        [ -e "$units/face-auth.socket" ] \
            || { echo "Failed to $1 unit: Unit face-auth.socket does not exist" >&2; exit 1; } ;;
esac
case "$1" in
    enable) mkdir -p "$(dirname "$wants")" && ln -sf "$units/face-auth.socket" "$wants" ;;
    disable) rm -f "$wants" ;;
esac
STUB
    chmod +x "$BOX/bin/systemctl"
    if [ -e /usr/bin/systemctl ]; then
        mount --bind "$BOX/bin/systemctl" "$(readlink -f /usr/bin/systemctl)"
    fi
}

assert_covered() {
    local pair dir backing
    for pair in /etc:etc /etc/pam.d:pam.d "$UNITS:units" /usr/lib:lib /usr/lib/pam.d:vendor \
                /usr/share:share /run:run /sys/fs:sysfs "${HIDDEN[@]}"; do
        dir="${pair%%:*}" backing="$BOX/${pair#*:}"
        mountpoint -q "$dir" || { echo "ABORT: $dir is not covered"; exit 99; }
        touch "$dir/.authface-test"
        [ -e "$backing/.authface-test" ] || { echo "ABORT: $dir is not the scratch copy"; exit 99; }
        rm "${dir:?}/.authface-test"
    done
    [ ! -e /usr/bin/systemctl ] || cmp -s /usr/bin/systemctl "$BOX/systemctl.stub" \
        || { echo "ABORT: the real systemctl is not covered"; exit 99; }
}

# run <install|remove> — sets STATUS, output in $OUT.
run() {
    assert_covered
    STATUS=0
    env -i PATH="$BOX/bin:$TOP/tools" TMPDIR="$BOX" bash "$TOP/repo/pam/lock-screen.sh" "$@" \
        >"$OUT" 2>&1 || STATUS=$?
    [ -z "$(find /etc -name '.face-auth.*' 2>/dev/null)" ] || fail "temporary file left behind"
    [ -z "$(find /etc -name 'kde-face*' 2>/dev/null)" ] || fail "something is named kde-face"
}

fail() {
    echo "  $1"
    echo "  --- exit ${STATUS:-?}, last output:"
    sed 's/^/  | /' "$OUT" 2>/dev/null || true
    exit 1
}

expect_status() { [ "$STATUS" -eq "$1" ] || fail "expected exit $1"; }
silent() { [ ! -s "$OUT" ] || fail "expected no output"; }
said() { grep -qiE -- "$1" "$OUT" || fail "output does not match: $1"; }
absent() { [ ! -e "$1" ] && [ ! -L "$1" ] || fail "$1 should not exist"; }
same() { cmp -s "$1" "$2" || fail "$1 differs from $2"; }
units_gone() { [ -z "$(find "$UNITS" ! -type d)" ] || fail "left in $UNITS: $(find "$UNITS" ! -type d)"; }

expect_log() {
    [ "$(cat "$BOX/systemctl.log" 2>/dev/null)" = "$1" ] \
        || fail "systemctl was called with: $(cat "$BOX/systemctl.log" 2>/dev/null)"
}

# Names, modes, owners and contents; not timestamps.
snapshot() {
    find /etc/pam.d /usr/lib/pam.d "$UNITS" -printf '%p %y %m %U:%G %l\n' | sort
    find /etc/pam.d /usr/lib/pam.d "$UNITS" -type f -exec sha256sum {} + | sort -k2
}

# Qt keeps the text as UTF-16.
greeter() { { printf '\177ELF\0'; printf '%s' "$1" | sed 's/./&\x00/g'; printf 'end'; } >"$2"; }

supported() {
    greeter "xkde-fingerprintkde-smartcardkscreenlocker_worker" "$GREETER"
    printf '#%%PAM-1.0\nauth include system-local-login\n' >/usr/lib/pam.d/kde
    # KDE ships this one whether or not there is fingerprint software.
    printf '#%%PAM-1.0\n-auth required pam_fprintd.so\n' >"$VENDOR_FILE"
}

installed() {
    run install
    expect_status 0
    rm "$BOX/systemctl.log"
}

# ---- Cases ----

case_installs_in_order() {
    run install
    expect_status 0
    expect_log "daemon-reload pam=no socket=yes service=yes
enable --now face-auth.socket pam=no socket=yes service=yes"
    same "$SOCKET" "$TOP/repo/systemd/face-auth.socket"
    same "$SERVICE" "$TOP/repo/systemd/face-auth@.service"
    same "$PAM_FILE" "$TOP/repo/pam/kde-fingerprint"
    local file
    for file in "$SOCKET" "$SERVICE" "$PAM_FILE"; do
        [ "$(stat -c '%a %u:%g' "$file")" = "644 0:0" ] || fail "wrong mode or owner: $file"
    done
}

case_strict_umask() {
    umask 077
    run install
    expect_status 0
    [ "$(stat -c %a "$PAM_FILE")" = 644 ] || fail "the lock screen could not read $PAM_FILE"
}

case_reinstall_changes_nothing() {
    installed
    snapshot >"$BOX/first"
    run install
    expect_status 0
    snapshot >"$BOX/second"
    same "$BOX/first" "$BOX/second"
}

case_reinstall_keeps_the_socket_running() {
    installed
    echo "# old" | tee -a "$SERVICE" >/dev/null
    run install
    expect_status 0
    expect_log "daemon-reload pam=yes socket=yes service=yes
enable --now face-auth.socket pam=yes socket=yes service=yes"
}

# An active socket keeps its old settings until it is restarted.
case_changed_socket_is_restarted() {
    installed
    rm "$PAM_FILE"
    echo "# old" >>"$SOCKET"
    run install
    expect_status 0
    expect_log "daemon-reload pam=no socket=yes service=yes
enable --now face-auth.socket pam=no socket=yes service=yes
restart face-auth.socket pam=no socket=yes service=yes"
}

case_restart_failure_means_no_pam_file() {
    installed
    echo "# old" >>"$SOCKET"
    touch "$BOX/fail.restart"
    run install
    expect_status 1
    absent "$PAM_FILE"
    units_gone
}

case_reinstall_updates_our_files() {
    installed
    echo "# old" | tee -a "$SOCKET" "$SERVICE" "$PAM_FILE" >/dev/null
    run install
    expect_status 0
    same "$SOCKET" "$TOP/repo/systemd/face-auth.socket"
    same "$SERVICE" "$TOP/repo/systemd/face-auth@.service"
    same "$PAM_FILE" "$TOP/repo/pam/kde-fingerprint"
}

skipped() {
    snapshot >"$BOX/before"
    run install
    expect_status 3
    snapshot >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$BOX/systemctl.log"
}

# Without a KDE lock screen there is nothing to tell the user.
case_skips_without_greeter() { rm "$GREETER"; skipped; silent; }
case_skips_greeter_without_fingerprint_slot() {
    greeter "kde-facekde-smartcardkscreenlocker_worker" "$GREETER"
    skipped
    said "KDE lock screen.*Plasma 6\.8"
}
# Plasma before 6.8, where a typed password could wait for a scan.
case_skips_greeter_without_worker() {
    greeter "kde-fingerprintkde-smartcard" "$GREETER"
    skipped
    said "KDE lock screen.*Plasma 6\.8"
}
case_skips_without_kde_pam_file() { rm /usr/lib/pam.d/kde; skipped; said "PAM file"; }
case_skips_without_systemctl() { rm "$BOX/bin/systemctl"; skipped; said "systemd is not running"; }
case_skips_when_systemd_is_not_running() { touch "$BOX/fail.show"; skipped; said "systemd is not running"; }

case_skips_with_selinux() {
    printf '#!/bin/bash\nexit 0\n' >"$BOX/bin/selinuxenabled"
    chmod +x "$BOX/bin/selinuxenabled"
    skipped
    said "SELinux"
}

# selinuxenabled is not always installed.
case_skips_with_selinux_without_its_tools() {
    mkdir /sys/fs/selinux
    echo 1 >/sys/fs/selinux/enforce
    skipped
    said "SELinux"
}

case_installs_with_selinux_off() {
    printf '#!/bin/bash\nexit 1\n' >"$BOX/bin/selinuxenabled"
    chmod +x "$BOX/bin/selinuxenabled"
    run install
    expect_status 0
}

case_kde_pam_file_in_etc() {
    mv /usr/lib/pam.d/kde /etc/pam.d/kde
    run install
    expect_status 0
}

case_greeter_in_multiarch_libexec() {
    rm "$GREETER"
    mkdir -p /usr/lib/x86_64-linux-gnu/libexec
    greeter "kde-fingerprintkscreenlocker_worker" /usr/lib/x86_64-linux-gnu/libexec/kscreenlocker_greet
    run install
    expect_status 0
}

case_greeter_in_libexec() {
    [ -d /usr/libexec ] || { echo "SKIP: there is no /usr/libexec here"; return 0; }
    rm "$GREETER"
    greeter "kde-fingerprintkscreenlocker_worker" /usr/libexec/kscreenlocker_greet
    run install
    expect_status 0
}

left_alone() {
    snapshot >"$BOX/before"
    run install
    expect_status 4
    said "$1"
    snapshot >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$BOX/systemctl.log"
}

case_leaves_foreign_file() { echo "auth required pam_howdy.so" >"$PAM_FILE"; left_alone "$PAM_FILE"; }
# Fedora has KDE's file here, not in /usr/lib/pam.d.
case_leaves_packaged_file() { mv "$VENDOR_FILE" "$PAM_FILE"; left_alone "$PAM_FILE"; }
case_leaves_dangling_symlink() { ln -s /nonexistent "$PAM_FILE"; left_alone "$PAM_FILE"; }

# Even a link to a file with our marker.
case_leaves_symlink() {
    cp "$TOP/repo/pam/kde-fingerprint" "$BOX/linked"
    ln -s "$BOX/linked" "$PAM_FILE"
    left_alone "$PAM_FILE"
    same "$BOX/linked" "$TOP/repo/pam/kde-fingerprint"
}

case_vendor_file_is_normal() {
    cp -a "$VENDOR_FILE" "$BOX/vendor.before"
    installed
    same "$PAM_FILE" "$TOP/repo/pam/kde-fingerprint"
    same "$VENDOR_FILE" "$BOX/vendor.before"
    run remove
    expect_status 0
    absent "$PAM_FILE"
    same "$VENDOR_FILE" "$BOX/vendor.before"
}

case_installs_without_vendor_file() {
    rm "$VENDOR_FILE"
    run install
    expect_status 0
}

# fingerprint_software <file> — blocks a first install, and leaves an earlier one
# exactly as it is.
fingerprint_software() {
    mkdir -p "$(dirname "$1")"
    touch "$1"
    left_alone "fingerprint software.*$1"
    rm "$1"

    installed
    echo "# old" | tee -a "$SOCKET" "$SERVICE" "$PAM_FILE" >/dev/null
    touch "$1"
    left_alone "fingerprint software.*$1"
    said "sudo rm $PAM_FILE"
}

case_fingerprint_module_blocks() { fingerprint_software /usr/lib/security/pam_fprintd.so; }
case_fingerprint_module_in_multiarch_blocks() { fingerprint_software /usr/lib/x86_64-linux-gnu/security/pam_fprintd.so; }
case_fingerprint_service_blocks() {
    fingerprint_software /usr/share/dbus-1/system-services/net.reactivated.Fprint.service
}

# Turning face unlock off must work whatever else is installed.
case_remove_with_fingerprint_software() {
    installed
    mkdir -p /usr/lib/security
    touch /usr/lib/security/pam_fprintd.so
    run remove
    expect_status 0
    absent "$PAM_FILE"
    units_gone
}

case_socket_failure_means_no_pam_file() {
    touch "$BOX/fail.enable"
    run install
    expect_status 1
    said "systemctl enable broke"
    absent "$PAM_FILE"
    units_gone
}

case_socket_failure_on_reinstall() {
    installed
    touch "$BOX/fail.enable"
    run install
    expect_status 1
    absent "$PAM_FILE"
    units_gone
}

case_reload_failure_means_no_pam_file() {
    touch "$BOX/fail.daemon-reload"
    run install
    expect_status 1
    absent "$PAM_FILE"
}

# Only the last rename, the one of the PAM file, fails.
case_failed_rename_leaves_no_pam_file() {
    cat >"$BOX/bin/mv" <<STUB
#!/bin/bash
[ "\${*: -1}" != "$PAM_FILE" ] || exit 3
exec "$TOP/tools/mv" "\$@"
STUB
    chmod +x "$BOX/bin/mv"
    run install
    expect_status 1
    absent "$PAM_FILE"
}

case_remove_order() {
    installed
    run remove
    expect_status 0
    expect_log "disable --now face-auth.socket pam=no socket=yes service=yes
daemon-reload pam=no socket=no service=no"
    absent "$PAM_FILE"
    units_gone
}

# "sudo rm /etc/pam.d/kde-fingerprint" is the documented way to turn it off.
case_remove_after_turning_it_off() {
    installed
    rm "$PAM_FILE"
    run remove
    expect_status 0
    units_gone
}

case_remove_leaves_foreign_file() {
    installed
    echo "auth required pam_howdy.so" | tee "$PAM_FILE" >"$BOX/before"
    run remove
    expect_status 4
    said "$PAM_FILE"
    same "$PAM_FILE" "$BOX/before"
    units_gone
}

case_remove_leaves_symlink() {
    installed
    mv "$PAM_FILE" "$BOX/linked"
    ln -s "$BOX/linked" "$PAM_FILE"
    run remove
    expect_status 4
    [ -L "$PAM_FILE" ] || fail "the symlink was removed"
    same "$BOX/linked" "$TOP/repo/pam/kde-fingerprint"
    units_gone
}

# The units stay, so that a second run can finish the job.
case_remove_reports_a_socket_that_does_not_stop() {
    installed
    touch "$BOX/fail.disable"
    run remove
    expect_status 1
    absent "$PAM_FILE"
    [ -e "$SOCKET" ] || fail "the socket unit was deleted"
    rm "$BOX/fail.disable"
    run remove
    expect_status 0
    units_gone
}

# What an interrupted removal can leave.
case_remove_finishes_with_only_the_service_left() {
    installed
    rm "$PAM_FILE" "$SOCKET" "$UNITS/sockets.target.wants/face-auth.socket"
    run remove
    expect_status 0
    expect_log "daemon-reload pam=no socket=no service=no"
    units_gone
}

case_remove_finishes_with_only_the_socket_left() {
    installed
    rm "$PAM_FILE" "$SERVICE"
    run remove
    expect_status 0
    units_gone
}

# The socket unit goes last: without it the socket could not be stopped again.
case_interrupted_remove_can_be_finished() {
    installed
    cat >"$BOX/bin/rm" <<STUB
#!/bin/bash
"$TOP/tools/rm" "\$@"
[[ "\${*: -1}" != "$UNITS"/face-auth* ]] || kill -KILL \$PPID
STUB
    chmod +x "$BOX/bin/rm"
    run remove
    [ "$STATUS" -eq 137 ] || fail "expected the script to be killed"
    [ -e "$SOCKET" ] || fail "the socket unit was deleted first"
    rm "$BOX/bin/rm"
    run remove
    expect_status 0
    units_gone
}

case_remove_nothing_installed() {
    snapshot >"$BOX/before"
    run remove
    expect_status 3
    snapshot >"$BOX/after"
    same "$BOX/before" "$BOX/after"
    absent "$BOX/systemctl.log"
}

case_kde_file_untouched() {
    cp /usr/lib/pam.d/kde /etc/pam.d/kde
    stat -c '%n %i %Y %a' /etc/pam.d/kde /usr/lib/pam.d/kde >"$BOX/before"
    sha256sum /etc/pam.d/kde /usr/lib/pam.d/kde >>"$BOX/before"
    installed
    run remove
    expect_status 0
    stat -c '%n %i %Y %a' /etc/pam.d/kde /usr/lib/pam.d/kde >"$BOX/after"
    sha256sum /etc/pam.d/kde /usr/lib/pam.d/kde >>"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_bad_arguments() {
    snapshot >"$BOX/before"
    run
    expect_status 1
    run purge
    expect_status 1
    run install now
    expect_status 1
    snapshot >"$BOX/after"
    same "$BOX/before" "$BOX/after"
}

case_units_are_valid() {
    [ -x /usr/bin/systemd-analyze ] || { echo "SKIP: systemd-analyze is not installed"; return 0; }
    mkdir "$BOX/verify"
    cp "$TOP/repo/systemd/face-auth.socket" "$BOX/verify/"
    sed 's|^ExecStart=/usr/local/bin/face-auth |ExecStart=/usr/bin/true |' \
        "$TOP/repo/systemd/face-auth@.service" >"$BOX/verify/face-auth@.service"
    grep -q '^ExecStart=/usr/bin/true --serve$' "$BOX/verify/face-auth@.service" || fail "unexpected ExecStart"
    STATUS=0
    /usr/bin/systemd-analyze verify "$BOX/verify/face-auth.socket" "$BOX/verify/face-auth@.service" \
        >"$OUT" 2>&1 || STATUS=$?
    expect_status 0
    [ ! -s "$OUT" ] || fail "systemd-analyze has something to report"
}

if [ "${1:-}" = --inside ]; then
    TOP="$2" BOX="$2/$3" OUT="$2/$3/out"
    if [ "$(id -u)" -ne 0 ] || [ "$(readlink /proc/self/ns/mnt)" = "$OUTER_MNT_NS" ]; then
        echo "ABORT: not in a new namespace"
        exit 99
    fi
    cover
    cp "$BOX/bin/systemctl" "$BOX/systemctl.stub"
    assert_covered
    supported
    [ "$3" != probe ] || exit 0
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
    echo "SKIP: lock-screen-test.sh: $1"
    exit 0
}

mkdir "$TOP/probe" "$TOP/repo" "$TOP/tools"
cp -a "$SOURCE/pam" "$SOURCE/systemd" "$TOP/repo/"
unshare -rm true 2>/dev/null || skip "unprivileged user namespaces are not available"
inside probe >"$TOP/probe.log" 2>&1 \
    || skip "cannot cover the system's files in a user namespace: $(tail -n1 "$TOP/probe.log")"

# The system's tools without the ones each case provides itself.
for dir in /usr/bin /bin /usr/sbin /sbin; do
    find "$dir/" -maxdepth 1 ! -type d -exec ln -sf -t "$TOP/tools" {} +
done
rm -f "$TOP/tools/systemctl" "$TOP/tools/selinuxenabled"

# What the script would change if a case escaped its namespace.
real_system() {
    find /etc/pam.d /usr/lib/pam.d /etc/systemd/system /run/face-auth.sock \
        /usr/libexec "$GREETER" /usr/lib/*/libexec /usr/lib/security /usr/lib/*/security \
        /usr/share/dbus-1/system-services \
        -printf '%p %y %m %u:%g %s %T@ %l\n' 2>/dev/null | sort
}
real_system >"$TOP/real.before" || true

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
        if grep -q '^SKIP: ' "$TOP/$name.log"; then
            echo "skip ${name//_/ } ($(sed -n 's/^SKIP: //p' "$TOP/$name.log"))"
        else
            echo "ok   ${name//_/ }"
        fi
    else
        echo "FAIL ${name//_/ }"
        cat "$TOP/$name.log"
        FAILED=1
    fi
done

real_system >"$TOP/real.after" || true
if cmp -s "$TOP/real.before" "$TOP/real.after"; then
    echo "ok   the real system is unchanged"
else
    echo "FAIL the real system changed while the tests ran"
    diff "$TOP/real.before" "$TOP/real.after" || true
    FAILED=1
fi

exit "$FAILED"

#!/bin/bash
# Tests for wallet/face-wallet. It uses fixed paths and needs root, so every
# case runs in its own unprivileged user and mount namespace, with scratch
# copies mounted over /var/lib, /etc/passwd and /etc/shadow, and a stub over
# systemd-creds. No TPM, real password or real root is involved.
set -euo pipefail

CREDS=/usr/bin/systemd-creds
CHKPWD="$(PATH=/usr/bin:/usr/sbin:/bin:/sbin command -v unix_chkpwd || true)"
STORE=/var/lib/face-auth
CRED="$STORE/tester/password.cred"

# Each account's password, and its yescrypt hash.
PLAIN='s3cret'
PLAIN_HASH='$y$j75$8MR9WqA/DqBNwUVzi5wcc1$unFFgmwIr/NE5p7CwY3/UvZ7Zqq7VXZl6Ua2OnHpgA0'
ODD=' s3 crët\n%s" '
ODD_HASH='$y$j75$TSTawLluPbS3Y/ykz.8eN.$CWN3e3KHH/OLlijZKI5nBUbnFyvpqIl1zFeCh.Nct7B'
LONGEST="$(printf 'x%.0s' {1..511})"
LONGEST_HASH='$y$j75$3jkm.rJP1qc5DzzIxzT5y0$vJ2ZleF11MeAepOZnjQSL1aPTu8O/.w3GL5KMu31916'

# ---- Inside the namespace ----

cover() {
    mkdir -p "$BOX/varlib" "$BOX/journal"
    cp "$CHKPWD" "$BOX/real-chkpwd"

    cat >"$BOX/passwd" <<'PASSWD'
root:x:0:0::/root:/bin/bash
tester:x:1000:1000::/home/tester:/bin/bash
odd:x:1001:1001::/home/odd:/bin/bash
longest:x:1002:1002::/home/longest:/bin/bash
locked:x:1003:1003::/home/locked:/bin/bash
faceless:x:1004:1004::/home/faceless:/bin/bash
PASSWD
    cat >"$BOX/shadow" <<SHADOW
root:*:20000::::::
tester:$PLAIN_HASH:20000::::::
odd:$ODD_HASH:20000::::::
longest:$LONGEST_HASH:20000::::::
locked:!$PLAIN_HASH:20000::::::
faceless:$PLAIN_HASH:20000::::::
SHADOW

    # Both record what other processes could see of them: arguments and
    # environment.
    cat >"$BOX/creds" <<STUB
#!/bin/bash
BOX='$BOX'
STUB
    cat >>"$BOX/creds" <<'STUB'
tr '\0' '\n' <"/proc/$$/cmdline" >>"$BOX/creds.args"
tr '\0' '\n' <"/proc/$$/environ" >>"$BOX/creds.env"
name=""
for arg in "$@"; do
    case "$arg" in --name=*) name="${arg#--name=}" ;; esac
done
output="${*: -1}" input="${*: -2:1}"
[ "$output" = - ] || exit 64
case "$1" in
    encrypt)
        [ "$input" = - ] || exit 64
        echo "$name"
        if [ -e "$BOX/encrypt-hangs" ]; then
            touch "$BOX/hanging"
            sleep 20
        fi
        [ ! -e "$BOX/encrypt-fails" ] || exit 1
        if [ -e "$BOX/encrypt-garbles" ]; then
            tr a-z b-za | base64 -w0
        else
            base64 -w0
        fi ;;
    decrypt)
        [ ! -e "$BOX/decrypt-fails" ] || exit 1
        [ "$(head -n1 "$input")" = "$name" ] || exit 1
        tail -n +2 "$input" | base64 -d 2>/dev/null ;;
    *) exit 64 ;;
esac
STUB
    cat >"$BOX/chkpwd" <<STUB
#!/bin/bash
tr '\0' '\n' <"/proc/\$\$/cmdline" >>'$BOX/chkpwd.args'
tr '\0' '\n' <"/proc/\$\$/environ" >>'$BOX/chkpwd.env'
exec '$BOX/real-chkpwd' "\$@"
STUB
    chmod +x "$BOX/creds" "$BOX/chkpwd"

    mount --bind "$BOX/varlib" /var/lib
    mount --bind "$BOX/passwd" /etc/passwd
    mount --bind "$BOX/shadow" /etc/shadow
    mount --bind "$BOX/creds" "$CREDS"
    mount --bind "$BOX/chkpwd" "$CHKPWD"
    # unix_chkpwd reports every wrong password; keep that out of the journal.
    [ ! -d /run/systemd/journal ] || mount --bind "$BOX/journal" /run/systemd/journal
}

# face-wallet must never see the real files. -ef compares device and inode.
assert_covered() {
    local pair
    for pair in /var/lib:varlib /etc/passwd:passwd /etc/shadow:shadow \
                "$CREDS:creds" "$CHKPWD:chkpwd"; do
        [ "${pair%%:*}" -ef "$BOX/${pair#*:}" ] \
            || { echo "ABORT: ${pair%%:*} is not the scratch copy"; exit 99; }
    done
}

# run <input> <command...> — sets STATUS, output in $OUT.
run() {
    printf '%s' "$1" >"$BOX/input"
    shift
    assert_covered
    STATUS=0
    env -i PATH=/usr/bin:/usr/sbin:/bin:/sbin LANG=C.UTF-8 TMPDIR="$BOX" "$@" \
        <"$BOX/input" >"$OUT" 2>&1 || STATUS=$?
}

# wallet <input> <arguments...> — as `sudo` would run it for tester.
wallet() {
    local input="$1"
    shift
    run "$input" SUDO_USER=tester "$WALLET" "$@"
}

fail() {
    echo "  $1"
    echo "  --- exit ${STATUS:-?}, last output:"
    sed 's/^/  | /' "$OUT" 2>/dev/null || true
    exit 1
}

expect_status() { [ "$STATUS" -eq "$1" ] || fail "expected exit $1"; }
said() { grep -qF -- "$1" "$OUT" || fail "output does not contain: $1"; }
absent() { [ ! -e "$1" ] || fail "$1 should not exist"; }
same() { cmp -s "$1" "$2" || fail "$1 differs from $2"; }
mode_is() { [ "$(stat -c '%a %u:%g' "$2")" = "$1 0:0" ] || fail "$2 is $(stat -c '%a %u:%g' "$2")"; }
snapshot() { find "$STORE" -printf '%p %y %m\n' | sort; find "$STORE" -type f -exec sha256sum {} + | sort; }
unchanged() { snapshot >"$BOX/after"; same "$BOX/before" "$BOX/after"; }

# holds <user> <password> — the exact bytes are stored, bound to the account.
holds() {
    local file="$STORE/$1/password.cred"
    [ "$(head -n1 "$file")" = "authface-$1" ] || fail "wrong credential name"
    tail -n +2 "$file" | base64 -d | cmp -s - <(printf '%s' "$2") || fail "other bytes were stored"
}

no_leak() {
    local file
    for file in "$OUT" "$BOX"/creds.{args,env} "$BOX"/chkpwd.{args,env}; do
        [ -s "$file" ] || fail "$file is empty, nothing was checked"
        ! grep -qF -- "$1" "$file" || fail "the password is in $file"
    done
}

# An earlier stored password; $BOX/before is what must survive.
stored() {
    wallet "$PLAIN"$'\n' store
    expect_status 0
    snapshot >"$BOX/before"
}

# on_terminal <keys> [<command> <more-keys>] — run `store` on a terminal and type
# <keys> at the prompt, then <more-keys> once <command> succeeds. Leaves the
# terminal settings in $BOX/stty.before and .after. With JOB_CONTROL=1 the shell
# continues `store` with `fg` if it is stopped.
on_terminal() {
    cat >"$BOX/session" <<SESSION
# Trapped, not ignored, so that Ctrl-C still reaches face-wallet.
trap : INT QUIT
tty >'$BOX/tty'
[ -z '${JOB_CONTROL:-}' ] || set -m
stty -a >'$BOX/stty.before'
settings=\$(stty -g)
SUDO_USER=tester '$WALLET' store
code=\$?
# Interactive shells restore the terminal when a job stops; this one does not.
[ "\$code" -ne 148 ] || { stty "\$settings"; fg; code=\$?; }
echo "\$code" >'$BOX/status'
stty -a >'$BOX/stty.after'
SESSION
    assert_covered
    mkfifo "$BOX/keys"
    # Background jobs start with Ctrl-C ignored; a login shell does not.
    env -i --default-signal=INT,QUIT \
        PATH=/usr/bin:/usr/sbin:/bin:/sbin TERM=dumb SHELL=/bin/bash \
        script -qfec "bash '$BOX/session'" /dev/null <"$BOX/keys" >"$OUT" 2>&1 &
    exec 4>"$BOX/keys"
    wait_for prompted
    printf '%b' "$1" >&4
    if [ -n "${2:-}" ]; then
        wait_for "$2"
        printf '%b' "$3" >&4
    fi
    wait_for test -s "$BOX/stty.after"
    exec 4>&-
    wait
    STATUS="$(cat "$BOX/status")"
}

wait_for() {
    local tries=0
    until "$@"; do
        tries=$((tries + 1))
        [ "$tries" -lt 100 ] || fail "timed out waiting for: $*"
        sleep 0.1
    done
}

# The prompt is out before the echo is off.
prompted() {
    grep -qF "Login password for tester:" "$OUT" \
        && stty -a -F "$(cat "$BOX/tty")" | grep -qE '(^| )-echo( |$)'
}

encrypting() { [ -e "$BOX/hanging" ]; }

# stub_tool <name> <commands> — run <commands> after the real tool, which sees
# the same arguments. $STATUS is the tool's exit status.
stub_tool() {
    cp "/usr/bin/$1" "$BOX/real-$1"
    cat >"$BOX/stub-$1" <<STUB
#!/bin/bash
BOX='$BOX'
'$BOX/real-$1' "\$@"
STATUS=\$?
$2
exit "\$STATUS"
STUB
    chmod +x "$BOX/stub-$1"
    mount --bind "$BOX/stub-$1" "/usr/bin/$1"
}

# ---- store ----

case_store() {
    chmod 0755 "$STORE/tester"
    wallet "$PLAIN"$'\n' store
    expect_status 0
    said "encrypted with this computer's TPM"
    said "Anyone with root access on this computer can recover it."
    said "So can whoever fools the face scan, where sudo accepts a face"
    said "To undo: sudo face-wallet remove"
    mode_is 600 "$CRED"
    mode_is 700 "$STORE/tester"
    holds tester "$PLAIN"
    [ "$(ls -A "$STORE/tester")" = "embeddings.bin
password.cred" ] || fail "unexpected files: $(ls -A "$STORE/tester")"
}

case_store_odd_characters() {
    wallet "$ODD"$'\n' store --user odd
    expect_status 0
    holds odd "$ODD"
    absent "$CRED"
}

case_store_replaces_an_earlier_one() {
    printf 'authface-tester\nb2xk' >"$CRED"
    wallet "$PLAIN"$'\n' store
    expect_status 0
    holds tester "$PLAIN"
}

case_store_wrong_password() {
    local input
    for input in $'wrong\n' $'\n' ''; do
        wallet "$input" store
        expect_status 1
        said "not the current password"
        absent "$BOX/creds.args"
        absent "$CRED"
    done
}

case_store_locked_account() {
    wallet "$PLAIN"$'\n' store --user locked
    expect_status 1
    absent "$BOX/creds.args"
    absent "$STORE/locked/password.cred"
}

case_store_length_limit() {
    wallet "$LONGEST"$'\n' store --user longest
    expect_status 0
    holds longest "$LONGEST"
    rm "$STORE/longest/password.cred" "$BOX"/creds.* "$BOX"/chkpwd.*

    # Bytes count, not characters: 256 of these are 512 bytes.
    local input
    for input in "x$LONGEST" "$(printf 'ë%.0s' {1..256})"; do
        wallet "$input"$'\n' store --user longest
        expect_status 1
        said "longer than 511 bytes"
        absent "$BOX/chkpwd.args"
        absent "$STORE/longest/password.cred"
    done
}

case_encryption_arguments() {
    local arg
    wallet "$PLAIN"$'\n' store
    expect_status 0
    for arg in encrypt --with-key=host+tpm2 --tpm2-pcrs=7 --name=authface-tester; do
        grep -qxF -- "$arg" "$BOX/creds.args" || fail "$arg was not passed"
    done
    no_leak "$PLAIN"
}

case_password_does_not_leak_from_an_odd_shell() {
    # Tracing, exporting everything, and variables that are already exported.
    run "$PLAIN"$'\n' SUDO_USER=tester PASSWORD=old password=old bash -axv "$WALLET" store
    expect_status 0
    no_leak "$PLAIN"
    rm "$BOX"/creds.* "$BOX"/chkpwd.*
    run "$PLAIN"$'\n' SUDO_USER=tester SHELLOPTS=allexport:xtrace:verbose "$WALLET" store
    expect_status 0
    no_leak "$PLAIN"
}

case_encryption_fails() {
    stored
    touch "$BOX/encrypt-fails"
    wallet "$PLAIN"$'\n' store
    expect_status 1
    unchanged
}

case_encrypted_copy_is_wrong() {
    stored
    touch "$BOX/encrypt-garbles"
    wallet "$PLAIN"$'\n' store
    expect_status 1
    unchanged
}

case_encrypted_copy_cannot_be_opened() {
    stored
    touch "$BOX/decrypt-fails"
    wallet "$PLAIN"$'\n' store
    expect_status 1
    unchanged
}

case_store_with_closed_input() {
    # shellcheck disable=SC2016 # expanded by the inner shell
    run "" SUDO_USER=tester bash -c '"$0" store <&-' "$WALLET"
    expect_status 1
    said "not the current password"
    ! grep -qE "unbound|descriptor" "$OUT" || fail "a shell error is shown"
    absent "$CRED"
}

case_signal_once_the_change_is_made() {
    stub_tool mv 'kill -TERM $PPID'
    wallet "$PLAIN"$'\n' store
    expect_status 0
    holds tester "$PLAIN"
    stub_tool rm 'kill -TERM $PPID'
    wallet "" remove
    expect_status 0
    absent "$CRED"
}

case_output_closed_once_the_change_is_made() {
    # The reader leaves after the notice, before the last message.
    stub_tool mv 'sleep 0.5'
    # shellcheck disable=SC2016 # expanded by the inner shell
    run "$PLAIN"$'\n' SUDO_USER=tester BOX="$BOX" bash -c \
        '{ "$0" store; echo $? >"$BOX/status"; } | grep -m1 "To undo"' "$WALLET"
    STATUS="$(cat "$BOX/status")"
    expect_status 0
    holds tester "$PLAIN"
    # shellcheck disable=SC2016 # expanded by the inner shell
    run "" SUDO_USER=tester bash -c '"$0" remove >/dev/full' "$WALLET"
    expect_status 0
    absent "$CRED"
}

case_changes_are_synced() {
    # shellcheck disable=SC2016 # expanded by the stub
    stub_tool sync 'echo "$1:" $(ls -A /var/lib/face-auth/tester) >>"$BOX/synced"
[ ! -e "$BOX/sync-fails" ] || [ ! -d "$1" ] || STATUS=1'
    echo partial >"$STORE/tester/.password.cred.123"
    wallet "$PLAIN"$'\n' store
    expect_status 0
    [ "$(tail -n1 "$BOX/synced")" = "$STORE/tester: embeddings.bin password.cred" ] \
        || fail "last sync after store: $(tail -n1 "$BOX/synced")"
    wallet "" remove
    expect_status 0
    [ "$(tail -n1 "$BOX/synced")" = "$STORE/tester: embeddings.bin" ] \
        || fail "last sync after remove: $(tail -n1 "$BOX/synced")"

    # The change is made all the same, so this is only a warning.
    touch "$BOX/sync-fails"
    wallet "$PLAIN"$'\n' store
    expect_status 0
    said "Warning"
    holds tester "$PLAIN"
}

case_store_clears_leftovers() {
    echo partial >"$STORE/tester/.password.cred.123"
    touch "$BOX/encrypt-fails"
    wallet "$PLAIN"$'\n' store
    expect_status 1
    rm "$BOX/encrypt-fails"
    wallet "$PLAIN"$'\n' store
    expect_status 0
    [ "$(ls -A "$STORE/tester")" = "embeddings.bin
password.cred" ] || fail "unexpected files: $(ls -A "$STORE/tester")"
}

case_temporary_file_taken_away() {
    # What a concurrent `store` that finishes first does.
    stored
    # shellcheck disable=SC2016 # expanded by the stub
    stub_tool sync '[ -d "$1" ] || rm -f "$1"'
    wallet "$PLAIN"$'\n' store
    expect_status 1
    said "Nothing was changed."
    unchanged
}

case_undo_line() {
    wallet "$PLAIN"$'\n' store
    grep -qxF "To undo: sudo face-wallet remove" "$OUT" || fail "wrong undo line"
    wallet "$ODD"$'\n' store --user odd
    grep -qxF "To undo: sudo face-wallet remove --user odd" "$OUT" || fail "wrong undo line"
}

case_store_without_a_face() {
    wallet "$PLAIN"$'\n' store --user faceless
    expect_status 1
    said "face-enroll"
    absent "$BOX/chkpwd.args"
    absent "$STORE/faceless"
}

# ---- On a terminal ----

case_typed_password_is_not_shown() {
    on_terminal "$PLAIN\n"
    expect_status 0
    holds tester "$PLAIN"
    no_leak "$PLAIN"
    same "$BOX/stty.before" "$BOX/stty.after"
}

case_ctrl_c_at_the_prompt() {
    stored
    on_terminal 's3c\003'
    expect_status 1
    unchanged
    same "$BOX/stty.before" "$BOX/stty.after"
}

case_ctrl_backslash_at_the_prompt() {
    on_terminal 's3c\034'
    expect_status 1
    absent "$CRED"
    same "$BOX/stty.before" "$BOX/stty.after"
}

case_ctrl_z_at_the_prompt() {
    # Enough for a stopped `store` to be continued by the shell.
    paused() { sleep 1; }
    JOB_CONTROL=1 on_terminal '\032' paused "$PLAIN\n"
    expect_status 0
    holds tester "$PLAIN"
    no_leak "$PLAIN"
    same "$BOX/stty.before" "$BOX/stty.after"
}

case_ctrl_c_while_encrypting() {
    stored
    touch "$BOX/encrypt-hangs"
    on_terminal "$PLAIN\n" encrypting '\003'
    expect_status 1
    unchanged
    same "$BOX/stty.before" "$BOX/stty.after"
}

# ---- remove and status ----

case_remove() {
    stored
    # What a power cut during `store` can leave.
    echo partial >"$STORE/tester/.password.cred.123"
    wallet "" remove
    expect_status 0
    [ "$(ls -A "$STORE/tester")" = embeddings.bin ] || fail "left: $(ls -A "$STORE/tester")"
    wallet "" remove
    expect_status 3
}

case_status() {
    wallet "" status
    expect_status 3
    wallet "" status --user faceless
    expect_status 3
    stored
    wallet "" status
    expect_status 0
    no_leak "$PLAIN"
    touch "$BOX/decrypt-fails"
    wallet "" status
    expect_status 4
    said "face-wallet store"
    no_leak "$PLAIN"
    unchanged
}

# ---- Refusals ----

case_refusals() {
    local args
    snapshot >"$BOX/before"
    for args in "store --user nobody-here" "store --user ../x" \
                "store --user ." "store --user -x" "store --user" "store --user tester more" \
                "store --other tester" "frobnicate" ""; do
        # shellcheck disable=SC2086 # split into arguments
        wallet "$PLAIN"$'\n' $args
        expect_status 1
        [ -s "$OUT" ] || fail "no message for: $args"
        unchanged
    done
    # A user ID is not a name, though getent finds the account by it.
    wallet "$PLAIN"$'\n' store --user 1000
    expect_status 1
    said "no user named 1000"
    wallet "$PLAIN"$'\n' store --user ""
    expect_status 1
    run "$PLAIN"$'\n' "$WALLET" store
    expect_status 1
    said "--user"
    # A namespace within, where this process is nobody but keeps its access.
    run "$PLAIN"$'\n' SUDO_USER=tester unshare -U "$WALLET" store
    expect_status 1
    said "sudo"
    unchanged
    absent "$BOX/creds.args"
}

if [ "${1:-}" = --inside ]; then
    TOP="$2" BOX="$2/$3" OUT="$2/$3/out"
    if [ "$(id -u)" -ne 0 ] || [ "$(readlink /proc/self/ns/mnt)" = "$OUTER_MNT_NS" ]; then
        echo "ABORT: not in a new namespace"
        exit 99
    fi
    cover
    assert_covered
    [ "$3" != probe ] || exit 0
    for user in tester odd longest locked; do
        mkdir -p -m 0700 "$STORE" "$STORE/$user"
        echo "face of $user" >"$STORE/$user/embeddings.bin"
    done
    "case_$3"
    exit 0
fi

# ---- Outside ----

SELF="$(readlink -f "$0")"
WALLET="$(dirname "$(dirname "$SELF")")/wallet/face-wallet"
export WALLET
[ -x "$WALLET" ] || { echo "FAIL $WALLET does not exist or is not executable"; exit 1; }
TOP="$(mktemp -d)"
trap 'chmod -R u+rwx "${TOP:?}"; rm -rf "${TOP:?}"' EXIT
OUTER_MNT_NS="$(readlink /proc/self/ns/mnt)"
export OUTER_MNT_NS

inside() { unshare -rm bash "$SELF" --inside "$TOP" "$1"; }

skip() {
    echo "SKIP: face-wallet-test.sh: $1"
    exit 0
}

[ -x "$CREDS" ] || skip "systemd-creds is not installed"
[ -n "$CHKPWD" ] || skip "unix_chkpwd is not installed"
command -v script >/dev/null || skip "script (util-linux) is not installed"
unshare -rm true 2>/dev/null || skip "unprivileged user namespaces are not available"
mkdir "$TOP/probe"
inside probe >"$TOP/probe.log" 2>&1 \
    || skip "cannot cover the system's files in a user namespace: $(tail -n1 "$TOP/probe.log")"

# What face-wallet would change if a case escaped its namespace.
real_system() { stat -c '%n %a %u:%g %s %y' /etc/passwd /etc/shadow "$CREDS" "$CHKPWD" "$STORE" 2>&1 || true; }
real_system >"$TOP/real.before"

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

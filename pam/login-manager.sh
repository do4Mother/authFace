#!/bin/bash
# Adds or removes the authFace block in a login manager's PAM file.
#
#   login-manager.sh install|remove <service> [--root DIR]
#
# DIR prefixes /etc and /usr/lib. Exit codes:
#   0  done
#   1  failed, the PAM file is as it was
#   3  the service is not installed
#   4  unsupported layout, the PAM file is as it was
#
# A mistake here can lock the user out of the login screen, so the new file is
# built aside and renamed over the old one, and anything unexpected is refused.
set -euo pipefail
export LC_ALL=C

BEGIN_PREFIX="# authface-begin (original: "
END_MARK="# authface-end"
CREATED_PREFIX="# authface-created sha256="
# `include` and `substack` of system-login in the auth stack, nothing else.
LOGIN_RE='^[[:space:]]*auth[[:space:]]+(include|substack)[[:space:]]+system-login([[:space:]]+#.*)?[[:space:]]*$'

WORK_DIR=""
NEW_FILE=""
WANTED_STATUS=0

# set -e exits with whatever the failing command returned, which could read as
# 3 or 4. Only a deliberate die() may report those.
cleanup() {
    local status=$?
    [ -z "$NEW_FILE" ] || rm -f "$NEW_FILE"
    [ -z "$WORK_DIR" ] || rm -rf "$WORK_DIR"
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

unsupported() {
    die 4 "Warning: $1; leaving $ETC_FILE alone."
}

usage() {
    die 1 "Usage: login-manager.sh install|remove <service> [--root DIR]"
}

# What goes between the markers, both to write it and to recognise it.
# If this ever changes, also recognise the old body in strip_block, or upgrades
# will be refused as edited.
#
# With `substack`, a failed password no longer stops the stack as the vendor's
# `include` does: later auth modules such as pam_kwallet5 still run. The login
# fails all the same.
block_body() {
    cat <<'BLOCK'
auth        requisite   pam_nologin.so
auth        requisite   pam_shells.so
auth        requisite   pam_faillock.so preauth
auth        [success=1 auth_err=die default=ignore] /usr/local/lib/security/pam_authface.so
auth        substack    system-login
BLOCK
}

# line_numbers <regex> <file>
line_numbers() {
    awk -v re="$1" '$0 ~ re { print NR }' "$2"
}

# splice <file> <line> <replacement-file> — print <file> with that one line
# replaced. head and tail copy bytes, so everything else survives exactly.
splice() {
    head -n "$(($2 - 1))" "$1"
    cat "$3"
    tail -n "+$(($2 + 1))" "$1"
}

# replace_file <source> <destination> [reference] — atomically. Owner and mode
# come from <reference>; without one the file is 0644.
replace_file() {
    NEW_FILE="$(mktemp "$(dirname "$2")/.face-auth.XXXXXX")"
    cat "$1" >"$NEW_FILE"
    if [ -n "${3:-}" ]; then
        chown --reference="$3" "$NEW_FILE"
        chmod --reference="$3" "$NEW_FILE"
    else
        chmod 0644 "$NEW_FILE"
    fi
    # On disk before the rename, or a power loss could leave an empty file.
    sync "$NEW_FILE"
    mv -fT "$NEW_FILE" "$2"
    NEW_FILE=""
}

# strip_block <source> <destination> — put the original line back where the
# block is. Sets HAD_BLOCK. Refuses markers it cannot account for.
strip_block() {
    local begins ends line original last
    begins="$(line_numbers "^# authface-begin" "$1")"
    ends="$(line_numbers "^$END_MARK" "$1")"
    HAD_BLOCK=""
    if [ -z "$begins" ] && [ -z "$ends" ]; then
        cat "$1" >"$2"
        return
    fi
    [[ "$begins" =~ ^[0-9]+$ && "$ends" =~ ^[0-9]+$ ]] && [ "$begins" -lt "$ends" ] \
        || unsupported "the authFace markers are unmatched or repeated"

    line="$(sed -n "${begins}p" "$1")"
    original="${line#"$BEGIN_PREFIX"}"
    original="${original%)}"
    [ "$line" = "$BEGIN_PREFIX$original)" ] && [[ "$original" =~ $LOGIN_RE ]] \
        || unsupported "the authface-begin marker has been altered"

    last="$(sed -n "${ends}p" "$1")"
    [ "$last" = "$END_MARK" ] || unsupported "the authface-end marker has been altered"

    # Anything else between the markers would be thrown away with the block.
    sed -n "$((begins + 1)),$((ends - 1))p" "$1" >"$WORK_DIR/found"
    block_body >"$WORK_DIR/expected"
    cmp -s "$WORK_DIR/found" "$WORK_DIR/expected" \
        || unsupported "the authFace block was edited (move your own lines outside the markers and run this again)"

    {
        head -n "$((begins - 1))" "$1"
        printf '%s' "$original"
        # The block ends without a newline only if the original line did.
        if [ "$(head -n "$ends" "$1" | tail -c1 | wc -l)" -eq 1 ]; then
            echo
        fi
        tail -n "+$((ends + 1))" "$1"
    } >"$2"
    HAD_BLOCK=1
}

# The hash recorded in a file this script created, or nothing.
created_hash() {
    sed -n "s/^$CREATED_PREFIX\([0-9a-f]\{64\}\)\$/\1/p" "$1"
}

drop_created_mark() {
    sed "/^$CREATED_PREFIX[0-9a-f]\{64\}\$/d" "$1" >"$2"
}

file_hash() {
    local sum
    sum="$(sha256sum <"$1")"
    echo "${sum%% *}"
}

# untouched_copy <stripped-file> — is this still the vendor copy we made?
untouched_copy() {
    local hash
    hash="$(created_hash "$1")"
    [ -n "$hash" ] || return 1
    drop_created_mark "$1" "$WORK_DIR/unmarked"
    [ "$(file_hash "$WORK_DIR/unmarked")" = "$hash" ]
}

# insert_block <source> <destination>
insert_block() {
    local matches line
    # A literal here: awk -v would eat the backslashes.
    [ -z "$(awk '/\\\r?$/ { print NR }' "$1")" ] \
        || unsupported "it uses backslash line continuations"
    matches="$(line_numbers "$LOGIN_RE" "$1")"
    [[ "$matches" =~ ^[0-9]+$ ]] \
        || unsupported "expected exactly one 'auth include|substack system-login' line"
    line="$(sed -n "${matches}p" "$1")"

    {
        printf '%s%s)\n' "$BEGIN_PREFIX" "$line"
        block_body
        printf '%s' "$END_MARK"
        if [ "$(head -n "$matches" "$1" | tail -c1 | wc -l)" -eq 1 ]; then
            echo
        fi
    } >"$WORK_DIR/block"
    splice "$1" "$matches" "$WORK_DIR/block" >"$2"
}

install_block() {
    local source="" created="" mark at

    if [ -f "$ETC_FILE" ]; then
        strip_block "$ETC_FILE" "$WORK_DIR/stripped"
        source="$WORK_DIR/stripped"
        # Follow the packaged file through updates while our copy is unedited.
        if [ -f "$VENDOR_FILE" ] && untouched_copy "$source"; then
            created=1
        fi
    elif [ -f "$VENDOR_FILE" ]; then
        created=1
    else
        die 3 "$SERVICE is not installed, skipping."
    fi

    [ -z "$created" ] || source="$VENDOR_FILE"
    insert_block "$source" "$WORK_DIR/result"

    if [ -n "$created" ]; then
        mark="$CREATED_PREFIX$(file_hash "$VENDOR_FILE")"
        # Line 2, so that #%PAM-1.0 stays first; above the block if that is
        # where the file starts.
        at=2
        if [[ "$(head -n1 "$WORK_DIR/result")" == "$BEGIN_PREFIX"* ]]; then
            at=1
        fi
        {
            head -n "$((at - 1))" "$WORK_DIR/result"
            echo "$mark"
            tail -n "+$at" "$WORK_DIR/result"
        } >"$WORK_DIR/marked"
        mkdir -p "$(dirname "$ETC_FILE")"
        replace_file "$WORK_DIR/marked" "$ETC_FILE"
        echo "Note: /etc/pam.d/$SERVICE now overrides the packaged file; re-run deploy.sh after login manager updates."
    else
        if [ -z "$HAD_BLOCK" ]; then
            replace_file "$ETC_FILE" "$BACKUP" "$ETC_FILE"
        fi
        replace_file "$WORK_DIR/result" "$ETC_FILE" "$ETC_FILE"
        echo "Updated $ETC_FILE"
    fi
}

remove_block() {
    [ -f "$ETC_FILE" ] || die 3 "$ETC_FILE does not exist, nothing to remove."
    strip_block "$ETC_FILE" "$WORK_DIR/stripped"
    [ -n "$HAD_BLOCK" ] || return 0

    drop_created_mark "$WORK_DIR/stripped" "$WORK_DIR/result"
    # Never delete the only PAM file the service has.
    if [ -f "$VENDOR_FILE" ] && untouched_copy "$WORK_DIR/stripped"; then
        rm "$ETC_FILE"
        echo "Removed $ETC_FILE; the packaged file applies again."
    else
        replace_file "$WORK_DIR/result" "$ETC_FILE" "$ETC_FILE"
        echo "Restored $ETC_FILE"
    fi

    if [ -f "$BACKUP" ]; then
        if [ -f "$ETC_FILE" ] && cmp -s "$ETC_FILE" "$BACKUP"; then
            rm "$BACKUP"
        else
            echo "Backup kept at $BACKUP"
        fi
    fi
}

[ "$#" -eq 2 ] || [ "$#" -eq 4 ] || usage
ACTION="$1"
SERVICE="$2"
ROOT=""
if [ "$#" -eq 4 ]; then
    [ "$3" = "--root" ] && [ -n "$4" ] || usage
    ROOT="$4"
fi
[[ "$SERVICE" =~ ^[A-Za-z0-9._-]+$ ]] && [ "$SERVICE" != . ] && [ "$SERVICE" != .. ] || usage
[ "$ACTION" = install ] || [ "$ACTION" = remove ] || usage

ETC_FILE="$ROOT/etc/pam.d/$SERVICE"
VENDOR_FILE="$ROOT/usr/lib/pam.d/$SERVICE"
BACKUP="$ETC_FILE.face-auth.bak"

[ ! -L "$ETC_FILE" ] || unsupported "it is a symlink"
[ ! -e "$ETC_FILE" ] || [ -f "$ETC_FILE" ] || unsupported "it is not a regular file"

WORK_DIR="$(mktemp -d)"

"${ACTION}_block"

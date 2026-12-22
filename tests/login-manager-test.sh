#!/bin/bash
# Tests for pam/login-manager.sh. Every case runs against its own temporary
# --root, so nothing here reads or writes the real /etc/pam.d.
set -euo pipefail

SCRIPT="$(cd "$(dirname "$0")/.." && pwd)/pam/login-manager.sh"

TOP="$(mktemp -d)"
trap 'chmod -R u+w "$TOP"; rm -rf "$TOP"' EXIT

FAILED=0

# ---- Fixtures: the packaged files, verbatim ----

plasma_fixture() {
    cat <<'PAM'
#%PAM-1.0

# SPDX-License-Identifier: CC0-1.0
# SPDX-FileCopyrightText: none

auth        include     system-login
-auth       optional    pam_gnome_keyring.so
-auth       optional    pam_kwallet5.so

account     include     system-login

password    include     system-login
-password   optional    pam_gnome_keyring.so    use_authtok

session     optional    pam_keyinit.so          force revoke
session     include     system-login
-session    optional    pam_gnome_keyring.so    auto_start
-session    optional    pam_kwallet5.so         auto_start
PAM
}

sddm_fixture() {
    plasma_fixture | sed '/^# SPDX-/d'
}

ORIGINAL_LINE='auth        include     system-login'

block() {
    printf '# authface-begin (original: %s)\n' "${1-$ORIGINAL_LINE}"
    cat <<'PAM'
auth        requisite   pam_nologin.so
auth        requisite   pam_shells.so
auth        requisite   pam_faillock.so preauth
auth        [success=1 auth_err=die default=ignore] /usr/local/lib/security/pam_authface.so
auth        substack    system-login
# authface-end
PAM
}

# with_block <file> — <file> with its system-login auth line replaced by the
# block. <file> is read several times, so it cannot be a pipe.
with_block() {
    local n
    n="$(grep -n '^auth .*system-login' "$1" | cut -d: -f1)"
    head -n "$((n - 1))" "$1"
    block "$(sed -n "${n}p" "$1")"
    tail -n "+$((n + 1))" "$1"
}

# ---- Harness ----

new_root() {
    ROOT="$(mktemp -d "$TOP/root.XXXXXX")"
    mkdir -p "$ROOT/etc/pam.d" "$ROOT/usr/lib/pam.d"
    ETC="$ROOT/etc/pam.d/plasmalogin"
    VENDOR="$ROOT/usr/lib/pam.d/plasmalogin"
    BAK="$ETC.face-auth.bak"
    REF="$ROOT/reference"
}

# run <args...> — sets STATUS and OUTPUT
run() {
    STATUS=0
    OUTPUT="$("$SCRIPT" "$@" --root "$ROOT" 2>&1)" || STATUS=$?
}

check() {
    local what="$1"
    shift
    if ! "$@" >/dev/null 2>&1; then
        echo "    failed: $what"
        CASE_OK=0
    fi
}

status_is() { check "exit $1 (got $STATUS: $OUTPUT)" test "$STATUS" -eq "$1"; }
says() { check "output mentions '$1'" grep -qF -- "$1" <<<"$OUTPUT"; }
same() { check "$1" cmp "$2" "$3"; }
absent() { check "$(basename "$1") is absent" test ! -e "$1"; }
no_leftovers() {
    check "no temporary files left" test -z \
        "$(find "$ROOT/etc" "$TMPDIR" -mindepth 1 -name '.face-auth.*' -o -path "$TMPDIR/*")"
}

it() {
    local name="$1" fn="$2"
    CASE_OK=1
    new_root
    export TMPDIR="$ROOT/tmp"
    mkdir "$TMPDIR"
    "$fn" || CASE_OK=0
    no_leftovers
    export TMPDIR="$TOP"
    if [ "$CASE_OK" -eq 1 ]; then
        echo "ok   - $name"
    else
        echo "FAIL - $name"
        FAILED=1
    fi
}

# ---- Cases ----

vendor_only() {
    plasma_fixture >"$VENDOR"
    with_block "$VENDOR" | sed "1a # authface-created sha256=$(sha256sum "$VENDOR" | cut -d' ' -f1)" >"$REF"
    run install plasmalogin
    status_is 0
    same "created copy has the exact block and marker" "$REF" "$ETC"
    check "mode 0644" test "$(stat -c %a "$ETC" 2>/dev/null)" = 644
    check "vendor file unchanged" cmp "$VENDOR" <(plasma_fixture)
    absent "$BAK"
    says "Note: /etc/pam.d/plasmalogin now overrides the packaged file; re-run deploy.sh after login manager updates."
}

existing_etc() {
    sddm_fixture >"$ROOT/etc/pam.d/sddm"
    chmod 0640 "$ROOT/etc/pam.d/sddm"
    with_block "$ROOT/etc/pam.d/sddm" >"$REF"
    run install sddm
    status_is 0
    same "edited with the exact block" "$REF" "$ROOT/etc/pam.d/sddm"
    check "mode kept" test "$(stat -c %a "$ROOT/etc/pam.d/sddm")" = 640
    check "backup holds the original" cmp "$ROOT/etc/pam.d/sddm.face-auth.bak" <(sddm_fixture)
}

etc_preferred_over_vendor() {
    plasma_fixture >"$VENDOR"
    sddm_fixture >"$ETC"
    with_block "$ETC" >"$REF"
    run install plasmalogin
    status_is 0
    same "the /etc file is the one edited" "$REF" "$ETC"
}

twice_existing() {
    plasma_fixture >"$ETC"
    run install plasmalogin
    cp "$ETC" "$REF"
    run install plasmalogin
    status_is 0
    same "second install changes nothing" "$REF" "$ETC"
    check "backup still holds the original" cmp "$BAK" <(plasma_fixture)
}

twice_created() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    cp "$ETC" "$REF"
    run install plasmalogin
    status_is 0
    same "second install changes nothing" "$REF" "$ETC"
    absent "$BAK"
}

vendor_update() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    echo "session     optional    pam_new.so" >>"$VENDOR"
    with_block "$VENDOR" | sed "1a # authface-created sha256=$(sha256sum "$VENDOR" | cut -d' ' -f1)" >"$REF"
    run install plasmalogin
    status_is 0
    same "rebuilt from the current vendor file" "$REF" "$ETC"
}

edited_created_reinstall() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    echo "# admin" >>"$ETC"
    cp "$ETC" "$REF"
    echo "# vendor update" >>"$VENDOR"
    run install plasmalogin
    status_is 0
    same "admin's edit is kept, vendor not copied over it" "$REF" "$ETC"
}

remove_created() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    run remove plasmalogin
    status_is 0
    absent "$ETC"
    check "vendor file unchanged" cmp "$VENDOR" <(plasma_fixture)
}

remove_created_after_vendor_update() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    echo "# vendor update" >>"$VENDOR"
    run remove plasmalogin
    status_is 0
    absent "$ETC"
}

remove_created_admin_line() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    echo "session     optional    pam_admin.so" >>"$ETC"
    { plasma_fixture; echo "session     optional    pam_admin.so"; } >"$REF"
    run remove plasmalogin
    status_is 0
    same "block and marker gone, admin's line kept" "$REF" "$ETC"
}

remove_created_vendor_gone() {
    plasma_fixture >"$VENDOR"
    run install plasmalogin
    rm "$VENDOR"
    run remove plasmalogin
    status_is 0
    check "the only PAM file is kept, restored" cmp "$ETC" <(plasma_fixture)
}

remove_edited() {
    plasma_fixture >"$ETC"
    chmod 0600 "$ETC"
    run install plasmalogin
    run remove plasmalogin
    status_is 0
    check "identical to the original" cmp "$ETC" <(plasma_fixture)
    check "mode kept" test "$(stat -c %a "$ETC")" = 600
    absent "$BAK"
}

remove_keeps_differing_backup() {
    plasma_fixture >"$ETC"
    run install plasmalogin
    echo "# admin" >>"$ETC"
    run remove plasmalogin
    status_is 0
    check "admin's line kept" cmp "$ETC" <(plasma_fixture; echo "# admin")
    check "backup kept" cmp "$BAK" <(plasma_fixture)
    says "$BAK"
}

remove_without_block() {
    plasma_fixture >"$ETC"
    run remove plasmalogin
    status_is 0
    check "unchanged" cmp "$ETC" <(plasma_fixture)
}

remove_without_etc() {
    plasma_fixture >"$VENDOR"
    run remove plasmalogin
    status_is 3
    absent "$ETC"
}

awkward_bytes() {
    printf '#%%PAM-1.0\n \tauth\tsubstack  system-login   # a&b \\1 /x/ $(id) ) ' >"$ETC"
    cp "$ETC" "$REF"
    run install plasmalogin
    status_is 0
    check "original kept verbatim in the marker" grep -qxF \
        "# authface-begin (original: $(sed -n 2p "$REF"))" "$ETC"
    check "no final newline added" test -n "$(tail -c1 "$ETC")"
    run remove plasmalogin
    status_is 0
    same "every byte restored" "$REF" "$ETC"
}

no_final_newline_created() {
    plasma_fixture | head -c -1 >"$VENDOR"
    run install plasmalogin
    status_is 0
    check "no final newline added" test -n "$(tail -c1 "$ETC")"
    run remove plasmalogin
    absent "$ETC"
}

auth_on_first_line() {
    echo "$ORIGINAL_LINE" >"$VENDOR"
    run install plasmalogin
    status_is 0
    run remove plasmalogin
    status_is 0
    absent "$ETC"
}

# refused [action] — the action must leave this /etc file alone
refused() {
    cp "$ETC" "$REF"
    run "${1-install}" plasmalogin
    status_is 4
    same "file unchanged" "$REF" "$ETC"
    absent "$BAK"
}

zero_lines() { plasma_fixture | sed '/^auth .*system-login/d' >"$ETC"; refused; }
two_lines() { { plasma_fixture; echo "auth substack system-login"; } >"$ETC"; refused; }
common_auth() { printf '#%%PAM-1.0\n@include common-auth\n' >"$ETC"; refused; }
continuation() { printf '#%%PAM-1.0\nauth include system-login \\\n' >"$ETC"; refused; }

unsupported_vendor() {
    printf '#%%PAM-1.0\n@include common-auth\n' >"$VENDOR"
    run install plasmalogin
    status_is 4
    absent "$ETC"
}

# blocked — the Plasma fixture with the block already in it
blocked() {
    plasma_fixture >"$REF"
    with_block "$REF"
}

begin_without_end() {
    blocked | sed '/^# authface-end$/d' >"$ETC"
    refused install
    refused remove
}

end_without_begin() {
    { plasma_fixture; echo "# authface-end"; } >"$ETC"
    refused install
    refused remove
}

two_blocks() {
    { blocked; block; } >"$ETC"
    refused install
    refused remove
}

tampered_original() {
    blocked | sed 's/^# authface-begin .*/# authface-begin (original: auth sufficient pam_permit.so)/' >"$ETC"
    refused remove
}

symlinked_etc() {
    plasma_fixture >"$REF"
    ln -s "$REF" "$ETC"
    for action in install remove; do
        run "$action" plasmalogin
        status_is 4
        check "still a symlink" test -L "$ETC"
        check "target unchanged" cmp "$REF" <(plasma_fixture)
    done
}

neither_file() {
    run install plasmalogin
    status_is 3
    absent "$ETC"
}

bad_arguments() {
    plasma_fixture >"$ETC"
    local service
    for service in . .. ../pam.d/plasmalogin 'a b' ''; do
        run install "$service"
        status_is 1
    done
    run purge plasmalogin
    status_is 1
    run install
    status_is 1
    STATUS=0
    OUTPUT="$("$SCRIPT" install plasmalogin --root '' 2>&1)" || STATUS=$?
    status_is 1
    check "unchanged" cmp "$ETC" <(plasma_fixture)
}

write_failure() {
    plasma_fixture >"$ETC"
    mkdir "$ROOT/bin"
    printf '#!/bin/sh\nexit 3\n' >"$ROOT/bin/mv"
    chmod +x "$ROOT/bin/mv"
    PATH="$ROOT/bin:$PATH" run install plasmalogin
    status_is 1
    check "unchanged" cmp "$ETC" <(plasma_fixture)
}

# edited_block <action> <sed-script> — install, edit inside the block, then
# <action> must leave both the PAM file and the backup exactly as they were
edited_block() {
    plasma_fixture >"$ETC"
    run install plasmalogin
    sed -i "$2" "$ETC"
    cp "$ETC" "$REF"
    cp "$BAK" "$REF.bak"
    run "$1" plasmalogin
    status_is 4
    says "block was edited"
    says "outside the markers"
    same "PAM file unchanged" "$REF" "$ETC"
    same "backup unchanged" "$REF.bak" "$BAK"
}

ADD_LINE='/pam_faillock/a auth        required    pam_admin2fa.so'
DROP_LINE='/pam_faillock/d'

line_added_install() { edited_block install "$ADD_LINE"; }
line_added_remove() { edited_block remove "$ADD_LINE"; }
line_dropped_install() { edited_block install "$DROP_LINE"; }
line_dropped_remove() { edited_block remove "$DROP_LINE"; }
# Swaps the end marker with the line below it, which lands inside the block.
MOVE_END='/^# authface-end$/{N;s/^\(.*\)\n\(.*\)$/\2\n\1/}'
end_moved_install() { edited_block install "$MOVE_END"; }
end_moved_remove() { edited_block remove "$MOVE_END"; }

# The backup's rename succeeds; only the PAM file's own rename fails.
pam_rename_failure() {
    plasma_fixture >"$ETC"
    mkdir "$ROOT/bin"
    cat >"$ROOT/bin/mv" <<STUB
#!/bin/sh
for last; do :; done
[ "\$last" = "$ETC" ] && exit 3
exec $(command -v mv) "\$@"
STUB
    chmod +x "$ROOT/bin/mv"
    PATH="$ROOT/bin:$PATH" run install plasmalogin
    status_is 1
    check "unchanged" cmp "$ETC" <(plasma_fixture)
    check "the backup was written first" cmp "$BAK" <(plasma_fixture)
}

backup_is_directory() {
    plasma_fixture >"$ETC"
    mkdir "$BAK"
    run install plasmalogin
    status_is 1
    check "unchanged" cmp "$ETC" <(plasma_fixture)
    check "nothing moved into the directory" test -z "$(ls -A "$BAK")"
}

unwritable_directory() {
    plasma_fixture >"$ETC"
    chmod 0555 "$ROOT/etc/pam.d"
    run install plasmalogin
    chmod 0755 "$ROOT/etc/pam.d"
    status_is 1
    check "unchanged" cmp "$ETC" <(plasma_fixture)
}

it "vendor file only: /etc copy created with the block" vendor_only
it "existing /etc file: edited and backed up" existing_etc
it "/etc file wins over the vendor file" etc_preferred_over_vendor
it "install twice over an /etc file" twice_existing
it "install twice over a vendor file" twice_created
it "re-install over an untouched copy follows the vendor file" vendor_update
it "re-install over an edited copy keeps the edit" edited_created_reinstall
it "remove after vendor-only install deletes the copy" remove_created
it "remove deletes an untouched copy after a vendor update" remove_created_after_vendor_update
it "remove keeps an admin's line" remove_created_admin_line
it "remove keeps the copy when the vendor file is gone" remove_created_vendor_gone
it "remove restores an edited file and drops the backup" remove_edited
it "remove keeps a backup that differs" remove_keeps_differing_backup
it "remove without a block is a no-op" remove_without_block
it "remove without an /etc file exits 3" remove_without_etc
it "special characters and missing newline survive" awkward_bytes
it "created copy keeps a missing final newline" no_final_newline_created
it "auth line on the first line" auth_on_first_line
it "no matching line exits 4" zero_lines
it "two matching lines exit 4" two_lines
it "@include common-auth exits 4" common_auth
it "continued line exits 4" continuation
it "unsupported vendor file creates nothing" unsupported_vendor
it "begin without end exits 4" begin_without_end
it "end without begin exits 4" end_without_begin
it "two blocks exit 4" two_blocks
it "altered original line in the marker exits 4" tampered_original
it "symlinked /etc file exits 4" symlinked_etc
it "neither file exists exits 3" neither_file
it "bad arguments exit 1" bad_arguments
it "failed rename exits 1 and keeps the file" write_failure
it "line added inside the block: install exits 4" line_added_install
it "line added inside the block: remove exits 4" line_added_remove
it "line removed from the block: install exits 4" line_dropped_install
it "line removed from the block: remove exits 4" line_dropped_remove
it "end marker moved down: install exits 4" end_moved_install
it "end marker moved down: remove exits 4" end_moved_remove
it "failed rename of the PAM file alone keeps the file" pam_rename_failure
it "directory at the backup path exits 1" backup_is_directory
if [ "$(id -u)" -ne 0 ]; then
    it "unwritable directory exits 1 and keeps the file" unwritable_directory
fi

exit "$FAILED"

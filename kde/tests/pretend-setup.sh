#!/bin/bash
# Stands in for "pkexec face-setup". $1 is what it should do, $2 the word it got.
state() { echo "state $*"; }
picture() { printf 'picture %s\n' "$1"; head -c $(($1 * $1)) /dev/zero | tr '\0' '\100'; }
case "$1:$2" in
    outdated:status) echo "status outdated" ;;
    nonsense-status:status) echo "status <b>hello</b>" ;;
    no-status:status) exit 127 ;;
    *:status) echo "status registered" ;;
    whole:*)
        echo start
        picture 240
        state find - 0 0 00000000 0
        picture 240
        state circle keep-moving 0.5 -0.25 10000001 1
        sleep 0.2
        echo "end registered"
        ;;
    asks:*)
        echo start
        read -r one; read -r two
        echo "end $one+$two"
        ;;
    waits:*)
        # Like a program that runs as root, it cannot be stopped by a signal.
        trap '' TERM
        echo start
        cat >/dev/null
        echo gone >"$3"
        ;;
    saves:*)
        echo start
        echo saving
        read -r answer
        sleep 0.3
        [ "$answer" = save ] && echo "end registered"
        ;;
    dies-saving:*) echo start; echo saving; read -r answer ;;
    asking-password:*) exec sleep 20 ;;
    dismissed:*) exit 126 ;;
    refused:*) exit 127 ;;
    crash:*) echo start; kill -9 $$ ;;
    silent:*) echo start ;;
    garbage:*) echo start; echo "hello there"; cat >/dev/null ;;
    huge:*) echo start; echo "picture 1000000"; cat >/dev/null ;;
    endless:*) echo start; head -c 100000 /dev/zero | tr '\0' x; cat >/dev/null ;;
    bad-numbers:*) echo start; state circle - nan 99 11111111 1; cat >/dev/null ;;
esac

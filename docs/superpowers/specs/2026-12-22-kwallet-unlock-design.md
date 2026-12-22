# KDE face login, step 2: open KWallet after a face login

Status: approved 2026-12-22

## Intent

After a face login, saved passwords (Wi-Fi, browser, apps) should be available
without typing anything, as on Windows Hello. Today KWallet asks for its
password, because a face scan gives it none.

## Behaviour

| Situation | Result |
|---|---|
| Face login, password stored | Desktop opens, wallet opens with it |
| Face login, nothing stored | As today: KWallet asks |
| Stored password is outdated, or the TPM refuses | Face login still works; KWallet asks |
| Typed password | As today; the stored copy is not used |
| `sudo` by face | The stored copy is not used |

Storing is opt-in, with one command, and can be undone with another.

## Goals

- A problem with the stored password never blocks or noticeably delays a login.
- The password is never on disk unencrypted, in a log, or on a command line.
- No change to KWallet itself.

## Non-goals

- Wallets whose password differs from the login password.
- GNOME Keyring. It may work the same way, but is not installed here or tested.
- Noticing password changes. The user runs the store command again.

## Approaches

- **A. TPM-encrypted login password (chosen).** Works with the unmodified
  `pam_kwallet5`. The password can be recovered by root on this machine.
- **B. Wallet without a password.** No code, but anyone who can read the disk can
  read the wallet, and this disk is not encrypted.
- **C. Password at login, face only afterwards.** Safest, but no face login.

For the encryption itself, `systemd-creds` (part of systemd, already installed)
is used in place of our own TPM code.

## Security

- The key needs both this laptop's TPM and a secret file on its disk, and only
  works while the Secure Boot settings are unchanged (PCR 7). A copied or removed
  disk is not enough.
- **Root can recover the password**, and so can someone who steals the whole
  laptop and alters its system or starts another one on it, because the disk is
  not encrypted. Disk
  encryption would largely close that gap.
- Whoever passes the face match also gets the wallet. Where `sudo` accepts a face,
  which `deploy.sh` sets up, a match for an account that may use `sudo` also gives
  root, and with it the login password itself. There is no depth check, so this
  raises the cost of a fooled scan. `store` says so before asking.
- A change to Secure Boot settings, and some firmware updates, make the stored
  copy unusable. The user stores it again.

## Design

**Commands.** `sudo face-wallet store|remove|status [--user NAME]`, a bash script
(`wallet/face-wallet`). `--user` defaults to the user who called `sudo`. `store` asks
for the password without showing it, checks that it is the account's current one,
and pipes it to `systemd-creds encrypt` with the `host+tpm2` key and PCR 7. It
states the root, face scan and theft limits above before asking.

**Storage.** One root-only file (0600) per account beside the face templates in
`/var/lib/face-auth`, tied to the account by its credential name.

**PAM module.** Only after a face match, and only if the file exists, it runs
`systemd-creds decrypt`, reads the result through a pipe with a 3 second limit,
sets it as the PAM password, and clears its own copy. Later modules, including
`pam_kwallet5`, then see it as if typed. Any failure is logged without the
password and the login goes on.

**Installer.** Installs the command, and mentions it only when `pam_kwallet5` is
in the PAM file of a configured login manager and a TPM 2 is present.
`uninstall.sh` deletes stored passwords always, not only with `--purge`, and also
what an interrupted `store` left behind. If that fails, it says so and exits with
an error. `uninstall.sh --gui` leaves them alone.

## Testing

- Module, through real libpam: password reaches a later module after a match;
  nothing is set after no match, a typed password, a missing or damaged file, or
  a decryptor that fails or hangs.
- The password appears in no log, argument list or environment.
- On the laptop: store, face login, wallet opens; then remove, face login, wallet
  asks.

## Depends on

A confirmed face login on the real login screen (step 1).

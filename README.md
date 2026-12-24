# authFace — IR Camera Face Unlock for Linux

By [Peter Falkingham](https://peterfalkingham.com)

<p align="center">
  <img src="data/com.github.pfalkingham.face-auth-gtk.svg" width="128" height="128" alt="authFace logo">
</p>

**Windows Hello–style biometric login for Linux.** IR camera facial authentication via PAM — works on **immutable distros** (Bazzite, Bluefin, Fedora Silverblue, Fedora Kinoite, etc.) with zero system packages, daemons, or layering.

> [!NOTE]
> Includes improvements contributed via [SamVivan1/authFace](https://github.com/SamVivan1/authFace) — robust IR camera detection, distro-aware PAM configuration, and the GNOME Shell lock-screen scan indicator. See [Upstream Merges & Security Pass](#upstream-merges--security-pass).

- **Face unlock for sudo, lock screen (GNOME/Sway), and `gdm-password`**
- **`sudo` asks first** — a notification with Allow and Decline, before the camera starts. See [sudo, GDM and swaylock](#sudo-gdm-and-swaylock)
- **Face login for Plasma Login Manager and SDDM** on Arch-family systems — see [Login managers](#login-managers-plasma-login-manager-and-sddm)
- **Face unlock for the KDE lock screen** — see [KDE lock screen](#kde-lock-screen)
- **Optional: KWallet opens after a face login** — read the risks in [Opening KWallet after a face login](#opening-kwallet-after-a-face-login) first
- **~2 seconds** from camera poll to authenticated
- **Static musl binary** — no dependencies, no runtime
- **Nothing runs in the background** — only the KDE lock screen uses a systemd socket, which starts a scan on request
- **GUI settings panel** (optional GTK4 app) for camera selection and enrollment
- **Immutable-first** — everything fits in `/usr/local` and `~/.local`, no `/usr` modifications needed

## Upstream Merges & Security Pass

Improvements merged from [SamVivan1/authFace](https://github.com/SamVivan1/authFace):

| Change | Before | Now |
|--------|--------|-----|
| **Multi-IR-camera support** | Returned the *first* IR-named device in `/sys/class/video4linux` | Collects all IR candidates and uses the first that **actually opens** as a GREY capture device |
| **Distro-aware PAM** | Only Fedora (`pam_selinux_permit.so` insertion point) | Also handles Ubuntu/Debian `gdm-password` (`#%PAM-1.0`) |
| **PAM `quiet` flag** | no `quiet` | `pam_exec.so quiet` suppresses `pam_exec` chatter |
| **Detector model download** | Had to be placed in `models/` by hand | `deploy.sh` fetches it and verifies its SHA-256 |
| **Lock screen scan indicator** | None (silent scan) | `face-auth` writes a status file; a GNOME Shell extension renders scanning/ok/fail |

Followed by a security pass over the whole tree — see [CHANGELOG.md](CHANGELOG.md)
for the full list. The changes that affect how you use it:

- **Enrolment needs root** (`sudo face-enroll`, or one click in the GUI via
  `pkexec`). Face templates are authentication data; when the store was
  world-writable, any local user could enrol a face for an account that had not
  enrolled yet, then log in as it.
- **The login prompt trusts only `/etc/face-auth.toml`.** Your own config can
  make matching stricter, never looser. See [Configuration](#configuration).
- **`face-auth` requires `PAM_USER`** rather than falling back to `USER`,
  `LOGNAME` or `id -un`, and refuses remote (`PAM_RHOST`) sessions.

**Enrol again after upgrading:** `sudo face-enroll --user $USER`. Earlier
versions compared the whole picture, including the room behind you, so their
saved faces are no longer accepted. Until then, use your password.

## Features

- **Windows Hello–compatible IR camera support** — raw GREY format, no RGB camera needed
- **Automatic password fallback** — if face auth fails, times out, or no camera, you can still use your password
- **Static musl binary** (~20 MB, zero runtime dependencies) — copy to any Linux system
- **No daemon** — PAM starts `face-auth` through `pam_exec.so`, or through the bundled `pam_authface.so` for login managers. For the KDE lock screen, a systemd socket starts it for each scan. The optional KWallet unlock uses `systemd-creds`
- **Configurable** via `/etc/face-auth.toml`, `~/.config/face-auth.toml`, or environment variables
- **Built-in capture timeout** (5s default) — camera hang won't lock you out
- **GTK4 settings GUI** — select IR camera, adjust threshold, preview live feed, enroll, improve matching, and test face recognition
- **Page in KDE System Settings** (optional): register your face by moving your head in a circle, add another look, and test it
- **Works on immutable distros** — no `rpm-ostree layer`, no package installs, no `/usr` modification

## Quick Start

```bash
# 1. Install core authentication (PAM, models, binaries)
sudo ./deploy.sh

# 2. Enroll your face (templates are root-owned, so this needs sudo)
sudo face-enroll --user $USER

# 3. Test sudo
sudo true   # press Allow in the notification, and look at the camera

# 4. (Optional) Install the settings GUI
sudo ./deploy-gui.sh

#    or, on KDE Plasma, the page in System Settings
sudo ./deploy-kde.sh

# 5. Launch the GUI from app menu: "Face Authentication Settings"
#    or run: face-auth-gtk
```

## GUI — Face Authentication Settings

A native GTK4/libadwaita settings panel for configuring and testing face unlock:

| Feature | Description |
|---------|-------------|
| **Live IR preview** | Real-time camera feed with face-detection overlay |
| **Camera picker** | Dropdown to select between IR cameras (pre-filtered to openable devices) |
| **Threshold slider** | Adjust similarity threshold (0.1–0.95) — higher = stricter match |
| **Enroll** | Captures 5 frames and stores face embeddings (replaces existing) |
| **Improve Matching** | Captures 5 more frames and appends to existing embeddings |
| **Test** | Captures a single frame and compares against enrolled embeddings |
| **Automatic config save** | Camera and threshold changes persist to `~/.config/face-auth.toml` |

The GUI is optional and deployed separately (no GTK dependencies bundled with the core auth binary).

## Requirements

### Hardware

- **IR camera** exposing raw GREY format (Windows Hello compatible, e.g. Shinetech ASUS FHD webcam)
- **Linux kernel** with `uvcvideo` (standard on all distros)

> **Multiple IR cameras?** The fork's auto-detection finds *all* IR devices and picks the first one that opens. If you have more than one, set `device` explicitly in config to pin a specific one (see [Configuration](#configuration)).

### Software (target system — where you deploy)

- PAM with `pam_exec.so` (standard on all distros)
- For `sudo`: a desktop that shows notifications with buttons, and
  `/usr/bin/notify-send` (`libnotify`). Without them `sudo` asks for the password
- For Plasma Login Manager and SDDM: an Arch-family PAM layout, where the login
  manager's file includes `system-login`
- Only to open KWallet after a face login: a TPM 2 chip that is turned on,
  `systemd-creds` (part of systemd) and `pam_kwallet5` in the login manager's
  PAM file
- For the KDE lock screen: Plasma 6.8 or later, and systemd. In older versions a
  typed password could have to wait for a scan. Not supported where fingerprint
  software (`fprintd`) is installed or SELinux is on
- SELinux (Fedora/Bluefin/Silverblue) — deploy script installs policy automatically
- `policycoreutils` for SELinux policy compilation (installed by default on Fedora)
- For the GUI: GTK4 + libadwaita runtime libraries (system-installed, not bundled)

### Software (build system — where you compile)

You need a Rust toolchain. For the core auth (musl), add `x86_64-unknown-linux-musl` target.
For the login manager PAM module and the GUI (dynamic GTK), the host target is sufficient.
On Arch, `sudo pacman -S --needed rust rust-musl musl` installs everything the core needs.

## Building from Source

### Core auth (static musl — no runtime deps)

```bash
# Install Rust if needed
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Add musl target
rustup target add x86_64-unknown-linux-musl

# Clone and build
git clone https://github.com/pfalkingham/authFace.git
cd authFace
cargo build --release --target x86_64-unknown-linux-musl -p face-auth -p face-enroll

# PAM module for Plasma Login Manager and SDDM (host target, not musl)
cargo build --release -p pam-authface

# Deploy
sudo ./deploy.sh
```

### GUI (dynamic GTK — needs GTK4 + libadwaita devel packages)

```bash
# Install GTK development libraries
sudo pacman -S --needed gtk4 libadwaita        # Arch / CachyOS
sudo dnf install gtk4-devel libadwaita-devel   # Fedora
sudo apt install libgtk-4-dev libadwaita-1-dev # Debian / Ubuntu

# Build
cargo build --release -p face-auth-gtk

# Deploy
sudo ./deploy-gui.sh
```

### Without installing a toolchain (container build)

If `deploy.sh` finds no toolchain it prints this command for you to run. It
does not run it for you: `deploy.sh` runs under `sudo`, and rootless podman
driven through `sudo -u` often fails on a missing `XDG_RUNTIME_DIR`.

```bash
podman run --rm -v "$PWD":/src:Z -w /src docker.io/library/rust:alpine \
  sh -c 'apk add --no-cache musl-dev && \
         cargo build --release --target x86_64-unknown-linux-musl \
           -p face-auth -p face-enroll && \
         touch target/x86_64-unknown-linux-musl/release/face-auth \
               target/x86_64-unknown-linux-musl/release/face-enroll'
sudo ./deploy.sh
```

`touch` marks the binaries as current when cargo had nothing to rebuild;
`deploy.sh` refuses binaries older than the sources.

`rust:alpine` targets musl natively, so the result is the same static binary.
This does not build the PAM module for login managers, which must be built
against the host's glibc. Without it `deploy.sh` prints a warning, skips the
login managers and installs the rest.
Run the container as your own user (not under `sudo`) so the files in `target/`
stay yours. This does not work for the GTK GUI, which links against the host's
GTK4 and must be built on the host.

### On immutable distros via distrobox

```bash
# Create a Fedora development container
distrobox create --image registry.fedoraproject.org/fedora:latest --name authface-dev
distrobox enter authface-dev

# Inside the container, install build deps (once).
# Note: Fedora does not package a musl std for Rust, so the musl build needs
# rustup rather than the distro `rust` package.
sudo dnf install -y gcc musl-gcc gtk4-devel libadwaita-devel
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y \
  --target x86_64-unknown-linux-musl
source "$HOME/.cargo/env"

# Build
cd ~/Projects/authFace
cargo build --release --target x86_64-unknown-linux-musl -p face-auth -p face-enroll
cargo build --release -p face-auth-gtk

# Exit container, then deploy on host
exit
sudo ./deploy.sh
sudo ./deploy-gui.sh
```

The GUI binary links against GTK4 dynamically, so build it in an environment
whose GTK version matches the host's — a distrobox sharing the host is fine, an
unrelated container image may not be.

> **`sudo ./deploy.sh` and `cargo`:** if you installed Rust with rustup, `cargo`
> lives in `~/.cargo/bin`, which is not on root's `PATH`. The script looks there
> for the invoking user and runs the build as that user rather than as root, so
> `sudo ./deploy.sh` works and does not leave root-owned files in `target/`.

## Deployment

### Core (PAM authentication)

```bash
sudo ./deploy.sh
```

| Step | What | Details |
|------|------|---------|
| Build | Uses the build in `target/` if it is newer than the sources, otherwise runs `cargo` | Stops if the binaries are missing or outdated and there is no `cargo`. Set `FACE_AUTH_FORCE_BUILD=1` to always rebuild |
| Binaries | Installs to `/usr/local/bin` | `face-auth`, `face-enroll` and `face-wallet` |
| Detection model | Installs `det_500m.onnx` if missing | From the same InsightFace package as the recognition model |
| Recog. model | Downloads from InsightFace | `w600k_mbf.onnx` (~13 MB) to `/usr/local/share/face-auth/` |
| Config | Installs default config | `/etc/face-auth.toml` |
| PAM | Patches PAM service files | Adds `sufficient` `pam_exec.so quiet` to `sudo`, `gdm-password`, `swaylock` |
| sudo | Makes it ask every time | `/etc/sudoers.d/face-auth-timeout`, checked with `visudo` first. Your own version of the file is kept |
| Login managers | Installs the PAM module and its PAM block | `/usr/local/lib/security/pam_authface.so`; `plasmalogin` and `sddm`, whichever is installed |
| KDE lock screen | Installs a systemd socket, then the PAM file | `face-auth.socket` and `face-auth@.service` in `/etc/systemd/system`; `/etc/pam.d/kde-fingerprint`. Skipped where it is not supported or fingerprint software is installed |
| SELinux | Compiles and loads policy | Allows `xdm_t` to mmap camera for lock-screen auth |
| Storage | Creates embeddings directory | `/var/lib/face-auth/<user>/`, root-owned, directories `0700`, files `0600`. Existing templates and stored passwords are kept |

GDM lock-screen patching is **distro-aware**:
- **Fedora/Bluefin/Silverblue** — inserts after `pam_selinux_permit.so`
- **Ubuntu/Debian** — inserts after `#%PAM-1.0`

Each of these PAM files is backed up with a `.face-auth.bak` suffix. For login
managers, see [below](#login-managers-plasma-login-manager-and-sddm). KDE's own
lock screen file, `kde`, is not changed.

### GUI (optional settings panel)

```bash
sudo ./deploy-gui.sh
```

Automatically detects whether `/usr` is writable:
- **Mutable systems**: installs to `/usr/local/bin`, `/usr/share/applications/`, `/usr/share/icons/`
- **Immutable systems**: installs to `~/.local/bin`, `~/.local/share/applications/`, `~/.local/share/icons/`

Launch from the application menu: **Face Authentication Settings**, or run `face-auth-gtk`.

### KDE System Settings page (optional)

```bash
sudo ./deploy-kde.sh
```

Run `deploy.sh` first. The page is built on this computer, so it needs a compiler,
CMake and the development files of Qt 6.10 or later and KDE; the script names the
packages if the build fails. `/usr` must be writable. Open **System Settings >
Security & Privacy > Face Unlock**.

Face unlock does not need the page. Run both scripts after updating authFace: the page
has its own copy of the recogniser. After a large update of Plasma the page may be
missing: run the script again.

### Uninstall

```bash
# Remove everything (core + GUI + models + config)
sudo ./uninstall.sh

# Remove only the optional GUI
sudo ./uninstall.sh --gui

# Remove only the KDE System Settings page
sudo ./uninstall.sh --kde

# Remove everything including face embeddings
sudo ./uninstall.sh --purge
```

Restores PAM backups and sudo's memory of a success, removes binaries, models, config, SELinux policy, desktop entries, and icons.

Login passwords stored with `face-wallet` are always deleted, for all users, with
or without `--purge`. If that fails, the script lists the files that are left and
exits with an error. `--gui` leaves them alone.

Face unlock for the KDE lock screen goes next: the PAM file first, then the
systemd units. If that fails, the rest is still uninstalled and the script exits
with an error. KDE's own fingerprint method applies again. An
`/etc/pam.d/kde-fingerprint` that authFace did not create stays.

Then the login manager blocks are removed. If one cannot be removed, or another
file in `/etc/pam.d` still refers to `pam_authface.so`, the module is kept, the
rest is uninstalled, and the script says what to do and exits with an error.

## Configuration

The authentication path and the unprivileged tools trust different things.

**During PAM authentication** (`face-auth`, i.e. sudo / lock screen / login):

| Source | Effect |
|--------|--------|
| `/etc/face-auth.toml` (root-owned) | Authoritative for everything |
| `~/.config/face-auth.toml` | May only make authentication **stricter** — see below |
| `FACE_AUTH_*` environment | **Ignored entirely** |

**For `face-enroll` and the settings GUI**, the usual layering applies:
environment variables, then `~/.config/face-auth.toml`, then `/etc/face-auth.toml`.

### What a user may override at the login prompt

A user's own config is read (resolved via `getent passwd`, so it is *their* home
and not whoever happened to invoke the PAM stack), but it is applied as a
narrowing overlay:

| Key | At the login prompt |
|-----|--------------------|
| `threshold`, `detector_threshold` | Honoured only if **>= the system value**. A lower number is ignored. |
| `device` | Honoured only if the path is a real, built-in IR capture device on this machine (IR-looking sysfs name, opens as GREY). |
| `scan_duration_ms`, `scan_interval_ms`, `capture_timeout_ms` | Honoured within built-in bounds. Login managers and the KDE lock screen need `scan_duration_ms` of 10000 or less, and the lock screen at least 2000. |
| `model_path`, `detector_model_path`, `embeddings_dir`, `allow_external_camera`, `liveness` | **Ignored** — system policy only. |

This is what stops code running as you — which does not know your password —
from writing a permissive `~/.config/face-auth.toml` and turning your next
`sudo` into a root shell. To *loosen* matching, edit `/etc/face-auth.toml` as
root; the GUI's slider starts at the system value for the same reason.

Example `/etc/face-auth.toml`:
```toml
device = "/dev/video2"   # usually best left unset; see below
threshold = 0.6
model_path = "/usr/local/share/face-auth/w600k_mbf.onnx"
embeddings_dir = "/var/lib/face-auth"
capture_timeout_ms = 5000
```

Environment variable names follow the field names, so the capture timeout is
`FACE_AUTH_CAPTURE_TIMEOUT_MS` (not `FACE_AUTH_CAPTURE_TIMEOUT`).

> **Leave `device` unset unless you must pin it.** UVC cameras normally expose
> a metadata node right beside the capture node under the same name — on the
> reference ASUS FHD webcam, `/dev/video2` captures and `/dev/video3` does not.
> Auto-detection opens each IR-named candidate and takes the first that is
> really a GREY capture device, which gets this right; a hand-written path
> often does not.

The GUI writes camera and threshold changes to `~/.config/face-auth.toml`.

## Enrollment

Face templates live in a root-owned directory (`/var/lib/face-auth`, mode
`0700`), so enrolment is a privileged operation:

```bash
# Replace existing embeddings with a new capture
sudo face-enroll --user $USER

# Append new embeddings to improve recognition across lighting/angles
sudo face-enroll --improve --user $USER
```

Look at the camera, at the distance you normally use. If you wear glasses only
sometimes, enrol without them, put them on, and run the second command.

CLI options: `--frames`, `--interval`, `--device`, `--threshold`, `--model`,
`--embeddings-dir`, `--improve`, `-v`.

### In KDE System Settings

**Register your face** opens a window with a ring around the camera picture. Look
straight at the camera, then move your head slowly in a circle until the ring is
green. Once five of the eight directions are done you can also press **Finish**.
**I cannot move my head** takes only straight pictures.

- It saves up to 19 pictures, where `face-enroll` takes 5. In a short test with one person,
  more pictures gave higher scores. Turning the head did not add to that.
- The face you had stays until the new one is complete. Cancelling, closing the
  window, locking the screen, an error, or more than 90 seconds change nothing.
- **Add another look** first checks that you match the registered face. Every added
  look also makes it a little easier for someone else to match.
- Registering, adding and testing ask for an administrator's password each time. The
  page itself runs as you and only shows what `/usr/local/libexec/face-setup` reports.
  That program runs as root, registers only the user who started it, uses only the
  built-in camera unless `allow_external_camera` is set, and writes no picture to disk.
- It refuses to register if the PAM service of the password prompt, `polkit-1`, names
  authFace or Howdy. Otherwise whoever passes for you could register themselves. It
  cannot recognise other face programs, so do not add one there.
- The system log says who registered, added or tested, and how it ended, without
  pictures: `sudo journalctl -t face-setup`.

### In the GTK app

The GUI's **Enroll Face**, **Improve Matching** and **Test Authentication**
buttons run the same helpers through `pkexec`, so you get a graphical
authentication prompt instead of a terminal. polkit's default for
`org.freedesktop.policykit.exec` is `auth_admin_keep`, so consecutive actions
within a few minutes will not re-prompt.

Why this is not user-writable: whatever can write a face template decides whose
face unlocks that account. If your own login could rewrite it, then so could
anything running as you, and a stolen browser session would become a root
shell at the next `sudo`.

## PAM Integration

### sudo, GDM and swaylock

The deploy script adds a `sufficient` `pam_exec.so quiet` line to:

| Service | File | Insertion point |
|---------|------|----------------|
| `sudo` | `/etc/pam.d/sudo` | After `#%PAM-1.0` |
| `gdm-password` | `/etc/pam.d/gdm-password` | After `pam_selinux_permit.so` (Fedora) / after `#%PAM-1.0` (Ubuntu/Debian) |
| `swaylock` | `/etc/pam.d/swaylock` | After `#%PAM-1.0` |

`sufficient` means: if face-auth exits 0, the user is authenticated immediately.
If it fails (no match, no camera, timeout), PAM falls through to password prompt.

`quiet` suppresses PAM chatter on the lock screen so the unlock UI stays clean.

No `timeout`, `setenv`, or `env_pass` flags are needed — face-auth reads the camera
(not stdin) and takes the account from `PAM_USER`, which `pam_exec` sets. Without
`PAM_USER` it exits with an error instead of guessing.

**`sudo` asks before it scans.** A scan is quick and silent, so a program that runs
`sudo` could get root while you sit at the computer and notice nothing. A
notification therefore shows the command and which program it came from:

```
Allow sudo?
sudo pacman -Syu
from: konsole › fish
             [ Allow ]  [ Decline ]
```

The camera starts only after **Allow**. `sudo` asks for the password, without a scan,
if you decline, close the notification or do not answer within 20 seconds, and also
if it cannot be shown. It needs a desktop session and `/usr/bin/notify-send`
(`libnotify`). If you use a text console while your desktop is open too, the question
appears on the desktop. Ctrl+C in the terminal takes the question back. After a mistyped
password `sudo` starts over, and asks again.

This is for requests that you did not notice. **It does not stop malware that already
runs in your account**, which could press the button itself. The program names are
only a hint, because programs choose their own.

**`sudo` asks every time.** Normally it remembers a success for about 5 minutes in
the same terminal, and a program there could use it unnoticed. `deploy.sh` turns that
off with `/etc/sudoers.d/face-auth-timeout`, for passwords too. To have it remember
again, for example for 5 minutes:

```bash
echo 'Defaults timestamp_timeout=5' | sudo install -m 0440 /dev/stdin /etc/sudoers.d/face-auth-timeout
sudo visudo -c   # must report no errors
```

Without that memory, `sudo -n` always fails for an account that needs a password.
Scripts that run `sudo -v` once and rely on it later, such as some AUR helpers, ask
again at each `sudo` or stop.

Other `timestamp_timeout` settings, such as one for your account, can still override
this file. To check, run `sudo true` twice in the same terminal: it should ask twice.

`deploy.sh` and `uninstall.sh` leave the file alone once you have changed it.
Otherwise the uninstaller removes it.

### Login managers (Plasma Login Manager and SDDM)

`deploy.sh` configures `plasmalogin` and `sddm` if they are installed. They use a
small PAM module, `pam_authface.so`, which runs `face-auth` only when no password
was typed. **At the login screen, leave the password empty and press Enter.**

| At the login screen | Result |
|---|---|
| Password typed | Checked immediately, with no face scan |
| Empty password, face matches | Logged in |
| Empty password, no match | Rejected. Try again or type the password. Not counted as a failed attempt |
| Empty password, camera covered or no face in view | Same as no match |
| Empty password, camera broken or no face enrolled | Rejected. Type the password. Not counted as a failed attempt, except as described below |

- **Not yet tested on a real login screen.** The scripts and the module are
  covered by automated tests only. For the first login, keep a root shell open
  on another TTY.
- **KWallet asks for its password** after a face login, because there is no typed
  password to open it with. You can change that: see
  [Opening KWallet after a face login](#opening-kwallet-after-a-face-login).
- **Arch-family PAM layouts only.** The file must have exactly one
  `auth include system-login` (or `substack`) line. Anything else is left
  unchanged, with a warning.
- **This covers the login screen only.** The KDE lock screen works differently:
  see [KDE lock screen](#kde-lock-screen).
- The account lock (`pam_faillock`), valid shell and `nologin` checks still run
  before the face scan.
- **When a scan gives no result** (broken camera, no enrolled face, timeout), the
  module looks up whether the account has a password. If it has none, or its
  entry in `/etc/shadow` is missing or cannot be read, the empty password goes to
  the password check. `pam_faillock` then counts it if it is refused, and by
  default three failures lock the account for 10 minutes.
- **A face match does not clear earlier failures.** Wrong passwords already
  counted by `pam_faillock` stay counted until a password login succeeds or they
  expire.
- **Keep `scan_duration_ms` at 10000 or less.** The module stops `face-auth` after
  15 seconds, so a longer scan can end without a result.
- **Avoid enrolling root.** Root can log in by face only if someone enrols a face
  for it, which would make a face match enough for full control of the system.
- Each scan writes one line to the system log: match, no match, or no result and
  why.

**Do not edit the lines between `# authface-begin` and `# authface-end`.** An
edited block is refused by both the installer and the uninstaller, so that your
changes are not thrown away. Put your own lines outside the markers.

If the login manager only has a packaged file in `/usr/lib/pam.d`, the installer
creates a copy in `/etc/pam.d`, which overrides it. Re-run `sudo ./deploy.sh`
after login manager updates to pick up changes to the packaged file.

#### Opening KWallet after a face login

This is optional and off until you set it up. authFace can store your login
password, encrypted with this computer's TPM. After a face login it gives that
password to KWallet, as if you had typed it.

**Know the risks before you turn it on:**

- **Anyone with root access on this computer can recover your login password.**
- **Without disk encryption, someone who steals the whole computer probably can
  too**, by changing the system on its disk or by starting another system on the
  computer. The disk alone, or a copy of it, is not enough.
- **Whoever fools the face scan gets your wallet, and usually your login password
  too.** At the login screen, a face match opens the wallet, with every password
  in it. Where `sudo` accepts a face, which `deploy.sh` sets up, a face match for
  an account that may use `sudo` also gives root access, and root can decrypt the
  stored login password. The scan has no depth check, so a good print or a mask
  may fool it.

**What you need:**

- Face login set up for Plasma Login Manager or SDDM.
- A TPM 2 chip that is turned on. `systemd-analyze has-tpm2` says `yes`.
- A wallet password that is the same as your login password. If it is different,
  KWallet keeps asking. You can change it in KWalletManager.

**Set it up:**

```bash
sudo face-enroll --user $USER   # only if no face is enrolled yet
sudo face-wallet store          # asks for your login password
```

| Command | What it does |
|---|---|
| `sudo face-wallet store` | Checks your login password and stores it. Replaces an earlier one |
| `sudo face-wallet status` | Says whether a password is stored and can be opened |
| `sudo face-wallet remove` | Deletes the stored password. KWallet asks again |

The commands work on the account that ran `sudo`. For another account, add
`--user NAME`.

**When to run `sudo face-wallet store` again:**

- **After you change your login password.** Give the wallet the same new password
  too. `status` does not notice this: it only checks that the stored password can
  be opened, not that it is still the right one.
- **After you change Secure Boot settings, and after some firmware updates.** The
  TPM then refuses to open the stored password, and `status` says that it cannot
  be opened.

The stored password is used only after a face match at the login screen, never
when you type a password and never to answer a `sudo` prompt. If it cannot be
used, the login still works, at most 3 seconds later, and KWallet asks for its
password. The reason is in the system log:

```bash
sudo journalctl -b | grep "stored password for user"
# stored password for user <user> not used: <reason>
```

An outdated password leaves no such line, because only KWallet notices it.

Not yet tested with a real TPM on a real login screen. The automated tests use a
stand-in for the TPM.

#### Recovery

If the login screen does not let you in, switch to a TTY (for example
Ctrl+Alt+F3), log in with your password, and run this from the repository:

```bash
sudo pam/login-manager.sh remove plasmalogin   # or: sddm
```

This restores the login manager's original PAM setup and leaves the rest of
authFace installed.

If the command says the authFace block was edited, it changes nothing. Remove the
block by hand:

1. Open the file as root, for example `sudo nano /etc/pam.d/plasmalogin`.
2. Find the line `# authface-begin (original: ...)`. The text after `original: `,
   without the closing parenthesis, is the line authFace replaced, normally
   `auth        include     system-login`.
3. Move any lines of your own out of the block.
4. Delete everything from `# authface-begin` to `# authface-end`, including both
   markers, and put the original line in its place.
5. Check that `grep authface /etc/pam.d/plasmalogin` shows at most a
   `# authface-created` comment, which is harmless. Then log in with your password
   to test it, before you log out of the TTY.

Removing face login, with the command or by hand, does not delete a stored login
password. If you stored one, delete it too:

```bash
sudo face-wallet remove
```

### KDE lock screen

`deploy.sh` sets this up if the KDE lock screen supports it and no fingerprint
software is installed. Wake the screen and look at the camera. You do not have to
press Enter.

**The lock screen will talk about your fingerprint.** The face scan takes the place
of KDE's fingerprint method, because that is the only one KDE runs beside the
password box. Under the box KDE shows "(or scan your fingerprint on the reader)".
Ignore the wording: it is your face that is scanned.

| On the lock screen | Result |
|---|---|
| Key press or mouse movement shows the password box | A scan starts by itself |
| Face matches | The screen unlocks |
| No match | KDE starts another scan while the password box is showing |
| 5 scans in a row saw a face that did not match | Password only, until 10 minutes after the last of them |
| Password typed at any time | Works as before; a running scan does not delay it |
| Password box fades out, or the screen is unlocked by password | The scan stops and the camera and its infrared light go off |
| No enrolled face, no camera, or an authFace error | Password only, no error on the lock screen, reason in the journal |
| Account locked after too many wrong passwords | The face is refused too, as KDE does for fingerprints |

A failed scan never counts as a wrong password.

After a lockout, or if the `face-auth` program is missing, KDE stops trying your face
until the next time the screen locks. Your password still works, once a lockout is
over.

**Do not press Enter to start a scan.** It starts by itself; move the mouse or press
Shift. On the lock screen, unlike the login screen, KDE counts Enter on an empty box
as a wrong password. By default, three of those within 15 minutes lock the account for
10 minutes, for your face too.

**Tested on one laptop so far:** Plasma 6.8.4 on CachyOS, in the lock screen's own test
mode (`kscreenlocker_greet --testing`). A face match closed it, and a covered camera
did not. Not checked there: a real lock, a typed password during a scan, waking from
sleep and switching users.

**Know the risks:**

- **The screen can unlock again right after you lock it.** If you are still in
  front of the camera, moving the mouse is enough. Lock it as you leave.
- **Someone who fools the camera gets in**, as with `sudo` and login. The
  [head turn check](#head-turn-check) makes that harder, but is off by default. See
  [Known limitations](#known-limitations).

**A fingerprint reader cannot unlock the screen at the same time.** If fingerprint
software (`fprintd`) is installed, `deploy.sh` does not set up face unlock here, and
says so. If you add a reader and its software later, face unlock keeps the place and
the reader does not work on the lock screen. Running `sudo ./deploy.sh` then prints a
warning and changes nothing there. Choose one:

- **Fingerprint:** turn face unlock off, as described next.
- **Face:** uninstall the fingerprint software. Until you do, `deploy.sh` cannot
  update the PAM file and the systemd units, but unlocking with your face goes on
  working.

**To turn it off**, delete the PAM file. This works at once:

```bash
sudo rm /etc/pam.d/kde-fingerprint
```

KDE's own file in `/usr/lib/pam.d` then applies again. Running `sudo ./deploy.sh`
turns face unlock on again, unless fingerprint software is installed. To remove the
systemd units too, run `sudo pam/lock-screen.sh remove` from the repository.

**If it does not work**, look at the log of the scans, and check that the socket
is active:

```bash
sudo journalctl -b -u 'face-auth@*'
systemctl status face-auth.socket
```

**How it works.** The lock screen runs as you, but only root can read face data.
So `/etc/pam.d/kde-fingerprint` runs `face-auth --ask`, which connects to
`/run/face-auth.sock`. For each connection systemd starts `face-auth --serve` as
root, in a sandbox, and it exits after one scan. It takes the account from the
kernel, not from the request, and refuses any user who does not own the active
session at this computer.

- **That check is by user, not by connection.** While you are logged in at the
  computer, your own account over SSH can start a scan and learn whether your face
  matched. It cannot unlock anything that way.
- **Keep `scan_duration_ms` between 2000 and 10000.** With shorter scans KDE stops
  trying your face after a few misses, until the next lock. systemd ends each scan
  after 15 seconds, so a longer one can be cut off without a result.
- KDE also has a method called Face. authFace does not use it: it is off by default,
  and it replaces the password box instead of running beside it.
- If `/etc/pam.d/kde-fingerprint` already exists and authFace did not create it,
  `deploy.sh` leaves it alone and prints a warning. KDE's own file in
  `/usr/lib/pam.d` is normal and is never changed.
- Do not edit `/etc/pam.d/kde-fingerprint`: `deploy.sh` replaces it. If you want your own
  version, delete the `# authface-created` line, and authFace leaves the file alone.
  The uninstaller leaves it too, although it still calls the deleted `face-auth`:
  delete the file yourself after uninstalling.

## Lock Screen Scan Indicator (GNOME Shell extension)

By default the scan is silent: `face-auth` runs headless inside PAM, so the only
feedback is the camera LED. A companion GNOME Shell extension shows live status
**on the lock screen** while the face is being scanned:

| Status | Indicator |
|--------|-----------|
| Scanning | Pulsing pill with camera icon + "Scanning face…" |
| Success | Green check — "Face recognised" (briefly) |
| Failure | Red error — "Face not recognised — use your password" |

### How it works

1. `face-auth` (the PAM binary) writes a status file to the authenticated user's
   runtime directory while it runs: `/run/user/<uid>/face-auth-status` containing
   `scanning`, then `ok` or `fail`.
2. The extension watches that file with a `Gio.FileMonitor` while the unlock
   UI is on screen, and renders the indicator above it.

   The file is written with `O_NOFOLLOW` because `face-auth` runs as root and
   the runtime directory belongs to the user — otherwise a symlink there would
   aim a root write at any file on the system.

No daemon, no D-Bus server — just a small status file, keeping the zero-footprint
design of the core.

### Install

```bash
# Requires GNOME Shell 45+ (Fedora 39+, Bazzite, Bluefin, Silverblue, Kinoite)
extensions/authface-scan-indicator/install-extension.sh
# Then: Alt+F2 → r (X11) or log out/in (Wayland)
```

Everything lives in `~/.local/share/gnome-shell/extensions/` — immutable-friendly.

> **Note:** this shows on the **session lock screen** (Super+L / auto-lock), not
> on the GDM login/greeter screen. The greeter runs in a separate locked-down
> shell as the `gdm` user and does not expose hooks for third-party indicators.

## How It Works

```
PAM (sudo / gdm-password / swaylock via pam_exec.so,
     plasmalogin / sddm via pam_authface.so when no password was typed,
     KDE lock screen via face-auth --ask and a systemd socket)
  │
  ▼
face-auth (static binary)
  ├─ Resolve PAM_USER via getent (refuses to guess from USER/LOGNAME)
  ├─ Refuse if PAM_RHOST names a remote host
  ├─ Load /etc/face-auth.toml + strictly-narrowing user overlay
  ├─ For sudo: ask with a notification, and stop unless Allow is pressed
  ├─ V4L2 capture from IR camera (640×400 GREY, auto-detected /dev/videoN)
  │   └─ poll() with 5s timeout — exits cleanly if camera hangs
  ├─ Find the largest face, its eyes, nose and mouth (SCRFD)
  ├─ Straighten the face and crop everything else away (112×112)
  ├─ Normalize to [-1, 1]
  ├─ tract-onnx inference (MobileFaceNet, 512-d embedding)
  ├─ Cosine similarity vs stored embeddings (default threshold 0.6)
  └─ Exit 0 (match), 1 (no match) or 2 (setup error or declined)
```

| Exit code | Meaning | `pam_exec.so` services | Login managers |
|---|---|---|---|
| 0 | Match | Authenticated | Authenticated |
| 1 | The scan finished without a match | Password prompt | Rejected, try again |
| 2 | Setup error (camera, model, config, no enrolled face), a pause after 5 failed scans, a declined remote session, or a `sudo` question that was not allowed | Password prompt | Rejected, or the password check if the account is not known to have a password |

## Model

Uses two models from InsightFace's `buffalo_sc` package:

- **`w600k_mbf.onnx`** (MobileFaceNet @ WebFace600K, ~13 MB, 512-d output) compares faces.
- **`det_500m.onnx`** (SCRFD, ~2.5 MB) finds a face and five points on it.

Neither is bundled in this repository. `deploy.sh` downloads the package from
InsightFace's GitHub releases and verifies the SHA-256 checksum of each model.

**The models are not MIT-licensed.** InsightFace's code is, but
[its README](https://github.com/deepinsight/insightface#license) says that its trained
models are "available for non-commercial research purposes only".

## SELinux

On Fedora/Bluefin/Silverblue with SELinux enforcing, the GNOME lock screen runs in the
`xdm_t` domain. This domain cannot `mmap` video devices by default. The deploy script
installs a minimal policy module:

```
allow xdm_t v4l_device_t:chr_file map;
```

To remove: `sudo semodule -r face_auth`

If the deploy script reported missing SELinux tools:
```bash
sudo dnf install -y policycoreutils
sudo checkmodule -M -m -o face_auth.mod selinux/face-auth.te
sudo semodule_package -o face_auth.pp -m face_auth.mod
sudo semodule -i face_auth.pp
```

## Troubleshooting

```bash
# List available IR cameras
ls /sys/class/video4linux/*/name

# Grant video group access (log out/in after)
sudo usermod -aG video $USER

# Debug output from a scan. `RUST_LOG=... sudo` does not work: sudo does not pass it on
sudo env RUST_LOG=face_auth_core=debug,face_auth=debug face-auth --verify $USER

# Check PAM logs
journalctl | grep -i "pam_exec\|face-auth\|authface"

# KDE lock screen: why a scan gave no result
sudo journalctl -b -u 'face-auth@*'

# SELinux denials
journalctl -k | grep face-auth | grep denied

# Test a stored face directly (skips PAM; needs root to read templates)
sudo face-auth --verify $USER
echo $?   # 0 = match, 1 = no match, 2 = error

# KWallet still asks after a face login: is a password stored, and was it used?
sudo face-wallet status
sudo journalctl -b | grep "stored password for user"

# Raise the capture timeout (note the _MS suffix)
FACE_AUTH_CAPTURE_TIMEOUT_MS=10000 sudo face-auth --verify $USER

# GUI not launching from app menu?
face-auth-gtk    # run from terminal to see errors
```

### `sudo` seems to hang

It is waiting for an answer to its notification, and shows nothing in the terminal
meanwhile. Press Ctrl+C there to get the password prompt, or wait 20 seconds.

### "PAM_USER is not set"

`face-auth` no longer guesses the account from `USER`/`LOGNAME`. If you are
invoking it by hand, use `--verify` rather than setting `PAM_USER` yourself.

### "reports pixel format ... requires raw 8-bit GREY"

The selected device is not an IR sensor — it is an ordinary RGB webcam, or the
metadata node that sits next to the real capture node. Let auto-detection pick
one, or check `v4l2-ctl --device /dev/videoN --list-formats`.

### Preview flickers, or "no face detected" every time

Most Windows Hello IR modules **strobe their illuminator**, emitting a lit frame
and a near-black one alternately. Check what yours does:

```bash
cargo run --example frame-stats
```

On the reference ASUS sensor the lit frames mean 71–237 (of 255) and the unlit
ones 2–5, strictly alternating at 15 fps. authFace captures frames in pairs and
keeps the brighter, so this is handled — but if `frame-stats` shows *every*
frame dark, the illuminator is not firing.

Some cameras keep the illuminator off until the host asks for it, as Windows
does for every face login. authFace makes the same request (Microsoft's UVC face
authentication control) while it captures, and restores the setting afterwards.
If your camera needed this and you enrolled before it was added, enrol again:
those templates were made from daylight alone. A camera without that control, or
without its alternating illumination mode, is used as it is.

A dark frame is worse than useless: histogram equalisation stretches its narrow
range across the full scale and turns sensor noise into a high-contrast grey
field, which is what a flickering preview is showing you.

### "is not a built-in camera"

authFace uses only a camera on a USB port that the computer's firmware marks as
built in. Otherwise somebody could plug in a device that sends saved pictures of
you. If you use an external Windows Hello camera, or your firmware does not
describe its ports, allow it as root in `/etc/face-auth.toml`:

```toml
allow_external_camera = true
```

With this setting, anyone who can plug something in can try a fake camera.

If the message mentions a `device` setting, your built-in camera may only have got a
new number. Remove `device` from `/etc/face-auth.toml` and it is found by itself.
`detect-camera`, below, shows what the firmware says.

### "face unlock is paused after 5 failed scans"

After 5 scans in a row that saw a face but no match, faces are refused and the camera
stays off until 10 minutes after the last failure. Your password works throughout.
The lock screen, login managers and `sudo` share one count per account. A scan that
sees no face does not count, but one that is cancelled after a wrong face does. A
match or a restart clears the count, a password does not. With the
[head turn check](#head-turn-check) on, only a match with a turned head clears it. To clear it by hand:

```bash
sudo rm /run/face-auth/<user>.failures
```

`face-auth --verify` is neither limited nor counted.

### Head turn check

A nose shifts relative to the eyes and mouth when a head turns, but hardly on a flat
photo. authFace can ask for that turn, so that a flat infrared photo of you is not
enough. Set `liveness` in `/etc/face-auth.toml`:

| Value | Effect |
|---|---|
| `"off"` (default) | A matching face is enough |
| `"log"` | The same, and the journal says whether `"on"` would have let you in |
| `"on"` | Your face has to match and your head has to turn |

**It makes photos harder to use, not impossible.** These can still pass:

- one photo that is bent and tilted, or held very close
- several photos from slightly different sides, switched quickly
- a 3D mask

By calculation, a flat photo 30 cm away or further reaches at most half the pass mark
when it is tilted up to 45 degrees. No real infrared print has been tried.

**Try it with `"log"` first.** The KDE lock screen unlocks as usual, and the camera and
its infrared light stay on for up to 5 seconds more, or until the movement is enough. If
you lock the screen again or run `sudo` within that time, the measurement stops and hands
over the camera. The settings app and `face-enroll` do not ask for it: they find the
camera in use until the time is over. `sudo` and login managers are not measured. Turn
your head slowly and only a little while unlocking, for some days. To see the results:

```bash
sudo journalctl -u 'face-auth@*' | grep "movement check"
```

They are numbers only; no picture is kept. INCOMPLETE means that the measurement was
cut short, which says nothing about the check. It ends once the pass mark is reached,
so the results cannot show whether you would also reach a higher one.

**With `"on"`:**

- It holds for the lock screen, `sudo` and login managers, and for testing your face.
- Turn your head slowly and only a little, to one side and back. Nothing on the lock
  screen tells you to, and KDE still shows its fingerprint text.
- Unlocking took about 3 seconds in a trial with one person, instead of about 1.
- A scan may go on until 8 seconds from its start while it sees your face. The camera
  goes off as soon as the scan ends.
- A face that matches without turning counts as a failed scan after 3 seconds, even if
  you then type your password. Forget to turn in 5 scans in a row, and faces are refused
  for 10 minutes. Only a scan with a turned head clears the count.

If it gets in your way, your password always works. Set `"log"` or `"off"` to go back; it
applies from the next scan.

### Which camera will it use?

```bash
cargo run --example detect-camera
```

Lists every V4L2 node, whether its name looks like an IR sensor, whether it
really opens as a GREY capture device, and whether it is built in. Two lists follow.
Authentication uses the first entry of `built-in only`, or of `all` with
`allow_external_camera = true`. A `device` setting replaces that choice. The program
does not read your settings, so it cannot tell which case applies.

V4L2 cuts names off at 31 characters, so "Integrated Camera: Integrated IR" is
listed as "Integrated Camera: Integrated I". A name of exactly 31 characters
therefore also counts as IR when its last word is the start of "IR" or
"infrared". The device must still open as GREY.

### Multi-camera picks the wrong device / no device selected

```bash
# See which IR device is detected
sudo face-auth --verify $USER   # with RUST_LOG=face_auth_core=debug

# Pin a specific camera in your own config (must be a real IR device)
echo 'device = "/dev/video2"' >> ~/.config/face-auth.toml
```

### My threshold change did nothing

A user config may only make matching *stricter*. To loosen it, lower
`threshold` in `/etc/face-auth.toml` as root — see [Configuration](#configuration).

## Security & Limitations

### Trust model

- **Face templates are root-owned.** `/var/lib/face-auth` is mode `0700`,
  root:root, with templates at `0600`. Whatever can write a template decides
  whose face unlocks that account, so enrolment goes through `sudo`/`pkexec`.
- **A stored login password is only as safe as root on this computer.** Where
  `sudo` accepts a face, that means only as safe as the face scan. It exists only
  if you ran `face-wallet store`. It is encrypted with the TPM, in
  `/var/lib/face-auth/<user>/password.cred` (`0600`, root:root). See
  [the risks](#opening-kwallet-after-a-face-login).
- **The PAM path trusts only `/etc/face-auth.toml`.** A user's own config may
  make matching stricter, never looser, and may not redirect the model or
  template paths. `FACE_AUTH_*` environment variables are ignored during
  authentication. See [Configuration](#configuration).
- **Identity comes from `PAM_USER` only.** `face-auth` refuses to run if PAM
  did not set it, rather than falling back to `USER`, `LOGNAME` or `id -un`.
  For the KDE lock screen it is the user id the kernel reports for the connection.
- **Remote sessions are refused.** If `PAM_RHOST` names a non-local host,
  face authentication is declined — the camera is at the console, so otherwise
  whoever is sitting at the desk would authenticate an SSH session.

### Known limitations

- **IR-only, no depth check:** an IR camera resists casual photo
  spoofing, but there is no structured-light or dot-projection depth check.
  A high-quality IR-visible print or a 3D mask may bypass verification. The
  [head turn check](#head-turn-check), off by default, makes a flat print harder to
  use, but bent or quickly switched ones can still pass. This is
  the main residual risk and it is inherent to the approach — treat face unlock
  as a convenience over a password you still have, not as a stronger factor.
- **The camera check trusts the firmware and the case.** A camera is accepted if the
  firmware says that its USB port is built in. Replacing the camera inside the
  laptop is not noticed.
- **The scan limit slows guessing down, it does not end it.** Five more scans are
  possible every 10 minutes, and a restart clears the count. Where other people
  often sit in view of the lock screen, they can use up the scans.
- **The question before a `sudo` scan is against surprises, not malware.** A program
  that already runs in your account could press Allow itself.
- **`sufficient` bypasses the rest of the auth stack** (sudo, GDM and swaylock;
  for login managers a match skips only `system-login`). A successful match
  satisfies authentication outright; any other `auth` module below the
  face-auth line is skipped. That is the point, but it means the strength of
  the whole stack becomes the strength of the face match.
- **SELinux policy scope:** the lock-screen policy grants `xdm_t` mmap access
  to all V4L2 devices. A trade-off for drop-in compatibility; narrowing it
  requires custom udev device types.
- **x86_64 only:** V4L2 ioctl numbers and struct layouts are hardcoded.
  ARM/aarch64 requires switching to the `v4l` crate.
- **Model integrity:** both ONNX models are pinned by SHA-256 and `deploy.sh` aborts on mismatch.

## Project Structure

```
authFace/
  crates/
    face-auth-core/          # Core library
      src/
        capture.rs           # V4L2 capture + poll() timeout + IR camera auto-detect
        config.rs            # Layered config + narrowing overlay for PAM + per-user load
        align.rs             # Straighten a face and crop everything else away
        detector.rs          # Find the largest face and its landmarks (SCRFD)
        error.rs             # Error types
        illuminator.rs       # Turns on the IR light of Windows Hello cameras
        inference.rs         # tract-onnx model loading + encoding
        lib.rs               # FaceAuth struct, auth + enroll + scan
        preprocess.rs        # Normalize for the recogniser; equalize for the preview
        storage.rs           # Binary embedding I/O (versioned, atomic, 0600)
        user.rs              # NSS lookup + username validation
        verify.rs            # Cosine similarity
    face-auth/               # PAM binary (stdin-less, requires PAM_USER)
      src/consent.rs         # Asks before a scan for sudo
    face-enroll/             # Enrollment CLI, and face-setup, the root helper of the KDE page
    pam-authface/            # PAM module for login managers (runs face-auth)
    face-auth-gtk/           # GTK4 settings GUI
  kde/                       # Page for KDE System Settings (C++ and QML), and its polkit rules
    preview/run.sh           # Shows the registration window with a pretend head, no camera
  config/
    face-auth.toml.example   # Documented config template
  data/
    desktop file + icon      # App launcher assets
  pam/
    login-manager.sh         # Adds or removes the block for plasmalogin / sddm
    lock-screen.sh           # Adds or removes face unlock for the KDE lock screen
    kde-fingerprint          # PAM file for the KDE lock screen
    sudo, swaylock, gdm-password  # Reference pam_exec lines
  systemd/
    face-auth.socket, face-auth@.service  # Start a scan for the KDE lock screen
  wallet/
    face-wallet              # Stores the login password for KWallet, encrypted with the TPM
  selinux/
    face-auth.te             # SELinux policy source
  extensions/
    authface-scan-indicator/ # GNOME Shell lock-screen scan indicator
      extension.js
      metadata.json
      install-extension.sh
  tests/
    login-manager-test.sh    # Tests for pam/login-manager.sh
    lock-screen-test.sh      # Tests for pam/lock-screen.sh, in a user namespace
    face-wallet-test.sh      # Tests for wallet/face-wallet, in a user namespace
    deploy-test.sh           # Tests for the install scripts, in a user namespace
  deploy.sh                  # Core auth installer
  deploy-gui.sh              # Optional GUI installer
  deploy-kde.sh              # Optional installer for the KDE System Settings page
  uninstall.sh               # Removal script (--gui, --kde, --purge flags)
```

## License

MIT

This is a fork of [pfalkingham/authFace](https://github.com/pfalkingham/authFace) (MIT). The
models it downloads are InsightFace's and have [their own terms](#model).

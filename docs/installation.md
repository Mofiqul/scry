# Installation

Download Scry from the releases page, or build it from source with one script.

- [Download a release](#download-a-release)
  - [If macOS says Scry can't be verified](#if-macos-says-scry-cant-be-verified)
- [Requirements](#requirements)
- [Build and install](#build-and-install)
- [The `scry` command](#the-scry-command)
- [First launch](#first-launch)
- [Updating](#updating)
- [Setting up a machine for Tailscale](#setting-up-a-machine-for-tailscale)
- [Uninstalling](#uninstalling)

---

## Download a release

1. Download the `.dmg` from the [latest release](https://github.com/Mofiqul/scry/releases/latest)
2. Open it and drag **Scry** into **Applications**
3. Open Scry. The first time, macOS blocks it (see below)

### If macOS says Scry can't be verified

On first launch macOS says *"Apple could not verify 'Scry' is free of malware"*, or sometimes
*"'Scry' is damaged and can't be opened"*. Scry isn't notarized by Apple yet, so macOS blocks it
until you allow it once. Either way works:

- **System Settings**: try to open Scry and close the warning. Then open **System Settings →
  Privacy & Security**, scroll down to *"Scry" was blocked…* and click **Open Anyway**. Confirm
  with your password
- **Terminal** (also fixes the "damaged" message):

  ```sh
  xattr -dr com.apple.quarantine /Applications/Scry.app
  ```

After that, Scry opens normally. You only need to do this once per download.

**Why?** Apple only lets apps open without a warning when they are notarized through a paid
developer account. Scry is open source, so you can also build it yourself (below), and builds from
source are never blocked.

To add the `scry` command for a downloaded app:

```sh
sudo ln -sf /Applications/Scry.app/Contents/MacOS/scry /usr/local/bin/scry
```

---

## Requirements

The rest of this page is for building from source.


| You need | Why |
|---|---|
| **macOS 13 or later** | The app runs on macOS. The server, for remote projects, also runs on Linux x86_64 |
| **Rust** through [rustup](https://rustup.rs) | The repository pins the exact Rust version, and `rustup` installs it automatically the first time you build |
| **git** | Source Control. Apple's `/usr/bin/git` works, and Scry uses the real Xcode git behind it |
| **An internet connection** on the first build | To download Ghostty's prebuilt terminal library (checked against pinned checksums) |
| *Optional:* **Zig 0.17** and `cargo install cargo-zigbuild` | Only to build the Linux server for remote projects on Linux machines |

You don't need Xcode's Metal tools, Node.js or anything from VS Code.

---

## Build and install

```sh
git clone https://github.com/Mofiqul/scry.git
cd scry
scripts/bundle.sh --install
```

This builds `Scry.app` in release mode and copies it to `/Applications`. Leave out `--install` to
only build it, at `build/Scry.app`.

The script also builds the server that Scry uploads to remote machines, for macOS (Apple silicon
and Intel) and Linux x86_64. If a toolchain is missing (Linux needs Zig), that server is skipped
with a warning. Everything else still works. You just can't open SSH projects on that kind of
machine.

---

## The `scry` command

To open folders from a terminal, link the command onto your `PATH`:

```sh
scripts/install-cli.sh
```

It links `/usr/local/bin/scry` to the app and asks for your password if that folder needs it. To
use another app location or folder:

```sh
scripts/install-cli.sh /Applications/Scry.app ~/.local/bin
```

Then:

```sh
scry .                         # open this folder
scry ~/code/api ~/code/web     # open several projects
scry                           # reopen your last session
scry --new-instance .          # a throwaway window that doesn't touch your session
scry --kill-server             # stop the background server (ends its terminals)
```

---

## First launch

Open Scry from `/Applications`, or run `scry .` in a project folder. (If you downloaded it and macOS
blocks it, see [If macOS says Scry can't be verified](#if-macos-says-scry-cant-be-verified).)

- The project opens on a terminal. Run your agent there (`claude`, `codex`, …)
- ⌘B shows the side pane, ⇧⌘E the Explorer and ⌃⇧G Source Control
- ⌘P opens files
- Vim mode is on. Turn it off with `vim_mode = false` in `~/.config/scry/config.toml`

The app is signed ad hoc, which is enough to run it on the Mac that built it. Nothing else needs
setting up. See [Configuration](configuration.md) to change fonts, themes and the rest.

---

## Updating

```sh
cd scry
git pull
scripts/bundle.sh --install
scry --kill-server
```

The last step restarts the background server on the new version. Until you do it, the old
server keeps running, together with any terminals it holds, so wait until your agents have
finished. Remote machines get the new server the next time you connect over SSH.

---

## Setting up a machine for Tailscale

To reach a machine over Tailscale without SSH (see [Remote projects](remote.md#over-tailscale)),
that machine needs `scry-server` and a listener service:

- **On a Mac**, the server is inside the app:
  `/Applications/Scry.app/Contents/Resources/servers/<platform>/scry-server`
- **On Linux**, connect once over SSH (`scry ssh://box/~`), which uploads it to `~/.scry/bin/`, or
  copy it from `Scry.app/Contents/Resources/servers/x86_64-unknown-linux-gnu/scry-server`

Then, on that machine:

```sh
scry-server install-service      # start the listener at login, and keep it running
scry-server uninstall-service    # remove it
```

---

## Uninstalling

```sh
scry --kill-server
rm -rf /Applications/Scry.app
rm /usr/local/bin/scry
```

To remove your settings and saved sessions as well:

```sh
rm -rf ~/.config/scry ~/Library/Caches/scry
```

On remote machines, Scry's files are in `~/.scry/`. Run `scry-server uninstall-service` first if
you installed the Tailscale listener.

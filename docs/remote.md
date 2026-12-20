# Remote projects

Scry can open a folder on another machine and work on it as if it were local. You get the same
terminals, editor, Explorer, Source Control and language servers. **Typing stays local**: you
edit in your own window, so keystrokes are never slowed by the network. Only saves, git and
language-server replies travel over the link.

- [How it works](#how-it-works)
- [Over SSH](#over-ssh)
- [Over Tailscale](#over-tailscale)
- [Open Remote…](#open-remote)
- [Dropped connections](#dropped-connections)
- [Detach and stop](#detach-and-stop)
- [Troubleshooting](#troubleshooting)

---

## How it works

Every Scry window talks to a **server**, even for local projects. On your Mac it's a background
process that Scry starts for you. On another machine it's the same program, `scry-server`,
running there.

The server does everything that touches files or runs programs: git, file watching, terminals,
language servers and agents. Your window does the drawing and the typing. That split is why:

- terminals and agents keep running when you close the window or lose the connection
- tools come from the machine the code is on (its `claude`, its `rust-analyzer`, its `PATH`)
- one window can hold local and remote projects side by side. The project switcher groups them by
  machine

---

## Over SSH

```sh
scry ssh://me@box/~/code/api        # ~ is your home folder on box
scry ssh://box/srv/app              # user and port come from ~/.ssh/config
```

What you need:

- SSH access that works **without a password prompt**: a key in your SSH agent, or a key named
  in `~/.ssh/config`. Scry has nowhere to type a password, so it runs `ssh` in batch mode
- The remote machine is **macOS** (Apple silicon or Intel) or **Linux x86_64**

**Nothing to install by hand.** The first time you connect, Scry checks the machine, uploads the
matching `scry-server` to `~/.scry/bin/` and starts it. Later connections reuse it. When you
update Scry, the new version is uploaded the next time you connect.

The server starts in a login shell, so it sees your normal `PATH`: language servers and agents
installed on that machine just work. Settings like `agent_command` and `[lsp.*]` are read from
**that machine's** `~/.config/scry/config.toml` (see
[which machine reads what](configuration.md#remote-projects-which-machine-reads-what)).

Tailscale SSH counts as ordinary SSH, so `ssh://` works over it with no extra setup.

---

## Over Tailscale

If both machines are on your Tailscale network, you can skip SSH and connect straight to a Scry
listener.

**1. On the machine you want to reach**, install the listener once:

```sh
scry-server install-service
```

This installs a login service that starts the listener and restarts it if it stops: a launchd
agent on macOS, a systemd user unit on Linux. On Linux, run `loginctl enable-linger` as well if
you want it to keep running after you log out. To remove it:

```sh
scry-server uninstall-service
```

**2. From your Mac**, open a folder:

```sh
scry tailscale://box/home/me/api
scry tailscale://box:7319/home/me/api     # 7319 is the default port
```

**Who can connect**

- The listener only listens on the machine's Tailscale addresses, never on other networks.
  Tailscale encrypts the connection
- Each connection is checked with Tailscale. By default only **the machine owner's own Tailscale
  user** is let in
- To let others in, list their logins on that machine:

  ```toml
  # ~/.config/scry/config.toml on the remote machine
  [tailscale]
  allow = ["alice@example.com"]
  ```

- **Tagged devices are never let in.** On a tagged machine, which has no owner, only the `allow`
  list applies

A refused connection shows the login that was refused.

Unlike SSH, nothing is uploaded over Tailscale. Both sides must run the same version of Scry.

---

## Open Remote…

Press **⌘⇧O** (or **File → Open Remote…**) to connect from inside the app.

1. **Servers**: *This Mac*, then each server you've used, with its status (connected,
   reconnecting, not connected) and its recent folders.
   - Type to filter
   - Type an address (`me@box`, `ssh://…`, `tailscale://…`) and choose **Connect to …** to add a
     new server
   - Press Enter on a recent folder to open it, or on a server to browse it
   - Hover a server for **Disconnect**, **Stop Server** and **Remove**
2. **Folders**: browse from the server's home folder. Git repositories are marked. Press Enter on
   a folder to go into it, or on **Open** (or a repository) to open it as a project. Type a path
   starting with `/` or `~` to jump there. Esc goes back.

Servers you open from the command line are saved here too.

---

## Dropped connections

If the network drops, or your laptop sleeps, Scry reconnects by itself:

- It retries after 1 second, then waits twice as long each time, up to every 30 seconds
- The status bar says **Reconnecting to ‹host›…**. A terminal shows a dim
  `[Connection lost. Reconnecting…]` line and keeps its screen
- Saves fail with "Not connected" in the meantime. Your edits stay in the editor, so save again
  once you're back
- When the link is back, terminals pick up their screens, unsaved text is sent again, and
  language servers restart

Scry checks the link every 10 seconds and treats 30 seconds of silence as a dropped connection,
so a link that hangs is noticed as well.

Very busy terminals are throttled on slow links: if a lot of output is waiting to be sent, the
program is paused until it catches up, as on a slow serial line.

---

## Detach and stop

These work the same for local and remote projects:

- **Closing the window** detaches. Terminals and unsaved edits stay on the server
- **Closing a project** with running work asks **Detach** (keep it), **Stop** (end it) or Cancel
- In Open Remote…, **Disconnect** detaches all of that server's projects and closes the link.
  **Stop Server** ends its work and shuts it down
- A server with no window, terminals or unsaved edits stops itself after ten idle minutes

For your own Mac, **Quit Server** (in the Scry menu) or `scry --kill-server` stops the local
server.

---

## Troubleshooting

| Problem | Try |
|---|---|
| SSH asks for a password, or fails at once | Make `ssh box` work with no prompt first: add your key with `ssh-add`, or name it in `~/.ssh/config` |
| Scry can't find a server to upload | The remote must be macOS or Linux x86_64. A Linux server is bundled only if Zig was installed when Scry was built (see [Installation](installation.md)) |
| Version mismatch | Over SSH this is fixed on the next connect. Over Tailscale, update Scry on the remote machine and run `scry-server install-service` again |
| Tailscale connection refused | Check that you're logged into the same Tailscale user, or add your login to `[tailscale] allow` on the remote. Tagged devices can't connect |
| Language server or agent not found remotely | Install it on the remote machine, and make sure it's on the `PATH` of a login shell (`ssh box 'bash -lc "which rust-analyzer"'`) |
| Large file dropped from Finder is refused | Files over 32 MB can't be uploaded by drag and drop. Copy them with `scp` instead |

# Scry — Client and server — **Planned**

Scry splits into a **server** that owns the work and a **client** that is only the window. Closing
the window detaches: agents, terminals and unsaved edits keep running on the server, and any client
can attach later and pick up where you left off. The server can also run on another machine,
reached over SSH or Tailscale.

Phases 0–5 are built (8); still to be checked by hand (9): Phases 3–5 through the window, over Tailscale SSH and on a real tailnet. Sections refer to the main spec as "scry.md
N.M". When work starts, follow the main spec's rule: update this spec (and the affected scry.md
sections) before the code.

## Contents

- [1 Purpose and decisions](#1-purpose-and-decisions)
- [2 Processes](#2-processes)
- [3 Crates](#3-crates)
- [4 Protocol](#4-protocol)
- [5 Lifecycle](#5-lifecycle)
- [6 Remote](#6-remote)
- [6A Staying connected](#6a-staying-connected-phase-5)
- [7 Settings split](#7-settings-split)
- [8 Phases](#8-phases)
- [9 Verification](#9-verification)

---

## 1 Purpose and decisions

### 1.1 Purpose

- **Detach / attach.** Close the window and your agents keep running. Reopen Scry, from the same
  or another client, and get back the same project tabs, terminals (with their screen contents)
  and unsaved edits.
- **Remote.** Edit, review and commit on another machine from the local window. Keystrokes stay as
  fast as editing locally.

### 1.2 Decisions

- The local app **always** talks to a background server daemon, even for local projects. There is
  one code path, and detach works locally the way it does in tmux.
- **Unsaved edits live on the server** and survive detach and reconnect.
- Transports: a Unix socket locally; **SSH** and **Tailscale** for remote machines.
- The server runs on **macOS** and **Linux x86_64**.

### 1.3 Before Phase 2 (for reference)

Scry was one process, and still works that way when the daemon can't be started: `scry-app` calls
`scry-core` directly on GPUI's background executor, spawns the terminal PTY itself, reads and
writes files itself, and runs language servers as its own children (`Client::spawn`). Closing the
window kills everything.

---

## 2 Processes

```
scry (client, GPUI)  ── framed messages ──  scry-server (headless, no GPUI)
   views, input, drawing,                    Repository / status / diff / graph, watcher,
   vim engine, diff layout,                  file IO and file operations, PTYs (+ ghostty-vt
   terminal rendering (own ghostty-vt)       mirror), language servers, dirty buffers,
                                             workspace layout
```

- **Client**: everything you see, and everything that has to react to a keystroke at once: views,
  input, layout, the vim engine (scry.md Article 10), diff layout and drawing (scry.md Article 8),
  terminal rendering and key encoding (scry.md Article 12).
- **Server**: everything that touches the project's disk or runs a process: repositories, git
  (scry.md 2.3), file watching (scry.md 2.4), file reads, writes and Explorer operations (scry.md
  Article 7), terminals, language servers (scry.md Article 11), unsaved buffers, and the workspace
  layout that the session file holds today (scry.md 3.4).
- **Typing stays local.** Editing happens in the client's GPUI Kit editor as now. The client sends
  buffer text to the server, debounced at the cadence the LSP sync already uses (scry.md 11.2). On a
  remote host, latency affects saves, git and language-server replies, never keystrokes.
- **Paths are server paths.** Every path in the protocol is a path on the server's machine. The
  client never touches the project's disk.

---

## 3 Crates

| Crate / file | Role |
|---|---|
| `crates/scry-proto` | Message types (serde), framing, protocol version |
| `crates/scry-server` | Library (the daemon: state, request handling, terminal mirrors) and binary `scry-server`. Depends on `scry-core`, `scry-proto` and `ghostty-vt`, not GPUI |
| `crates/scry-app/src/connection.rs` | The client's side of one server connection (a socket, or `ssh`'s stdin/stdout): request ids, pending replies, event fan-out |
| `crates/scry-app/src/link.rs` | A host's link: the current connection, heartbeat, reconnecting with backoff, and what waits for a project tab (6A) |
| `crates/scry-app/src/hosts.rs` | The app's connections, one per host: the local daemon and each SSH host, connected on first use (6.2) |
| `crates/scry-app/src/backend.rs` | `Backend`: the client's one handle to a project on a server |
| `crates/scry-core/src/file_ops.rs` | Explorer file operations, plus file read and atomic write (moved from `scry-app`) |
| `crates/scry-core/src/pty.rs` | PTY spawn, reader thread, foreground-process lookup (moved from `terminal.rs`) |

`Backend` is a cheap-to-clone handle, one per project tab, that `Project` holds in place of
`Repository`. Async methods return `gpui::Task<Result<T, String>>` (errors are strings because
they cross a wire). Every place the app touches the disk or a process goes through it:

| Group | Methods |
|---|---|
| Open | `Backend::open(path)`, `root()`, `name()` |
| Repo | `status`, `head`, `contents`, `commit_contents`, `index_text`, `files`, `list_dir`, `log`, `commit_files`, `stage`, `unstage`, `discard`, `commit`, `push`, `commit_message_changes`, `generate_commit_message` |
| Files | `read_text`, `write_atomic`, `is_dir`, `create_file`, `create_folder`, `rename`, `move_path`, `copy_path`, `trash`, `copy_external` |
| Watch | `watch()` → a guard and a stream of `WatchEvent` |
| Terminals | `spawn_terminal(size, agent, env)` → a `TerminalChannel` (`write`, `resize`, `process_name`; kills on drop) and a stream of output chunks |
| Language servers | `resolve_language_server(language, config)`, `start_language_server(spec)` → a `Client` (in-process: `Client::spawn`; over a server: `Client::connect` on the tunnel, 4.8) |

- `project.rs`, `explorer.rs`, `quick_open.rs`, `file_editor.rs`, `terminal.rs`, `lsp.rs` hold a
  `Backend` instead of a `Repository` or a root path; `workspace.rs` opens projects with
  `Backend::open`. Only `main.rs`'s check of the launch folder still calls `Repository` directly
- Everything from the ghostty-vt engine down in `terminal.rs` is unchanged
- `reveal` (Reveal in Finder) stays in the client (`backend.rs`) and is disabled for remote projects
- Phase 1 implements `Backend` in-process: it runs the `scry-core` call on GPUI's background
  executor. Phase 2 adds a socket implementation behind the same methods. The in-process one stays
  for tests, and as the fallback when the daemon can't be started (the app then works as before,
  without detach)
- **Async** since Phase 3: the editor's disk check after every refresh (`read_disk`), which runs for
  each open file tab and so can't cost a round trip each on the UI thread
- **Still synchronous** (called on the UI thread, blocking on the server's answer, one round trip
  each, only on something the user did): `read_text` and `write_atomic` (opening and saving a
  file), `list_dir` (opening an Explorer folder), `is_file` (Quick Open's pasted paths, opening a
  location), `watch`, and `spawn_terminal` / `attach_terminal` / `start_language_server`. Over SSH
  each costs the link's latency once; Phase 5 makes them async if that shows

---

## 4 Protocol

### 4.1 Framing

Any byte stream carries it: the local socket, SSH's stdin/stdout, or TCP. Each frame is a `u32`
length (big-endian, counting the kind byte and the body, at most 64 MiB), a kind byte, then the
body. Control messages are JSON (`serde_json`, already a dependency). Terminal output and LSP
tunnel data are raw bytes, so they don't pay for base64.

| Kind | Body |
|---|---|
| 0 Message | JSON: a `ClientMessage` or a `ServerMessage` |
| 1 Terminal | `u64` terminal id (big-endian), then bytes: input to the server, output to the client |
| 2 Lsp | `u64` channel id, then JSON-RPC bytes in either direction |

### 4.2 Handshake

The client sends `Hello { protocol_version, client_version }`. The server answers
`Welcome { projects, buffers, terminals, layout }`, or an error naming both versions if they don't
match. The client shows that error in a dialog.

Requests carry an id and get one response, `Ok(json)` or `Err(message)`; the client decodes the
JSON into the type its `Backend` method returns, so each request is one enum variant and the
`scry-core` types carry `serde` derives. The server also pushes events. Requests that run git or
touch the disk run on their own thread, so a slow one doesn't hold up the rest; the others
(buffers, terminals, LSP, watch, layout) are answered in order. The services are below.

### 4.3 Workspace

- `open { path }` → `{ root, name, git_root }`: any existing folder on the server's machine is a
  project (scry.md 3.1); `git_root` is the repository containing it, if any (protocol 5)
- `discover { path }` → the root of the repository containing `path`, or none: Source Control
  follows the Explorer's folder into and out of repositories (scry.md Article 6, 12.6)
- `layout_set { toml }`: the client's layout snapshot (the session's tabs, as `session.toml` held
  them). The server keeps it and writes it to `layout.toml`
  (`layout-dev.toml` in debug builds) next to `config.toml`, so tabs still come back after the
  server itself restarts. `Welcome` carries it
- `shutdown`: the server exits (Quit Server, `--kill-server`)

### 4.4 Repo

Each request carries the root it acts on (a repository, or for `files` / `list_dir` any folder;
the client holds one `Backend` per root it uses, all on the same link) and maps one-to-one onto an
existing `scry-core` function:

- `status`, `contents(change)`, `commit_contents`, `index_text` (`repository.rs`, `content.rs`)
- `files`, `list_dir`, `walk` (bounded listing of a folder outside git) (`files.rs`)
- `log`, `commit_files` (`graph.rs`)
- `stage`, `unstage`, `discard`, `commit`, `push` (`ops.rs`)
- `commit_message` (`commit_message.rs`)

Event: `RepoChanged(paths)`, from `RepoWatcher`. Outside a repository the watcher watches the
folder itself without recursing (the Explorer may be at `~`), and every change counts.

### 4.5 Files

`read`, `write_atomic`, `stat`, create / rename / move / copy / trash (the `file_ops.rs` set), and
`upload` for Finder drops onto a remote tree (this replaces `copy_external` for remote projects):
the client reads the dropped files and folders and sends them, and the server writes them into the
folder under the same unused names `copy_external` picks.

### 4.6 Buffers

- `buffer_update { path, text }`: the client's latest unsaved text (an absolute server path), sent
  half a second after the last edit. One stream keeps them in order, so there's no version number
- `buffer_clean { path }`: saved, reverted or closed; the buffer is clean again

The server keeps each dirty buffer and returns them all in `Welcome`. A file tab that opens on a
path with a dirty buffer shows that text, marked unsaved, instead of the file on disk.

### 4.7 Terminals

- Requests: `terminal_spawn { root, cwd, size, agent }` → id (`root` is the project, for adoption;
  `cwd` where the shell starts, the project root when absent); `terminal_attach { id }` → the snapshot
  (then live output follows); `terminal_resize`; `terminal_kill`. Input is a Terminal frame
- Events: output (Terminal frames), `terminal_process { id, name, cwd }` (the foreground process
  and its working directory, polled on the server every half second and sent when either changes:
  the tab title and the Explorer's folder, scry.md 12.2, 12.6), `terminal_exited`. OSC 7 reports
  are read by the client's own engine from the output
- The server sets `TERM` / `TERMINFO` from its own ghostty-vt terminfo, since those are paths on
  its machine
- Terminals belong to the server, not to a connection. A client kills one only on purpose
  (closing its tab, restarting it, or choosing Stop when closing its project); dropping the
  connection leaves it running.
  `Welcome` lists them with their project roots. A window has at most one tab per project, so a
  project tab that opens adopts every listed terminal in its root, oldest first, and starts the
  agent shell only when there are none

The server owns each PTY and feeds its output into its own **ghostty-vt `Terminal` mirror**. When a
client attaches, the server sends a snapshot made with `ghostty_vt::fmt::Formatter` in `Format::Vt`
with the modes, cursor, style, scrolling-region and kitty-keyboard extras, then streams live
output. The client's own ghostty-vt replays the snapshot and draws as it does today. Keys are still
encoded on the client, whose engine sees the same stream and so has the same modes.

### 4.8 Language servers

`lsp_start { root, spec }` returns a channel id, and raw JSON-RPC bytes then flow through the tunnel
both ways; `lsp_stop` (sent when the client drops its `Client`) or the connection closing kills the
server. Language servers belong to a connection: an attaching client starts its own, as it does on
launch today. The client keeps all of `app/lsp.rs` and builds its `Client` with the existing
`scry_core::lsp::Client::connect(reader, writer)` over the tunnel. Server discovery
(`lsp/servers.rs`, scry.md 11.1) runs on the server, so it finds the servers installed on that
machine.

### 4.9 Agents

ACP agents (scry.md Article 14) use the same tunnel: `resolve_agents { config }` lists the agents
found on the server (built-ins on its `PATH` or through `npx`, plus `[[agents]]`), and
`agent_start { root, command, args, env }` starts one in `root` and returns a channel id; its
stdout and stdin flow as tunnel frames and its exit is `lsp_exited`. Like language servers they
belong to the connection. The last lines of its stderr come with the exit, so the panel can say
why it failed.

---

## 5 Lifecycle

### 5.1 Starting

`scry` connects to the daemon socket `~/.config/scry/server.sock` (mode 0600). If nothing answers,
it starts the daemon detached (its own process group, no terminal) and connects, retrying for a
few seconds. Locally the daemon is the app's own binary run as `scry --server-daemon`: the
`scry-server` library is linked into the app, so the bundle needs no second binary for local use
and the daemon is always the client's own build. The standalone `scry-server` binary is for remote
hosts (6.2). The single-instance hand-off in `ipc.rs`
(scry.md 3.2) stays as it is, for windows.

### 5.2 Detach and quit

- Closing the window **detaches**. The server keeps running.
- Closing a **project tab** with running terminals or unsaved edits on a server asks: **Detach**
  (the default: they keep running, and reopening the folder, in this window or another, picks them
  up), **Stop** (the shells end and the unsaved edits are dropped) or Cancel. With neither, it just
  closes. Without a server it can't detach, and closes as before.
- **Quit Server** (app menu) or `scry --kill-server` stops it. Quit Server asks first, since
  running terminals stop and unsaved buffers are lost.
- A server with no clients, no terminals and no dirty buffers exits after ten idle minutes.

### 5.3 Development builds

Debug builds use `server-dev.sock` and start the daemon from the same build, so developing Scry
with Scry (scry.md 3.3) still works. A daemon from an older build keeps running after a rebuild;
`scry --kill-server` (or Quit Server) picks up a new one.

### 5.4 Session

Dirty buffers and terminals live on the server of their host. The layout (every project tab, local
or remote, each with its host) is the client's, kept by the local daemon. The client's session file
(scry.md 3.4) keeps the client things: the window position and which hosts were open. It still
holds a copy of the tabs, used only when there's no server layout: the first time a client meets
a server, and when the daemon can't be started.
`--new-instance` windows neither read nor write the layout.

---

## 6 Remote

### 6.1 Project identity

A project is `(host, path)`. Open one with `scry ssh://user@host/path` (or `ssh://host/path`, with
the user and port from the SSH config; `path` is absolute, `~/…` is the remote home). Project tabs
show the host, and the layout remembers it (`host` in each tab). One connection per host serves all
its project tabs. Connecting runs in the background; the project tab opens once it's done, and a
failure is shown in a dialog.

### 6.2 SSH

The client runs `ssh -T -o BatchMode=yes host …`, using the user's SSH config and agent (no
password prompts: the app has no terminal to ask in). The server binary lives at
`~/.scry/bin/scry-server-<version>-p<protocol>`:
1. `ssh host` checks for it and otherwise prints `uname -sm`
2. If it's missing, the client uploads the matching binary (`aarch64-apple-darwin`,
   `x86_64-apple-darwin` or `x86_64-unknown-linux-gnu`) through `ssh host 'cat > …'`, to a temp name
   then renamed. Binaries are looked up in `$SCRY_SERVER_BINARIES/<target>/scry-server`, the app
   bundle's `Contents/Resources/servers/<target>/scry-server`, and in development next to the build
   (`target/<target>/release/scry-server`, or `scry-server` beside the app for the same target)
3. `ssh -T host` runs it with `--stdio` in a login shell (`$SHELL -lc`), so the daemon it starts has
   the user's `PATH` for language servers and `claude`

`--stdio` connects to that host's daemon, starting it (`scry-server --daemon`) if needed, writes the
line `SCRY-STDIO 1` and then copies bytes both ways. The client skips anything before that line, so
a login shell that prints a banner doesn't corrupt the stream. Detach works remotely too: closing
the window ends `ssh`, and the daemon keeps the terminals and buffers. A version mismatch shows the
server's refusal (4.2) in a dialog.

### 6.3 Tailscale via Tailscale SSH

Tailscale SSH is ordinary `ssh` from the client's side, so 6.2 covers it with no extra code. This
is the first Tailscale path.

### 6.4 Native Tailscale listener

`scry-server --listen tailscale [--port 7319]` listens on this machine's Tailscale addresses only
(IPv4 and IPv6, from `tailscale status --json`), never on other interfaces. WireGuard encrypts the
connection; there is no TLS and no token. It's a small relay, like `--stdio`: each accepted
connection is checked, then connected to this machine's daemon (started if needed) and its bytes
copied both ways. So there is still one daemon per machine, shared by SSH, Tailscale and local
windows, and the daemon's own lifecycle (5.2) is unchanged.

Who may connect, checked per connection with `tailscale whois --json <peer ip>`:
- The same Tailscale user as this machine's owner (`Self.UserID` in `tailscale status --json`)
- Or a login name in `[tailscale] allow = ["alice@example.com"]` in this machine's `config.toml`
  (read for each connection, so edits apply at once)
- Never a tagged device (its login is `tagged-devices`, not a person), and on a tagged machine,
  which has no owner, only the allowlist
- A refused connection gets a `Refused` message naming the login, then is closed; the client shows
  it in a dialog

The `tailscale` CLI is found as `$SCRY_TAILSCALE`, `tailscale` on `PATH`, or the macOS app's
`/Applications/Tailscale.app/Contents/MacOS/Tailscale`.

The listener has to be running already (the client can't start it over Tailscale), so
`scry-server install-service` installs it as a login service that restarts if it stops: a launchd
agent `~/Library/LaunchAgents/dev.scry.server.plist` on macOS, a systemd user unit
`~/.config/systemd/user/scry-server.service` on Linux (with a note that `loginctl enable-linger`
keeps it running after logout). It loads the service and says what it wrote.
`scry-server uninstall-service` removes it.

Open with `scry tailscale://machine/path` (or `tailscale://machine:port/path`): the client connects
over TCP to `machine` (MagicDNS) on port 7319. Nothing is uploaded; a server of another version is
refused with the usual message (4.2). The project's host is `tailscale://machine:port`.

### 6.5 Builds

`scripts/bundle.sh` also builds `scry-server` for `aarch64-apple-darwin`, `x86_64-apple-darwin`
and `x86_64-unknown-linux-gnu`, and puts them in `Contents/Resources/servers/<target>/`. Linux needs
nothing new from `notify` (inotify), `portable-pty` or `trash` (freedesktop). The Apple git-shim
handling in `git.rs` and `programs.rs` is gated to macOS. libghostty-vt has prebuilt libraries
only for Apple and Windows, so the Linux server is built with Zig 0.17 (`cargo zigbuild`, which
also links), and the script skips it with a warning when Zig isn't installed. In a Linux container
on Apple silicon, cross-compile from a native arm64 container: Zig crashes under Rosetta's x86_64
emulation.

---

### 6.6 Servers in the app

Remote projects open from the app too, not only from the command line.

- **Saved servers** live in `servers.toml` next to `config.toml` (`servers-dev.toml` in debug
  builds): each server's address (the host as a project stores it: `me@box`, an SSH config alias,
  or `tailscale://box:7319`), an optional name, and its recently opened folders (most recent
  first, up to 10). Opening a remote project any way (command line, restore, the picker) adds its
  server and folder, so servers used from the command line show up too. This Mac's recently
  opened folders are kept there too (`local`), for the project switcher (scry.md 4.5).
- **File → Open Remote…** (⌘⇧O, and a button on the empty window) shows a picker over the window,
  in Quick Open's style:
  1. **Servers**: This Mac, then each saved server with its status (connected, reconnecting with
     the attempt, not connected) and its recent folders under it. Typing filters; typing an
     address (`ssh://…`, `tailscale://…`, `user@host`) offers **Connect to ‹address›**, which
     saves it. Hovering a server shows **Disconnect** and **Stop Server** (when connected) and
     **Remove**. Enter on a recent folder opens it; on a server, browses it.
  2. **Folders on ‹server›**: connects first if needed (errors show in the picker), then lists the
     folder, starting at the server's home: **Open ‹folder›**, `..`, and its subfolders, repos
     marked. Enter on a repo or on Open opens it as a project; on another folder, goes into it.
     Typing a path (`/…` or `~…`) and Enter goes there. Esc goes back, then closes.
- `list_folders { path }` → `{ path, parent, entries: [{ name, is_repo }] }`: subfolders only,
  sorted, no dot-folders; `~` and an empty path are the home folder (protocol 4).
- **Disconnect** closes that server's project tabs by detaching them (their terminals and unsaved
  edits stay on the server, 5.2), asking first if there are any, then stops the link. **Stop
  Server** asks, stops its projects' work, and shuts the server down. For This Mac it is Quit
  Server.

## 6A Staying connected (Phase 5)

### 6A.1 Links

Each host (the local daemon, each SSH or Tailscale host) has a **link**: the current connection,
plus what the client keeps across connections (the terminals and unsaved text waiting to be
picked up, 4.6, 4.7). Backends, terminals and watchers reach the server through the link, so a new
connection serves them all.

### 6A.2 Noticing a dead connection

- The reader sees the stream end (the daemon exited, `ssh` died)
- Heartbeat: the client sends `ping` every 10 seconds; when nothing at all has arrived for 30
  seconds, it closes the connection itself (a link that hangs instead of failing)
- `ssh` gets `ServerAliveInterval=15` and `ServerAliveCountMax=3`; a Tailscale connection gets TCP
  keepalive

### 6A.3 Reconnecting

The link reconnects in the background: after 1 second, then doubling up to every 30 seconds, until
it's back or the window closes. The local daemon is started again if it's gone (its terminals are
lost then; unsaved text in open tabs isn't, since the tabs still have it). Meanwhile:
- Each project on that host shows **Reconnecting to ‹host›…** (with the last error) in its status
  bar; requests fail at once with "Not connected", so a save says so and can be retried
- A terminal shows a dim `[Connection lost. Reconnecting…]` line and keeps its screen

When the link is back:
- Each terminal re-attaches with a fresh engine and the server's snapshot; one the server no
  longer has shows the exited message (Enter starts a new shell)
- Each project restarts its watcher, refreshes, sends its unsaved text again, and restarts its
  language servers
- Quit Server stops the local link from reconnecting before it shuts the daemon down

### 6A.4 Slow links and large files

- Terminal output has flow control: the server counts the output bytes queued for each
  connection, and while one has more than 2 MB waiting, the terminal pauses (the PTY isn't read,
  so the program blocks, as on a slow serial line). A connection that stays that full for 30
  seconds stops getting that terminal's output
- Uploaded file bytes are base64 in the JSON, not arrays of numbers. A Finder drop onto a remote
  project of more than 32 MB is refused with a message (the 64 MB frame limit, 4.1)
- `read_text` already refuses files over the editor's limit and diffs skip large files (scry.md
  8.1), so neither sends a huge body

## 7 Settings split

`config.toml` keeps one format (scry.md 3.5), and each side reads the keys it owns.

| Side | Keys |
|---|---|
| Client | theme, `ui_font`, `code_font`, font sizes, `vim_mode`, `soft_wrap`, key bindings |
| Server (per host) | `agent_command`, `commit_message_command`, `[lsp.*]`, `[tailscale] allow` |

---

## 8 Phases

Each phase ships on its own with tests green.

| Phase | Work | Rough size |
|---|---|---|
| 0 Spec ✅ | Promote this file's sections into the affected scry.md sections: 1.1, 1.2, 2.1, 2.8, 3.2, 3.4, Article 12 | ~200 lines |
| 1 Seam ✅ | `Backend` with an in-process implementation that calls `scry-core` directly. Move `file_ops.rs` to core. Route every call site through it. No behaviour change | ~1.5k lines changed |
| 2 Local daemon ✅ | `scry-proto`, `scry-server`, socket `Backend`. Repo, files, buffers, LSP tunnel, terminals with snapshots. Detach and attach work locally. Layout moves to the server. Steps: 2a protocol crate; 2b server with its tests; 2c the app's connection, daemon start and socket `Backend`; 2d terminal attach, buffers and layout on the server; 2e Quit Server, `--kill-server`, idle exit | ~3–4k new lines |
| 3 SSH remote ✅ | `--stdio`, host in project identity, binary upload, Linux build, version-mismatch error, Reveal in Finder disabled remotely, Finder drops uploaded. Checked with plain SSH and Tailscale SSH | ~1–1.5k lines |
| 4 Tailscale listener ✅ | 6.4: `--listen tailscale`, the per-connection check, `install-service`, `tailscale://` in the client. Tested with a fake `tailscale` CLI | ~700 lines |
| 5 Hardening ✅ | 6A: links, heartbeat, reconnect with backoff and a "Reconnecting…" status, terminal re-attach, flow control, base64 uploads | varies |

**Agreed scope:** Phases 0–3 first, which give local detach/attach and remote over SSH, with
Tailscale through Tailscale SSH. Phases 4–5 come later.

**Rough cost (estimated December 2026, within about ±50%):** Phases 0–3 add or change about
6–7k lines, roughly 25–30% of Scry's current ~25k lines. That is about 30–55M input tokens (mostly
cache reads) and about 350k output tokens over about 5 sessions. Run each phase in its own session
to keep context small, and check the real cost after Phase 1 against this estimate.

---

## 9 Verification

- `cargo test` stays green after every phase. Phase 1 changes no behaviour: run the app and
  exercise stage / commit, Explorer operations, the terminal and language servers.
- `scry-proto`: round-trip tests for every message and for the framing.
- `scry-server/tests/ssh.rs` (opt-in, `--ignored`): the same over real `ssh` to a host named by
  `SCRY_TEST_SSH`, with the server built for it: install, status after a write, a terminal and an
  unsaved buffer surviving a disconnect. Passed against a Debian x86_64 container running `sshd`,
  with the server cross-built by `cargo zigbuild`.
- `scry-server/tests/stdio.rs`: the launcher with a local shell standing in for `ssh` and a
  temporary home: the first launch uploads the server, a login banner is skipped, the daemon
  outlives the connection, and the next launch finds the binary and the unsaved buffer.
- `scry-server/tests/`: drive a server over an in-memory stream against
  `scry_core::repository::tests::temp_repo()`. Check status after a write, the `RepoChanged`
  event, stage and commit, a dirty buffer surviving a client reconnect, and a terminal snapshot
  after reconnect containing earlier output.
- Manual detach: run `claude` in a terminal, edit a file without saving, close the window and
  reopen `scry`. The same tabs, the unsaved text, and the terminal screen with `claude` still
  running all come back.
- Manual remote: a Linux x86_64 VM over `ssh://`, with plain SSH and with Tailscale SSH (the first
  connect uploads the server). Edit, save, stage, commit and run a terminal; close the window,
  reopen it, and check the remote terminal and unsaved edits are still there.
- Phase 5: `link.rs` tests reconnect after a drop, keep trying with the last error until stopped,
  and close a connection that goes silent (a fake server that answers nothing); a terminal shows
  the lost notice and re-attaches with the server's snapshot, then takes input again; a terminal
  whose client stops reading pauses `yes` with about 2 MB queued; a Finder drop over the limit is
  refused. Manual: drop Wi-Fi (or `sudo ifconfig` the interface down) during an SSH session and
  bring it back; `scry --kill-server` with the window open (a fresh daemon starts, terminals show
  the ended message).
- Phase 4: a connection from a different Tailscale user is refused. `scry-server/tests/tailscale.rs`
  runs the real listener on loopback with a fake `tailscale` CLI: the owner reaches the daemon
  (which keeps state between connections), another user is refused and told why until the
  allowlist names them, and a tagged device is refused. Still to try on a real tailnet, with
  `install-service` on macOS and Linux.

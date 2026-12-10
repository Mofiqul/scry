# Scry — Client and server — **Planned**

Scry splits into a **server** that owns the work and a **client** that is only the window. Closing
the window detaches: agents, terminals and unsaved edits keep running on the server, and any client
can attach later and pick up where you left off. The server can also run on another machine,
reached over SSH or Tailscale.

Phases 0 and 1 are built (8); the rest is not yet. Sections refer to the main spec as "scry.md
N.M". When work starts, follow the main spec's rule: update this spec (and the affected scry.md
sections) before the code.

## Contents

- [1 Purpose and decisions](#1-purpose-and-decisions)
- [2 Processes](#2-processes)
- [3 Crates](#3-crates)
- [4 Protocol](#4-protocol)
- [5 Lifecycle](#5-lifecycle)
- [6 Remote](#6-remote)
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

### 1.3 Today (for reference)

Scry is one process. `scry-app` calls `scry-core` directly on GPUI's background executor. It
spawns the terminal PTY itself (`terminal.rs`), reads and writes files itself (`file_editor.rs`,
`file_ops.rs`), and runs language servers as its own children (`lsp.rs` →
`scry_core::lsp::Client::spawn`). Closing the window kills everything.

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
| `crates/scry-server` | Binary `scry-server`. Depends on `scry-core` and `scry-proto`, not GPUI |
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
  executor. Phase 2 adds a socket implementation behind the same methods
- **Still synchronous** (called on the UI thread, as before Phase 1): `read_text`, `write_atomic`
  and `exists` (the editor's load, save and disk check), `list_dir` (opening an Explorer folder),
  `is_file` (session restore, Quick Open's pasted paths, opening a location), and
  `spawn_terminal` / `start_language_server`. Fine over a local socket; before remote (Phase 3)
  they become async, and the editor's save and conflict check change shape with buffers moving to
  the server (4.6)

---

## 4 Protocol

### 4.1 Framing

Any byte stream carries it: the local socket, SSH's stdin/stdout, or TCP. Each frame is a `u32`
length, a kind byte, then the body. Control messages are JSON (`serde_json`, already a
dependency). Terminal output and LSP tunnel data are raw bytes, so they don't pay for base64.

### 4.2 Handshake

The client sends `Hello { protocol_version, client_version }`. The server answers
`Welcome { projects, buffers, terminals, layout }`, or an error naming both versions if they don't
match. The client shows that error in a dialog.

Requests carry an id and get one response. The server also pushes events. The services are below.

### 4.3 Workspace

Open and close a project, and get or set the layout snapshot (project tabs, panes, open files),
which moves from the client's session file to the server (5.4).

### 4.4 Repo

Each request maps one-to-one onto an existing `scry-core` function:

- `status`, `contents(change)`, `commit_contents`, `index_text` (`repository.rs`, `content.rs`)
- `files`, `list_dir` (`files.rs`)
- `log`, `commit_files` (`graph.rs`)
- `stage`, `unstage`, `discard`, `commit`, `push` (`ops.rs`)
- `commit_message` (`commit_message.rs`)

Event: `RepoChanged(paths)`, from `RepoWatcher`.

### 4.5 Files

`read`, `write_atomic`, `stat`, create / rename / move / copy / trash (the `file_ops.rs` set), and
`upload` for Finder drops onto a remote tree (this replaces `copy_external` for remote projects).

### 4.6 Buffers

- `buffer_update { path, version, text }`: the client's latest unsaved text
- `buffer_saved`, `buffer_discarded`: the buffer is clean again

The server keeps each dirty buffer and returns them all in `Welcome`, so a client that attaches
reopens those tabs with the unsaved text.

### 4.7 Terminals

- Requests: `spawn { root, size, command }` → id; `input(bytes)`; `resize`; `kill`
- Events: `output(bytes)`, `title`, `exited`

The server owns each PTY and feeds its output into its own **ghostty-vt `Terminal` mirror**. When a
client attaches, the server sends a snapshot made with `ghostty_vt::fmt::Formatter` in `Format::Vt`
with the modes, cursor, style, scrolling-region and kitty-keyboard extras, then streams live
output. The client's own ghostty-vt replays the snapshot and draws as it does today. Keys are still
encoded on the client, whose engine sees the same stream and so has the same modes.

### 4.8 Language servers

`lsp_start { language }` returns a channel id, and raw JSON-RPC bytes then flow through the tunnel
both ways. The client keeps all of `app/lsp.rs` and builds its `Client` with the existing
`scry_core::lsp::Client::connect(reader, writer)` over the tunnel. Server discovery
(`lsp/servers.rs`, scry.md 11.1) runs on the server, so it finds the servers installed on that
machine.

---

## 5 Lifecycle

### 5.1 Starting

`scry` connects to the daemon socket `~/.config/scry/server.sock` (mode 0600). If nothing answers,
it starts `scry-server --daemon` detached and connects. The single-instance hand-off in `ipc.rs`
(scry.md 3.2) stays as it is, for windows.

### 5.2 Detach and quit

- Closing the window **detaches**. The server keeps running.
- **Quit Server** (app menu) or `scry --kill-server` stops it. It asks first if terminals are still
  running or buffers are dirty.
- A server with no clients, no terminals and no dirty buffers exits after an idle timeout.

### 5.3 Development builds

Debug builds use `server-dev.sock` and start the `scry-server` from the same build, so developing
Scry with Scry (scry.md 3.3) still works.

### 5.4 Session

The workspace layout and dirty buffers live on the server, per host. The client's session file
(scry.md 3.4) keeps only client things: the window position and which hosts were open.

---

## 6 Remote

### 6.1 Project identity

A project is `(host, path)`. Open one with `scry ssh://user@host/path`. Project tabs show the host,
and the client's session remembers it.

### 6.2 SSH

The client runs `ssh -T host scry-server --stdio`, using the user's SSH config and agent. If
`scry-server --version` is missing or doesn't match, the client uploads the matching binary from
its app bundle to `~/.scry/bin/scry-server-<version>` and tries again. The remote `--stdio`
process connects to that host's daemon, starting it if needed, so detach works remotely too.

### 6.3 Tailscale via Tailscale SSH

Tailscale SSH is ordinary `ssh` from the client's side, so 6.2 covers it with no extra code. This
is the first Tailscale path.

### 6.4 Native Tailscale listener — later

`scry-server --listen tailscale` binds only to the machine's tailnet address (from `tailscale ip`).
WireGuard encrypts the connection. Each connection is allowed only if `tailscale whois --json
<peer>` names the same Tailscale user as the server's owner, or one on an allowlist in the server's
`config.toml`. There is no TLS and no token. The server must already be running;
`scry-server install-service` writes a launchd or systemd unit. Open with
`scry tailscale://machine/path`.

### 6.5 Builds

`scripts/bundle.sh` also builds `scry-server` for `aarch64-apple-darwin`, `x86_64-apple-darwin`
and `x86_64-unknown-linux-gnu`, and puts them in the app bundle for upload. Linux needs nothing
new from `notify` (inotify), `portable-pty` or `trash` (freedesktop). The Apple git-shim handling
in `git.rs` and `programs.rs` is gated to macOS.

---

## 7 Settings split

`config.toml` keeps one format (scry.md 3.5), and each side reads the keys it owns.

| Side | Keys |
|---|---|
| Client | theme, `ui_font`, `code_font`, font sizes, `vim_mode`, `soft_wrap`, key bindings |
| Server (per host) | `agent_command`, `commit_message_command`, `[lsp.*]` |

---

## 8 Phases

Each phase ships on its own with tests green.

| Phase | Work | Rough size |
|---|---|---|
| 0 Spec ✅ | Promote this file's sections into the affected scry.md sections: 1.1, 1.2, 2.1, 2.8, 3.2, 3.4, Article 12 | ~200 lines |
| 1 Seam ✅ | `Backend` with an in-process implementation that calls `scry-core` directly. Move `file_ops.rs` to core. Route every call site through it. No behaviour change | ~1.5k lines changed |
| 2 Local daemon | `scry-proto`, `scry-server`, socket `Backend`. Repo, files, buffers, LSP tunnel, terminals with snapshots. Detach and attach work locally. Layout moves to the server | ~3–4k new lines |
| 3 SSH remote | `--stdio`, host in project identity, binary upload, Linux build, version-mismatch error, Reveal in Finder disabled remotely, Finder drops uploaded. Checked with plain SSH and Tailscale SSH | ~1–1.5k lines |
| 4 Tailscale listener | 6.4 | ~700 lines |
| 5 Hardening | Reconnect with backoff and a "Reconnecting…" status, large files and slow links | varies |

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
- Phase 4: a connection from a different Tailscale user is refused.

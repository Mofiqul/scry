# Mobile clients plan (iOS and Android): saved for later

On hold: other work comes first. Every plan until then must keep these clients possible (no
GPUI in shared logic, `scry-proto` buildable without desktop-only dependencies, protocol changes
that suit a watching or often-reconnecting client).

## Context

Scry is a server plus clients. The server owns the repos, unsaved buffers, terminals and agent
threads, including the agents' commands. The phone's main job: check on agents and steer them
while away from the desk. That means seeing what they did, answering permission questions,
approving plans, sending prompts, and watching or typing into terminals.

What already makes this practical:
- **Protocol:** small framed JSON over a byte stream (`scry-proto`, client-server.md 4.1). A
  client of another protocol version is refused at the handshake (4.2).
- **Network and login:** the native Tailscale listener (client-server.md 6.4, port 7319) accepts
  the user's own Tailscale devices.
- **Agents:** the threads live on the server, and each client rebuilds a transcript from the same
  `Change`s (`scry-core/src/transcript.rs`).
- **Terminals:** they live on the server with a mirror for reattaching (4.7).

GPUI doesn't run on iOS or Android, so the plan is **a shared Rust client core plus native UIs**:
SwiftUI on iOS, Jetpack Compose on Android. The Rust core holds the protocol, reconnecting,
transcript folding and the terminal engine, exposed to Swift and Kotlin through UniFFI.

## Scope (v1 = companion, not an editor)

- **Servers:** pick a machine, then a project on it.
- **Agent threads:** list them with status, read transcripts (markdown, tool calls with diffs,
  plans), send prompts, answer permissions, approve or edit plans, Stop or Continue, start a new
  thread. Command previews appear as terminal snippets.
- **Terminals:** list, attach, watch, scroll and type, with a key bar for Esc, Ctrl, Tab and the
  arrows.
- **Review:** read-only changed files and diffs.
- **Not in v1:** editing, LSP, the Explorer, commits, the Graph, push notifications (M6).

## Phases

- **M0: spec.**
  - A new Article "Mobile clients" in `specs/scry.md`.
  - Section 6.7 "Mobile" in `specs/client-server.md`.
  - A Phases row.
- **M1: make `scry-proto` buildable for phones.**
  - A default-on `host` feature on `scry-core` gates tree-sitter, `portable-pty`, `notify`,
    `trash` and the pty code.
  - `scry-proto` uses `default-features = false`.
  - Check: build for `aarch64-apple-ios` and `aarch64-linux-android`.
- **M2: a `scry-client` crate**, shared by the desktop app and mobile.
  - Move `scry-app/src/connection.rs` and `link.rs` into it; both are already GPUI-free.
  - Mobile uses TCP or SSH transports only.
  - **Protocol 8:** `terminal_attach { id, resize }` and a `terminal_size` event, so a watching
    phone doesn't resize the shared PTY.
- **M3: a `scry-mobile` FFI crate (UniFFI).**
  - API: `connect`, `projects()`, `threads(root)`, `terminals(root)`.
  - A `ThreadHandle` that sends out view models.
  - A `TerminalHandle` that runs libghostty-vt in Rust and sends out styled rows.
  - Build scripts for an xcframework and an AAR.
  - Start with a spike: cross-build libghostty-vt (Zig) for iOS, the iOS simulator and Android.
- **M4: iOS app** (`mobile/ios`, SwiftUI).
  - Screens: servers, then projects, then tabs for Agents, Terminals and Changes.
  - The terminal is painted with Core Text and has a key accessory bar.
- **M5: Android app** (`mobile/android`, Compose). The same screens, with the terminal painted on
  a `Canvas`.
- **M6 (later): notifications.** These need APNs or FCM keys, or a relay.

## Connecting (lessons from Rex, superlogical.com/rex)

Rex is built like Scry: libghostty, a server that owns sessions, and a native client per
platform. Its phone connects three ways:
- **Pairing through Rex's relays:** both sides connect out, then switch to a direct connection
  when the network allows, end-to-end encrypted.
- **Tailscale built into the app.**
- **SSH with existing credentials:** their recommended way to start.

For Scry:
- **SSH from the phone:** use `russh` in `scry-mobile` to run the existing
  `scry-server --stdio` relay.
- **Built-in Tailscale:** link Tailscale's library into the apps instead of requiring the
  Tailscale app.
- **Relay and pairing:** at most a later phase.

## Verification (when built)

- **Rust:** `scry-client` tests against the in-process `Server` (the
  `scry-server/tests/common` harness).
- **Builds:** cross-builds for iOS and Android.
- **FFI:** UniFFI test harnesses.
- **Manual:** a phone on the tailnet watches a live thread, approves a plan, and attaches to the
  desktop's terminal without resizing it.
- **Android emulator:** add a dev-only `--listen tcp 127.0.0.1:7319`.

## Effort (rough)

| Phase | Work |
|---|---|
| M1 + M2 | 2–4 days |
| M3 | 1–2 weeks |
| M4 iOS | 3–5 weeks |
| M5 Android | 3–4 weeks |

## Open questions

1. Is the v1 scope right?
2. Which platform first?
3. Which connection methods first?
4. Are push notifications needed in v1?

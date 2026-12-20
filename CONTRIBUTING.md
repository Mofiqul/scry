# Contributing to Scry

Thanks for helping. This page covers building Scry from source, running it while you work on it,
and the rules the code follows. For how the code is organised, read
[docs/architecture.md](docs/architecture.md).

## Requirements

- **macOS 13+** for the app. The server also builds for Linux x86_64
- **Rust** through rustup. [`rust-toolchain.toml`](rust-toolchain.toml) pins the version
  (1.100.1), and rustup installs it automatically
- **git** on `PATH`
- Network access on the first build, to download Ghostty's prebuilt `libghostty-vt` (checked
  against pinned SHA-256s). Neither Zig nor Xcode's Metal toolchain is needed for the app
- Optional: **Zig 0.17** and `cargo zigbuild`, only to build the Linux server

## Run from source

```sh
cargo run -p scry-app -- /path/to/repo   # debug build (dependencies are optimised, so it's smooth)
cargo test --workspace                   # unit and server tests
cargo test -p scry-core                  # just the core logic
```

**Debug builds are a separate instance.** A `cargo run` build has its own sockets, session and
server, and shows a `DEV` badge in the title bar, so you can develop Scry inside your installed
Scry. Its files use `-dev` names (`session-dev.toml`, `server-dev.sock`, …), and it shares your
`config.toml`.

**Restart the dev server after a rebuild.** The background server keeps running from the old
build until you stop it:

```sh
scry --kill-server      # or Scry → Quit Server
```

## Build the app

```sh
scripts/bundle.sh             # build/Scry.app (release, icon, Info.plist, ad-hoc signed)
scripts/bundle.sh --install   # ...and copy it to /Applications
scripts/install-cli.sh        # link `scry` into /usr/local/bin
```

`bundle.sh` also builds `scry-server` for `aarch64-apple-darwin`, `x86_64-apple-darwin` and
`x86_64-unknown-linux-gnu` into `Contents/Resources/servers/`, for upload to SSH hosts. A target
whose toolchain is missing (Linux needs Zig) is skipped with a warning. In a Linux container on
Apple silicon, cross-compile from a native arm64 container: Zig crashes under Rosetta.

## How the code is written

- **Put logic in `scry-core`** whenever it doesn't need GPUI, and unit-test it there
- **Go through `Backend`.** Views never touch the disk or start processes themselves. A new
  server call is a `scry-proto` message, a handler in `scry-server`, and a `Backend` method with
  both the socket and in-process paths. Bump `PROTOCOL_VERSION` when messages change
- **Never block the UI thread.** Requests, disk access and diffing belong on the background
  executor (`cx.background_executor().spawn(...)`), with results posted back through `cx.spawn`
- **No GPL dependencies.** Nothing from Zed's `editor`, `vim` or `terminal` crates. See
  [Design constraints](docs/architecture.md#design-constraints)
- **GPUI is pre-1.0.** `gpui-pre`, `gpui-kit` and `ghostty-vt` are pinned with `=`. Upgrade them
  deliberately and together
- **Debug builds are fast enough.** Dependencies build at `opt-level = 3` and Scry at `1`, so
  scrolling stays smooth without a release build
- **Regenerate the file icons** with `scripts/gen-file-icons.py` (it needs a VS Code checkout)

## Documentation

When you change behaviour a user can see, update the matching page:

| Change | Page |
|---|---|
| a feature | [docs/user-guide.md](docs/user-guide.md) |
| a setting in `config.toml` | [docs/configuration.md](docs/configuration.md) |
| a key binding | [docs/keyboard-shortcuts.md](docs/keyboard-shortcuts.md) |
| SSH, Tailscale or the server | [docs/remote.md](docs/remote.md) |
| install steps | [docs/installation.md](docs/installation.md) |
| crates, modules, data flow | [docs/architecture.md](docs/architecture.md) |

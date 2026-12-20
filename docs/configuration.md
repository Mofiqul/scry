# Configuration

Scry works without any configuration. Everything on this page is optional: change only what you
want to change.

- [The config file](#the-config-file)
- [A full example](#a-full-example)
- [General settings](#general-settings)
- [Fonts](#fonts)
- [Colour themes](#colour-themes)
- [Language servers](#language-servers)
- [Agents](#agents)
- [Extensions](#extensions)
- [Tailscale](#tailscale)
- [Remote projects: which machine reads what](#remote-projects-which-machine-reads-what)
- [Other files Scry keeps](#other-files-scry-keeps)

---

## The config file

Settings live in one TOML file:

```
~/.config/scry/config.toml
```

If `$XDG_CONFIG_HOME` is set (to an absolute path), Scry uses `$XDG_CONFIG_HOME/scry/config.toml`
instead. When the file is missing, Scry uses the defaults.

**Changes apply as soon as you save.** Scry watches the file, and the status bar says *Reloaded
config.toml*. You don't need to restart, except for `font_thicken`.

**Mistakes don't break anything.** If a save contains an error (a typo in a key name, a wrong
type, a value out of range), Scry keeps the settings it already has and shows the error in the
status bar. Fix the file, save again, and it applies.

You can open the file in Scry itself: press ⌘P and paste `~/.config/scry/config.toml`.

---

## A full example

Every key, set to its default or to a typical value:

```toml
# ── General ─────────────────────────────────────────────
vim_mode = true                       # vim keys in editors, diffs and lists
soft_wrap = true                      # wrap long lines in file panes
animations = true                     # panes and tabs glide instead of jumping
agent_command = "claude"              # run in each project's first terminal
commit_message_command = "claude -p"  # used by ✨ Generate Commit Message

# ── Fonts ───────────────────────────────────────────────
ui_font = "SF Pro"                    # sidebar, tabs, status bar
code_font = "Menlo"                   # editor, diffs, terminal
symbol_font = "Symbols Nerd Font"     # icons your code font doesn't have
code_font_size = 12                   # 8–32
terminal_font_size = 12               # 8–32
terminal_line_spacing = 1.0           # 1–2
font_thicken = false                  # macOS font smoothing (needs a restart)

# ── Theme ───────────────────────────────────────────────
[theme]                               # follow the system's light / dark mode
dark = "Scry Dark"
light = "Scry Light"

# ── Language servers ────────────────────────────────────
[lsp.rust]
command = "rust-analyzer"
args = []
enabled = true

# ── Agents ──────────────────────────────────────────────
[[agents]]
name = "Gemini"
command = "gemini"
args = ["--experimental-acp"]
env = { GEMINI_MODEL = "gemini-2.5-pro" }

# ── Extensions ──────────────────────────────────────────
[extensions]
vim = true

# ── Tailscale (on a machine you connect to) ─────────────
[tailscale]
allow = ["alice@example.com"]
```

---

## General settings

| Key | Type | Default | What it does |
|---|---|---|---|
| `vim_mode` | true / false | `true` | Turns vim keys on or off in file panes, diffs, the Source Control list, the Explorer, Search and Problems. The terminal always gets plain keys. This setting is the same as `[extensions] vim = …` |
| `soft_wrap` | true / false | `true` | Wraps long lines at the edge of the editor, like VS Code's word wrap. Applies to open files when you save the config |
| `animations` | true / false | `true` | Panes and tabs slide to their new places. With `false`, every change is instant. Scry also turns animation off when macOS **Reduce Motion** is on (System Settings → Accessibility → Display) |
| `agent_command` | text | none | A command to run in the first terminal of every project you open, such as `"claude"` or `"codex"`. It runs in your login shell with your normal setup, and when it ends the terminal stays open as a normal shell |
| `commit_message_command` | text | `"claude -p"` if `claude` is installed | The command behind **✨ Generate Commit Message**. Scry sends it instructions and the staged diff (up to 200 KB) on standard input, and uses the first line it prints. The command is split like a shell command but never run through a shell |

### Examples

Start Codex in every new project:

```toml
agent_command = "codex"
```

Use a different model to write commit messages:

```toml
commit_message_command = "claude -p --model claude-haiku-5-5"
```

Turn off vim and wrapping:

```toml
vim_mode = false
soft_wrap = false
```

---

## Fonts

| Key | Type | Default | Used for |
|---|---|---|---|
| `ui_font` | font name | the system font (SF Pro) | the side pane, tabs, status bar and menus |
| `code_font` | font name | Menlo | the editor, diffs, terminal and vim command line |
| `symbol_font` | font name | Symbols Nerd Font (bundled) | icons the code font doesn't have, like the Nerd Font icons in shell prompts and Neovim status lines |
| `code_font_size` | number, 8–32 | `12` | text in file panes and diffs |
| `terminal_font_size` | number, 8–32 | `12` | text in terminals |
| `terminal_line_spacing` | number, 1–2 | `1` | the height of a terminal row, as a multiple of the font's height |
| `font_thicken` | true / false | `false` | lets macOS thicken text strokes, as most Mac apps do. Off, text is drawn thinner and sharper, the way Ghostty and iTerm2 draw it. **Needs a restart** |

Notes:

- Sizes may have decimals (`13.5`). A size outside the allowed range is an error, and Scry keeps
  your previous settings
- If a font isn't installed, Scry uses the default for that slot and says so in the status bar
- `terminal_line_spacing = 1.24` matches Ghostty's popular `adjust-cell-height = 24%`
- You don't need a Nerd Font as your code font. Scry bundles the icon font and uses it for any
  icon your code font lacks

Example:

```toml
code_font = "JetBrains Mono"
code_font_size = 13
terminal_font_size = 13
terminal_line_spacing = 1.2
```

---

## Colour themes

Scry ships with **Scry Dark** and **Scry Light**, which are VS Code's 2026 themes. By default Scry
follows the system appearance and switches between them when macOS changes between light and
dark.

### Picking a theme

Press **⌘K ⌘T** (or **Scry → Settings → Color Theme…**). As you move through the list, each theme
is shown live. Press **Enter** to keep the one you're on, or **Esc** to go back. Scry writes your
choice into `config.toml` and keeps your comments and layout.

### Setting it in the file

One theme, always:

```toml
theme = "Scry Dark"
```

A theme for each appearance, following the system:

```toml
[theme]
dark = "Tokyo Night"
light = "Scry Light"
```

If you leave out `dark` or `light`, that side uses the built-in theme.

### Adding themes

Put theme files in:

```
~/.config/scry/themes/
```

Scry reads two kinds:

- **VS Code colour themes** (`.json`). Copy the file from a VS Code extension's `themes/` folder
  and it works as it is: its UI colours, its syntax colours and its terminal colours. A theme
  without a `name` takes its file name
- **Scry themes** (`.toml`), described below

Saving a theme file applies it at once, as with `config.toml`. If two themes have the same name,
the one in your folder wins over the built-in.

### Writing a Scry theme

A Scry theme is a list of named colours. Only `name` and `appearance` are required. Any colour you
leave out comes from the theme named in `extends`, or from the built-in theme of the same
appearance, so a theme can be just a few lines:

```toml
name = "My Dark"
appearance = "dark"          # "dark" or "light"
extends = "Scry Dark"        # optional: another theme by name (a VS Code one works too)

[ui]
editor = "#101418"
side_bar = "#151a20"
focus_border = "#5ea1ff"

[syntax]
keyword = "#c792ea"
string = "#c3e88d"
comment = "#5c6773"

[terminal]
background = "#101418"
foreground = "#d0d0d0"
```

Colours are `"#rrggbb"` or `"#rrggbbaa"`. The tables are:

| Table | What it colours |
|---|---|
| `[ui]` | backgrounds, text, borders, tabs, lists, inputs, buttons, badges, the status bar, links and highlights |
| `[syntax]` | code: `keyword`, `string`, `comment`, `function`, `type`, `number`, `constant`, … |
| `[terminal]` | the 16 ANSI colours (`black` … `bright_white`), `background`, `foreground`, `cursor`, `selection` |
| `[diff]` | added and removed lines and words, the gutter, the `+n` / `−n` badges |
| `[git]` | file colours for modified, added, deleted and conflicted files |
| `[diagnostics]` | `error`, `warning`, `info`, `hint` |
| `[vim]` | the mode badge colours, cursor and selection |

For the full list of keys, open the built-in theme:
[`crates/scry-core/themes/scry-dark.toml`](../crates/scry-core/themes/scry-dark.toml). Unknown keys
and colours that don't parse are reported in the status bar and skipped. The rest of the theme
still applies.

---

## Language servers

Scry gives you diagnostics, completion, hover, go to definition, code actions and rename through
language servers. **It never downloads anything.** It finds servers you already have, in this
order:

1. Your `config.toml` (`[lsp.<language>]`, below)
2. Your `PATH`, plus the usual places a Finder-launched app misses: `~/.cargo/bin`, `~/go/bin`
   and Homebrew. Scry checks that each program actually runs, so a rustup stub without
   rust-analyzer installed is skipped
3. Servers bundled inside your installed **VS Code**, **VS Code Insiders** or **Cursor**
   extensions, newest first. For example, if you have the rust-analyzer extension in VS Code,
   Scry uses its server

The servers it looks for:

| Language | Server |
|---|---|
| Rust | `rust-analyzer` |
| TypeScript, JavaScript, TSX, JSX | `typescript-language-server --stdio` |
| Python | `pyright-langserver --stdio`, otherwise `pylsp` |
| Go | `gopls` |
| C | `clangd` |

If no server is found, or one crashes twice, the status bar says so.

### Changing a server

Add a table named after the language:

```toml
[lsp.python]
command = "pylsp"            # a program on PATH, a full path, or a whole command line
args = []

[lsp.rust]
command = "/opt/rust-analyzer/bin/rust-analyzer"

[lsp.typescript]
enabled = false              # turn the server off for this language
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `command` | text | found automatically | the program to run: a name on `PATH`, a path, or a command line with arguments |
| `args` | list of text | `[]` | extra arguments |
| `enabled` | true / false | `true` | `false` turns language features off for this language |

You can give a server to any language Scry highlights, not only the ones in the table above.
Language names are lowercase: `rust`, `typescript`, `javascript`, `python`, `go`, `c`, and so on.

---

## Agents

> The native agent panel is turned off for now. Agents work best in a terminal pane, where you can
> run any of them (`claude`, `codex`, `gemini`, `aider`, …) and use `agent_command` to start one
> automatically. The setting below is kept so your config keeps working when the panel returns.

`[[agents]]` adds an agent that speaks the
[Agent Client Protocol](https://agentclientprotocol.com) to the agent panel. Scry finds Claude,
Codex, OpenCode, Copilot and pi by itself; use this for others.

```toml
[[agents]]
name = "Gemini"
command = "gemini"                         # a program on PATH, or a path
args = ["--experimental-acp"]
env = { GEMINI_MODEL = "gemini-2.5-pro" }  # extra environment variables
```

| Key | Type | Required | Meaning |
|---|---|---|---|
| `name` | text | yes | the name shown in the panel. Using a built-in agent's name replaces that agent |
| `command` | text | yes | the program to start |
| `args` | list of text | no | its arguments |
| `env` | table | no | environment variables to set for it |

Repeat the `[[agents]]` block for each agent.

---

## Extensions

Extensions add features to Scry. They are small WebAssembly programs that run sandboxed and use
no CPU while you aren't typing. Vim mode is one, built in. Every extension is on unless you turn it
off:

```toml
[extensions]
vim = false              # turn an extension off
```

Some extensions take settings. Use a table, where `enabled` turns it on or off and the other keys
are the extension's own settings:

```toml
[extensions.my-linter]
enabled = true
level = 2
```

Your own extensions go in `~/.config/scry/extensions/<id>/`. Each is a folder with an
`extension.toml` and the compiled `.wasm` file. An extension with the same id as a built-in one
replaces it. If an extension fails to load, the status bar says why and the others load as usual.

---

## Tailscale

This section is only for a machine you want to **connect to** over Tailscale. It is the machine
running `scry-server install-service`; see [Remote projects](remote.md#over-tailscale).

By default only your own Tailscale user can connect. To let other people in, list their Tailscale
login names:

```toml
[tailscale]
allow = ["alice@example.com", "bob@github"]
```

Scry reads the list for every new connection, so changes apply at once. Tagged devices are never
allowed, whatever the list says.

---

## Remote projects: which machine reads what

When you work on another machine, each `config.toml` controls a different set of things:

| Read from **your Mac** | Read from **the remote machine** |
|---|---|
| theme, fonts, font sizes, `vim_mode`, `soft_wrap`, `animations` | `agent_command`, `commit_message_command`, `[lsp.*]`, `[[agents]]`, `[tailscale]` |

So the look follows you, and the tools are the ones installed where the code is.

---

## Other files Scry keeps

Scry keeps a few more files next to `config.toml`. You don't need to edit them.

| File | What it holds |
|---|---|
| `themes/` | your colour themes |
| `extensions/` | your extensions |
| `session.toml` | the window's position and which machines were open |
| `layout.toml` | every project's tabs and panes, so they come back after a restart |
| `servers.toml` | saved remote servers and recently opened folders |
| `scry.sock` | lets a second `scry` command hand its folders to the open window |
| `server.sock` | the connection to the background server |

Development builds (`cargo run`) use their own copies with `-dev` in the name
(`session-dev.toml`, `servers-dev.toml`, `scry-dev.sock`, `server-dev.sock`) so they don't touch your
everyday setup. They share the same `config.toml`.

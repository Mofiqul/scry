# Scry

Scry is a lightweight, real-time Git source-control viewer (with VS Code's basic stage, discard
and commit actions) that monitors your repositories for
live changes made by you or your AI coding agents. It looks like VS Code's Source Control view,
shows side-by-side and inline diffs outside your editor, and lets you jump straight into any file
using your preferred editor with a single click.

## Expectations

- Must look like VS Code's Source Control view (see Look and feel), using the UI mockup layout
- List changed files in a sidebar with git status letter and color, grouped as
  Staged / Changes / Merge Changes
- View inline and side-by-side diffs of the selected file (switchable), with syntax and
  word-level highlights
- When a project opens, its first changed file is selected so a diff shows right away
- Update live (within ~200 ms) as files change on disk or in the git index; rows of files that just
  changed flash briefly (an accent highlight fading over ~1.2 s)
- Open the selected file in your editor of choice by click or keybind, at the current line
- Source control actions, like VS Code's Source Control view:
  - Commit box at the top of the file list: a message field (placeholder
    `Message (⌘Enter to commit on "<branch>")`) and a full-width blue Commit button; ⌘Enter in the
    field also commits. Empty message: nothing happens but a status-bar hint. Nothing staged but
    changes present: ask "Stage all your changes and commit them directly?" (stages everything,
    untracked included). Commits run git's hooks in the background; failures show git's output in
    a dialog; success clears the message and shows the new commit's short id
  - The Commit button is a split button; its chevron opens a menu: Commit, Commit (Amend),
    Commit & Push
    - Amend rewrites the last commit with what's staged; an empty message keeps the old one. If the
      last commit is already pushed, ask first (the next push would need `--force`). Nothing to
      amend before the first commit
    - Commit & Push pushes after a successful commit; a branch without an upstream is published to
      `origin` (or the only remote) with `--set-upstream`. Git never prompts (no terminal): a
      failed push shows git's message, the commit stays
  - Row actions on hover (and on the selected row), right of the name: open file, then
    - Changes: discard, stage (`+`)
    - Staged Changes: unstage (`−`)
    - Merge Changes: stage (marks the conflict resolved)
  - The same actions on group headers (for every file in the group) and, in the tree view, on
    folders (for the files under them)
  - Discard always asks first, naming the file (or the count). Tracked files are restored from the
    index; untracked files are moved to the Trash (never deleted outright)
  - Paths go to git literally (`--literal-pathspecs`); the list refreshes right after each action
  - Keys in the file list: Space on a file stages it (unstages in Staged Changes; on a header or
    folder it still collapses), `d` (vim) or ⌘⌫ discards the selected file, group or folder (with
    the same confirmation), ⌘Enter commits (the message field gets focus if it's empty)
- Support tabs: each tab opens one project (git repo)
  - Open via folder picker, drag and drop, or `scry <path>...` from the CLI
  - `scry <path>` while running adds a tab to the open window (single instance)
  - Background tabs show when their repo has new changes
  - Open tabs are restored on relaunch
- AI agent panel: a tabbed terminal on the right of each project tab
  - Starts in the repo root; run any agent in it (claude, codex, aider, ...)
  - Each project tab has its own terminals, kept alive when you switch tabs
  - Optional startup command (`agent_command = "claude"`): the shell runs it with your interactive
    setup (`$SHELL -l -i -c '<cmd>; exec $SHELL -l'`) and stays open as a normal shell afterwards
  - The panel's top row is a tab bar: one tab per terminal, titled like VS Code's
    `${process}`: the terminal's foreground process (`zsh` at the prompt, `claude`, `nvim`,
    `cargo` while they run; checked twice a second), falling back to the program's window title
    and then the shell's name once it has exited. Terminal editor tabs keep their file label; a `+` at the right opens a new login shell in the repo root.
    Tabs close with their `×` (the last one reopens a fresh agent shell); restart and clear act on
    the active tab. When the shell exits, Enter restarts it
  - Full terminal support: colors, mouse, scrollback, copy/paste, resize
    - Drag to select (⌥ for a rectangle), double-click a word, triple-click a line, ⌘A all; ⌘C
      copies with soft-wrapped lines joined; ⌘V pastes (bracketed when the program asks)
    - Programs that track the mouse (vim, htop, agents) get clicks and the wheel in their own
      protocol; hold Shift to select instead. Full-screen programs without mouse support get
      arrow keys from the wheel; otherwise the wheel scrolls the scrollback
- Vim mode: vim-style keys across the file list and the diff view (the diff stays read-only)
  - Motions: `hjkl`, `w b e`, `0 ^ $`, `gg G`, `{ }`, `Ctrl-d/u/f/b`, counts (`5j`)
  - Search: `/ ?`, `n N`, `* #`
  - Visual: `v V ⌃v` (characters, lines, block), `y` copies to the system clipboard
  - Diff: `]c [c` next/previous change (with counts), `zo`/`za` open the fold under the cursor,
    `zc`/`zM` fold everything again, `zR` open all folds, `Enter`/`o` open the file at the cursor
    line in your editor, `yy` copies lines, `Ctrl-w h/l` moves the cursor to the other side in
    side-by-side mode
  - The cursor is a block on the active side, with the current line's number highlighted; it dims
    when the diff doesn't have focus. Search is smart-case and literal (not regex)
  - File list: `j k gg G`, `/` filter, `Tab` switches focus between list and diff
  - Commands: `:inline`, `:split`, `:q`, `:tabnext`/`:tabprev`, `:{line}`
  - Mode indicator (NORMAL / VISUAL / SEARCH / COMMAND) in the status bar (see UI mockup)
  - Vim keys are off in the terminal panel, which gets all keys
  - Can be switched off in config (`vim_mode = false`) to use plain arrow/mouse navigation
  - To edit files with vim, set `editor` to nvim and it opens in the built-in terminal

## Constraints

- Native desktop app with a GPU-rendered UI (GPUI: Metal on macOS)
- No web technology: no webview, Electron, Tauri, HTML/CSS/JS, or Monaco
- No GPL dependencies (so no code from Zed's `editor`, `vim` or `terminal` crates; GPUI itself is
  Apache-2.0)
- Lightweight: small binary, near 0% CPU when idle, fast startup
- macOS first; keep the code portable so Linux and Windows can follow without a rewrite

## Tech stack

- Language: Rust (stable), Cargo workspace
  - `crates/scry-core`: no UI (git, status, diff, watching, config, vim engine), unit-tested with `cargo test`
  - `crates/scry-app`: the GPUI application
- UI: GPUI Kit (`gpui-component` 0.12, Longbridge, Apache-2.0) on `gpui-pre` 0.3.15 (a crates.io
  snapshot of Zed's GPUI, Apache-2.0), versions pinned exactly. gpui-component supplies the code
  editor (section 2); Scry still draws its own VS Code-style chrome (tabs, cards, lists, diff,
  terminal), with gpui-component's theme mapped to Scry's colors
  - Window: one window holds many project tabs; transparent titlebar with the traffic lights inside
    Scry's own title bar (like VS Code's custom title bar on macOS)
  - Layout: title bar holding the project tabs, then the active tab's three resizable pane cards
    (files | diff | agent) and status bar
  - Diff view: custom GPUI element drawing only visible rows (virtualized list)
- Git: `git` CLI (`status --porcelain=v2 -z`, `show`, `rev-parse`). The binary is found once: a
  git on PATH is used as-is, except Apple's `/usr/bin/git` shim, which is swapped for the Xcode git
  it points to (`xcrun --find git`): faster per call, and the shim is occasionally killed when many
  start at once
- File watching: `notify` + `notify-debouncer-full` (~100 ms, no file-id cache) on the worktree
  and the git directory; gitignored paths filtered with one `git check-ignore --stdin` per batch;
  in the git directory only the index, HEAD, refs and merge/rebase state count
- Diff: `imara-diff` (line, histogram), `similar` (word-level within changed line pairs)
- Syntax highlighting: tree-sitter + `tree-sitter-highlight`, whole-file highlighting of both sides
  (computed in the background with the diff), the 2026 themes' token colors. Bundled grammars:
  Rust, JavaScript/JSX, TypeScript/TSX, Python, Go, JSON, TOML, YAML, Bash, CSS, HTML, C, Markdown
  (`tree-sitter-md`, the same 0.5 GPUI Kit uses). Other files show uncolored. Markdown injects its
  inline grammar (emphasis, code spans, links) and highlights fenced code blocks in their language
  (both injections include child nodes, so the injected parser sees the whole text);
  other injections (e.g. `<script>` in HTML) aren't highlighted yet.
  tree-sitter 0.26, the same version GPUI Kit's editor uses (tree-sitter links a native library,
  so the app can hold only one version)
- Terminal: libghostty-vt (Ghostty's terminal core, MIT, stable 1.0 C ABI) via the `ghostty-vt`
  crate, which links Ghostty's official prebuilt libghostty-vt 1.0.1 (downloaded at build time from
  release.files.ghostty.org and checked against pinned SHA-256s; no Zig needed on macOS).
  `TERM=xterm-ghostty` with Ghostty's terminfo, VS Code's terminal ANSI colors
  - Provides VT parsing, screen state, scrollback, and key/mouse encoding (incl. Kitty keyboard protocol)
  - PTY: `portable-pty` (MIT, from WezTerm), since libghostty-vt doesn't spawn processes
  - Our own GPUI terminal element drawing libghostty-vt's render state
  - Known gaps in libghostty-vt today: Kitty graphics and OSC 52 clipboard; not needed for v1
- CLI: `scry <path>...` opens tabs; `scry --new-instance` skips the hand-off and keeps no session
  (a throwaway window that never touches the saved tabs).
- Developing Scry with Scry: debug builds (`cargo run`) are their own instance next to the
  installed app: socket `scry-dev.sock`, session `session-dev.toml` (same folder, same
  `config.toml`), and a `DEV` badge in the title bar. A second `cargo run` hands off to the dev
  window like the release app does to its own
  Single instance: a second `scry` sends its paths over a Unix socket (`~/.config/scry/scry.sock`,
  or a short name in the temp folder when that path is too long for a socket) to the running app,
  which opens or focuses the tabs and comes to the front, then exits. A socket left by a crash is
  replaced
- Session: `~/.config/scry/session.toml` keeps the open tabs, the active tab, each tab's layout
  (pane widths, which panes are shown, diff mode) and the window position. Saved half a second
  after changes and when the window closes; written atomically. On launch the saved tabs reopen
  (folders that are gone are skipped), then any paths from the command line are added
- Config and session: TOML (`serde` + `toml`) in `~/.config/scry/` (`config.toml`, `session.toml`)
  - `config.toml` is watched: saving it applies the settings right away ("Reloaded config.toml" in
    the status bar); a broken save keeps the current settings and shows the error
  - `config.toml` keys: `editor` (preset: code, cursor, zed, subl, idea, nvim, vim, hx, nano, open,
    or a template with `{file}` `{line}` `{column}`), `vim_mode`, `soft_wrap` (file tabs wrap long
    lines at the editor's width, like VS Code's `editor.wordWrap`; default `true`, applied to open
    tabs when the config is saved), `agent_command`, `commit_message_command` (Generate Commit
    Message's AI command; default `claude -p` when on PATH), and fonts:
    `ui_font` (sidebar, tabs, status bar; default the system font), `code_font` (diff, terminal,
    vim command line; default Menlo), `code_font_size` and `terminal_font_size` (8–32, default 12;
    diff rows and terminal lines scale with them). Unknown keys, wrong types and out-of-range sizes
    are reported at startup and the defaults are used; a font that isn't installed falls back to
    its default with a note in the status bar
  - No `editor` set: `$VISUAL`, `$EDITOR`, then the first installed of VS Code, Cursor, Zed, Sublime,
    then macOS `open`. Commands are split like a shell command but never run through a shell
  - Terminal editors (nvim, vim, hx, nano, …) open in a new tab in the agent panel (titled
    `file:line`), which closes when the editor exits and returns to a neighbouring tab
- Open in editor: Enter / `o` / double-click in the file list, ⌘E, Enter / `o` in the diff, or
  double-click a diff line (at that line). The breadcrumb has no "open in editor" button any
  more: files open in Scry's own editor tabs (section 2)
- Packaging: `scripts/bundle.sh` builds `build/Scry.app` (release binary, Info.plist, `.icns` from
  `crates/scry-app/assets/icon/scry-1024.png`, ad-hoc signature; `--install` copies it to
  /Applications). The icon is drawn by `scripts/make-icon.swift`. `scripts/install-cli.sh` links a
  `scry` command to the app's binary. The app registers as a folder viewer, so folders can be
  dropped on its Dock icon or opened with Finder's "Open With"

## UI mockup

```
+--------------------------------------------------------------------------------------------+
| ● ● ●  ▪ scry  main ×   ▪ api  feat/x ●   +                            [◧] [◫▤] [◨]     |  title bar + tabs
|  ╭───────────────╮ ╭─────────────────────────────────────────╮ ╭──────────────────────────╮ |
|  │ [⎇]           │ │ scry › app.rs                   [‹] [›] │ │ Agent ×  claude × +  ↻ ⌫ │ |  card top rows
|  │ Source Control⋯│ │                                         │ │ $ claude                 │ |
|  │ ▾ Staged    1 │ │  12  let a = 1       │  12  let a = 1     │ │ > fix the bug            │ |
|  │   app.rs    M │ │  13 -let b = 2       │  13 +let b = 3     │ │                          │ |
|  │ ▾ Changes   3 │ │                                         │ │                          │ |
|  │ [⌕ Filter   ] │ │                                         │ │                          │ |
|  ╰───────────────╯ ╰─────────────────────────────────────────╯ ╰──────────────────────────╯ |
|  NORMAL  ⎇ main ↑2 ↓0  M 3 A 1 D 0              app.rs  Ln 13   Side by Side   ● Live       |  status bar
+--------------------------------------------------------------------------------------------+
```

## Look and feel (VS Code style)

Each part of the mockup maps to the VS Code element it should feel like:

- **Theme**: VS Code's "2026 Dark" and "2026 Light" themes (`theme-defaults/themes/2026-*.json`),
  following the OS appearance; the diff card uses the editor colour, darker than the side cards.
  Dark tab bars are VS Code's `#202122` (sampled from VS Code), so the active tab, in the editor
  colour `#121314`, stands out from the bar.
  UI font: system font (SF Pro on macOS); code font: a monospace font (SF Mono / Menlo by default,
  configurable). Icons: VS Code's Codicons (CC-BY 4.0), bundled as SVGs (GPUI won't load the Codicons font
  because it has no `m` glyph)
- **Window** (like VS Code with floating panels): a thin title bar on top, then the three panes as
  rounded cards (1-px border, ~8 px radius) separated by small gaps on a slightly different window
  background, then the status bar. The gaps between cards are the resize handles
- **Title bar**: traffic lights on the left, then the project tabs, and on the right: toggle file
  list, Side-by-side / Inline switch, toggle agent panel. Drag empty space to move the window,
  double-click to zoom
- **Project tabs** live in the title bar; each tab holds a whole project (all three pane cards and
  its status bar). Styled like VS Code editor tabs: small
  colored icon, repo name, dimmed branch, change count. The active tab stands out from the title
  bar (it has the body's color and flows into it; the title bar uses the editor tab bar's
  tone so the contrast is clear in both light and dark themes), with rounded top corners and concave rounded
  bottom corners curving out into the title bar, and a close `×`; others are dimmed and show `×` on hover (or a `●` when their repo changed in the background);
  "+" opens a project. Drag tabs to reorder
- **Side cards** start with a tab bar (the left card's Explorer / Source Control tabs, the right
  card's terminal tabs, both styled alike), then a title row with actions on the right
- **File icons**: VS Code's built-in "Modern" file icon theme (MIT, monochrome SVGs, bundled from
  VS Code by `scripts/gen-file-icons.py`, which also writes the lookup table): looked up like VS
  Code, by file name, then extension longest first (`d.ts` before `ts`), then the extensions and
  file names of the languages the theme maps (from VS Code's built-in language contributions),
  else the plain file icon; folders use the theme's folder / open-folder icons. Icons take the
  label's color, git status colors included in the Explorer (as VS Code draws this theme); the
  Source Control list keeps names and icons in the text color. Used in the Explorer, the Source
  Control list and editor tabs
- **File list = VS Code's Source Control view**:
  - "Source Control" title row with a `⋯` menu; collapsible groups (Staged Changes / Changes /
    Merge Changes) with count badges
  - Rows: file-type icon (see File icons) and file name in the normal text color (as VS Code's
    Source Control view draws them), dimmed folder path, and the status letter on the right in
    the status color (deleted files struck through)
    (M, A, D, R, U, C) in the 2026 themes' git decoration colors (dark): modified `#E5BA7D`,
    added/untracked/renamed `#73C991`, deleted and conflict `#F48771`
  - List / tree view toggle (title-bar button, saved per tab); the tree compacts single-child
    folders (`app/src`), lists folders before files, and folders collapse with click, h/l, Enter; filter field at the bottom (a full text input: cursor, selection,
    ⌥/⌘ word and line movement, copy/cut/paste, input-method composition)
  - **Generate Commit Message** (VS Code's ✨ in the commit box, Codicon `sparkle`, at the right
    of the message field): writes a one-line message (the field is single-line; the first line of
    the reply is used) for the staged changes (all changes, untracked files
    listed, when nothing is staged) with an AI command and puts it in the field. The command is
    `commit_message_command` in `config.toml` (split like a shell command, never run through a
    shell), default `claude -p` when `claude` is on PATH; it gets the instructions and the diff
    (capped at 200 KB) on stdin and prints the message. The diff is sent only when the button is
    clicked. While it runs the icon spins (a `loading` Codicon) and the button is disabled;
    failures (no command, non-zero exit, empty output) show in the status bar
  - **Graph** (VS Code's Source Control Graph view), a collapsible section under the changes,
    sharing the pane's height with them (its header stays when collapsed): "Graph" title with a
    refresh button. History of HEAD and its upstream (`git log --topo-order`, newest 200
    commits), one 22 px row per commit: the graph (lanes 12 px apart in VS Code's
    `scmGraph.foreground1–5` colors — `#FFB000 #DC267F #994F00 #40B0A6 #B66DFF` — straight lines,
    curves into and out of merges, a dot per commit, a ring for HEAD), the subject, and ref
    badges for the current branch (filled, branch icon), remote branches (cloud icon) and tags
    (tag icon). Reloaded with every repository refresh. Clicking a commit expands it to the files
    it changed (against its first parent; icon, name, dimmed folder, status letter); clicking a
    file opens a read-only diff tab of that file at that commit, titled `name (abc1234)`
- **Diff view = VS Code's diff editor**:
  - Side-by-side: two panes with line numbers, synced scrolling, filler rows for alignment, and
    curved ribbons in the gap between the panes joining each change block's lines on the left to
    its lines on the right (green added, red removed, amber changed)
  - Inline: removed lines above added lines
  - Long lines scroll sideways (trackpad swipe or Shift+wheel), both sides together; the vim cursor
    stays in view
  - VS Code diff colors: line backgrounds plus stronger word-level highlights; overview ruler with
    change markers; "⋯ N unchanged lines" for long unchanged stretches
  - Breadcrumb above the diff (`file › folder`) with ‹ › buttons for previous/next change
- **AI agent panel = VS Code's secondary side bar** holding a tabbed terminal: a tab bar on top
  shaped like the project tabs (30 px bar, a shade darker than the panel; the active tab in the editor colour
  with rounded top corners and concave flares at the bottom, flowing into the terminal below; `×`
  on the active tab and on hover; tabs share the width and truncate titles), then `+` to open a new
  shell, with restart and clear at the right; the terminal uses the editor background and the
  theme's terminal palette
- **Status bar**: VS Code's status bar without a border, on the window background (small
  Codicons, compact labels)

Status bar, from left to right:
- Vim mode: NORMAL / VISUAL / SEARCH / COMMAND, colored per mode (hidden when `vim_mode = false`).
  In COMMAND and SEARCH mode the bar becomes the `:` / `/` input line, like vim's command line
- Branch with ahead/behind counts against upstream (↑ ahead, ↓ behind); detached HEAD shows the short SHA
- Change counts by status (M / A / D / U / conflicts), colored with the status colors
- Selected file path and cursor line (`Ln 13`), plus "n of m" while searching
- Diff mode: Side-by-side / Inline; clicking it switches between them
- Watcher state: ● Live (green), Paused, or an error message (e.g. not a git repo, git not found)
- Clicking the branch or counts focuses the file list; the bar is per project tab

Keys and layout behavior:
- Tabs: ⌘T / ⌘O open a project in a new tab, ⌘W closes the tab, ⌘1…⌘9 select a tab (⌘9 = last),
  ⌃Tab / ⌃⇧Tab next/previous
- Panes: ⌘B toggles the file list, ⌥⌘B toggles the agent panel (VS Code's sidebar shortcuts)
- `⌘` moves focus to the terminal and back to the file list; clicking elsewhere also leaves it.
  Esc goes to the terminal (agents use it to interrupt); other ⌘ shortcuts still reach Scry
- All three panes can be resized by dragging their dividers; sizes are saved per project
- Narrow windows: the agent panel collapses first, then the file list

## 2. Editor, file tree, and vim mode

The original request: a VS Code-style file tree on the left pane, tabbed with Source Control; a
tabbed editor in the middle pane (gpui-kit's editor, https://gpui-kit.com/component/editor/);
tree-sitter syntax highlighting; LSP support; full vim mode. In detail:

- **Left pane tabs**: tabs at the top of the left card, Explorer and Source Control (Codicons
  `files` and `source-control` with their titles), styled like the right card's terminal tabs:
  on the tab bar color, the active one in the card's color with rounded top corners and flares
  so it flows into the pane below; titles truncate when the pane is narrow. The choice is kept per project tab (Source Control by default); ⇧⌘E shows the
  Explorer, ⌃⇧G Source Control, each focusing its list
- **Explorer = VS Code's file explorer**:
  - Every file in the repo: tracked and untracked; gitignored ones dimmed (and folders like
    `target/` or `node_modules/` stay collapsed until opened). Folders first, then files, sorted
    by name; folders holding a single folder compact into one row (`src/ui`)
  - Rows carry git decorations: the name in the status color plus the status letter; folders
    containing changes show a dot in that color
  - Single-click opens the file in a preview tab; double-click (or editing it) keeps the tab.
    The tree reveals and selects the active editor's file
  - Live: files appearing, disappearing or changing status update the tree
  - Keys: same as the file list (arrows / `j k`, `h l` to fold, Enter / `o` to open)
  - A root row with the repo's name (collapsible) and indent guides, like VS Code
- **Editor area = VS Code's editor group**: the middle card gets a tab bar (same style as the
  terminal tabs: rounded active tab with flares). Tabs are one of:
  - **File** (from the Explorer): gpui-kit's editor, editable, with line numbers, folding,
    search / replace (⌘F), multiple cursors, the code font and size from config. A dot replaces
    the close button while it has unsaved changes; ⌘S saves (written atomically). Closing an
    unsaved tab asks Save / Don't Save / Cancel. A file changed on disk reloads by itself when the
    tab has no unsaved changes, otherwise asks; a deleted file marks the tab (strikethrough)
  - **Diff** (from Source Control): today's diff view, unchanged (side-by-side / inline, ribbons,
    fold, vim keys)
  - A single click opens a preview tab (title in italics) that the next single click replaces;
    double-click, Enter or an edit makes it permanent (Source Control rows open diff tabs, the
    Explorer and the rows' "open file" button open file tabs). Double-clicking a diff line opens
    the file in a tab at that line; ⌘E still opens the external editor
  - ⌘S saves, ⌘W closes the active editor tab (the project tab once none are left), ⌃Tab / ⌃⇧Tab
    cycle editor tabs (project tabs keep ⌘⇧] / ⌘⇧[). Each tab has its own breadcrumb; diff tabs
    share one diff view (switching back reloads it). File tabs are restored with the session; diff
    tabs follow the live status instead
  - The Explorer reveals and selects the active tab's file
  - ⌥⌘C in a file tab copies the file name with the cursor's line (`example.rs:10`), or the
    selected lines' range (`example.rs:10-14`; vim's Visual selections too; a selection ending at
    the start of a line leaves that line out), for pasting into an agent or a chat
- **Quick Open = VS Code's Go to File** (⌘P, from anywhere in the project tab): a box at the top
  of the window, centered, with a search field ("Search files by name (append : to go to line or
  @ to go to symbol), or paste a path") over a list (file icon, name, dimmed folder):
  - Empty field: **recently opened** files of this project, most recent first (the active file
    first); the list is kept with the session (up to 50). Hovering a recent row shows `×` to
    remove it from the list
  - Typing filters fuzzily (letters in order, case-insensitive): matches in the file name beat
    matches in its path (a query with `/` matches the whole path), word starts (after `/ . _ -`,
    camelCase) and runs of letters rank higher, then shorter paths. Spaces are ignored. Results
    come in two groups, **recently opened** then **file results** (every file in the work tree,
    listed with `git ls-files`, gitignored ones left out; re-listed in the background each time
    it opens), labelled on their first row. Matched letters are bold in the highlight color
  - `name:12` / `name:12:5` open the file at that line (and column); a lone `:12` goes to line
    12 in the active file ("Go to line 12")
  - `@` lists the active file's symbols from its language server (`textDocument/documentSymbol`;
    nested symbols indented, kind icon, dimmed detail), filtered by what follows the `@`. Like VS
    Code, the selected symbol is previewed: the editor scrolls it to the middle and puts the
    cursor on it while the box keeps focus; Enter keeps it there, and Esc, a click outside or
    leaving `@` puts the cursor and scroll back where they were. Without a server it says so
  - A pasted path (absolute, `~/…`, `file://…`, or repo-relative, with an optional `:line`) that
    exists opens directly, also outside the repository
  - ↑ ↓ (and ⌃P ⌃N, ⌘P again) move the selection, Enter opens it in a kept tab and focuses it,
    clicking a row does the same, Esc or a click outside closes the box and focus goes back where
    it was
  - Until vim mode reaches file tabs (later phase), the status bar shows `Ln, Col` for them
- **Syntax highlighting**: tree-sitter through gpui-kit for the same languages as the diff view
  (Rust, JS/JSX, TS/TSX, Python, Go, JSON, TOML, YAML, Bash, CSS, HTML, C, Markdown), using the
  theme's token colors (Scry passes its colors to the editor as a highlight theme). The language
  comes from the same path rules as the diff view; other files open as plain text. Markdown
  (`.md`, `.markdown`, `.mdx`), like VS Code: headings and their `#` marks bold in the constant
  blue, list markers in the type orange, code spans and fences' contents colored (fences in their
  own language), links in the string blue, `*emphasis*` italic, `**strong**` bold. Markdown tabs
  use Scry's adapter around the kit's highlighter: the kit caps each injection layer at ~20 ms,
  and Markdown's inline grammar is one layer over the whole file, so long files lost all inline
  styling; the adapter tries the same 2 ms parse, then reparses fully off the UI thread (150 ms
  after typing pauses) and swaps the result in. Markdown folds by heading section (to its last
  non-blank line) and fenced code block (the closing fence stays visible)
- **Markdown preview** (VS Code's): the editor draws every line at one size (so do VS Code's and
  GPUI Kit's), so headings get their sizes in a rendered preview, GPUI Kit's Markdown view:
  headings at VS Code's preview sizes (h1 2×, h2 1.5×, h3 1.25×, h4 1×, h5 0.875×, h6 0.85× of
  14 px), lists, tables, quotes, inline code and fenced code (syntax colors from the theme),
  links; 26 px side padding, scrolling on its own. In a Markdown tab, ⌘K V shows the preview to
  the side (editor | preview, split in half) and ⌘⇧V shows the preview alone in place of the
  editor; pressing the same keys again goes back to the editor. Like VS Code's editor actions,
  the right end of the editor tab bar shows buttons for the active tab's file type: Markdown gets
  two buttons: "Open Preview" (Codicon `preview`, ⌘⇧V: the preview in place of the editor) and
  "Open Preview to the Side" (Codicon `open-preview`, ⌘K V). Each toggles its mode and is
  highlighted while it's showing; while the preview is in place, the first shows `go-to-file`
  and goes back to the editor. The side-by-side split is
  resizable like VS Code's sash: drag the divider (a 1 px line with a 5 px grab area, the focus
  color on hover and while dragging; each side keeps at least 15%), double-click it for half and
  half. The preview follows the buffer
  as you type (unsaved text too). Handled before vim, so `v` after ⌘K doesn't start Visual mode.
  The editor area has one tab group, so the side preview lives inside the file's tab. Scroll
  sync (editor → preview, like VS Code's `markdown.preview.scrollPreviewWithEditor`): the preview
  is a list of the document's top-level blocks (headings, paragraphs, lists, code blocks, quotes,
  tables…, split with tree-sitter-md), each rendered by the kit's Markdown view and knowing its
  source lines; as the editor scrolls, the block holding the editor's top line goes to the top of
  the preview, offset by how far into the block that line is. Link reference definitions are
  given to every block so reference links still resolve. Scrolling the preview scrolls the
  editor back the same way (VS Code's `markdown.preview.scrollEditorWithPreview`): the preview's
  top block and how far into it give the editor's top line. Each frame compares both sides'
  positions with the last frame and the one that moved leads, so wheel, trackpad, dragging the
  preview's scrollbar (GPUI Kit's, on the right) and keyboard scrolling all count; the follower's
  own movement, and the preview re-laying out after an edit, aren't echoed back. Editor
  positions are file lines, converted through the editor's display map, so folded sections and
  wrapped lines line up
- **Git gutter** (VS Code's quick diff): file tabs compare the buffer, as typed, with the file's
  version in the index (`git show :<path>`) and mark the changes in a thin strip beside the line
  numbers: added lines green (#2ea043), modified lines blue (#0078d4 dark / #005fb8 light), and a
  red (#f85149) marker between lines where lines were deleted; the same colors mark the
  scrollbar's left lane. A hunk with both old and new lines counts as modified. Untracked files
  and files outside the repository show no marks. The marks update as you type (debounced
  ~100 ms) and the index version is re-read after each repository refresh (staging, commits,
  checkouts) and on save
- **Vim mode in file tabs** (when `vim_mode` is on), Scry's own engine driving the editor:
  - Modes: Normal (block cursor: the character under it is selected), Insert, Visual, Visual
    Line, Visual Block; Esc (also `⌃[`, `⌃c`) returns to Normal and steps back onto the last typed character
  - Everything the diff view supports (motions, counts, search) plus `f t F T ; , %` and editing:
    `i a I A o O s S`, `x X`, `d c y > <` with motions, counts and text objects (`iw aw`, quotes
    `i" a" i' a'`, brackets `i( a( ib i[ i{ iB i<`), `dd cc yy >> <<`, `D C Y`, `p P` (charwise or
    linewise), `r`, `J`, `~`, Visual `d x c y r > < J ~ u U p`, `u` / `⌃r` (the editor's own undo
    history; every vim command is one undo step), `.` repeat (including what was typed in Insert
    mode)
  - Visual Block (`⌃v`): a rectangle by character columns (`$` stretches it to each line's end),
    drawn as one selection per line; `o` / `O` swap corners; `d x c y r ~ u U p > < J :`; `I` / `A`
    insert before / after the block on every line (the text is typed on the first line and copied
    to the others on Esc; `A` pads short lines, `I` and `c` skip them). A blockwise yank pastes as
    a block (padding short lines, adding lines past the end)
  - The mouse: dragging, double-clicking a word or shift-clicking selects and enters Visual
    (triple-click: Visual Line); a plain click returns to Normal at that spot. In Insert mode the
    mouse selects as usual (typing replaces the selection)
  - Registers: unnamed, `"a`–`"z` (`"A` appends), `"+`/`"*` the system clipboard. Yanks also go to
    the system clipboard (like copying in VS Code); deletes don't
  - `>`/`<` indent by 4 spaces; `cw` changes to the word's end; `dw` stops at the line's end
  - Ex commands: `:w`, `:q` (closes the tab, asking about unsaved changes), `:wq` / `:x`, `:e <file>`
    (opens it in a tab), `:e` (reloads), `:N` (line), `:tabnext` / `:tabprev` (editor tabs),
    `:[range]s/a/b/[g]` with ranges `%`, `a,b` and `'<,'>` (literal text, not regular expressions)
  - Keys reach vim before the editor's own bindings (a keystroke interceptor), so Esc and Enter
    work in every mode; ⌘ shortcuts always go to the app. Outside Insert mode the editor is
    read-only, so nothing types by accident
  - The status bar shows the mode badge and the pending command
- **LSP**: language servers started per project and language when a file of that language opens:
  - Diagnostics: squiggles, overview-ruler marks, hover message; error / warning counts in the
    status bar
  - Completion as you type (from the first letter of a word, and after the server's trigger
    characters like `.`) and with ⌃Space. Like VS Code: items are filtered and ordered for what's
    typed (exact-case prefix, any-case prefix, then fuzzy matches favouring word starts; the
    server's own ranking breaks ties), and words from the file are offered after the server's
    items (files without a language server get word completion only)
  - The completion list looks like VS Code's suggest widget (Scry draws it; GPUI Kit's menu isn't
    used): a Codicon kind icon in VS Code's symbol colors, the label in the code font with the
    typed letters bold in the accent color, the signature dimmed after it, the module / type
    right-aligned; compact rows, up to 12 visible, the selected row outlined. It opens below the
    line (above when there's no room), lined up with the word. ↑ ↓ / ⌃n ⌃p move, PageUp / PageDown
    jump, Enter / Tab insert (with the item's extra edits, e.g. an added `use`, in one undo step),
    a click inserts, Esc closes (in vim the next Esc leaves Insert mode); moving the cursor out of
    the word or leaving the editor closes it; it is a fixed 430 px wide (VS Code's default), the
    description always shows (a long label is cut off first), and the selected row's highlight
    spans the full width, inset from the rounded border. Beside it, VS Code's details panel
    shows the selected item's signature / type (code font, syntax colors) and its documentation,
    drawn like the hover card, up to 440 px wide; it follows the selection and is hidden when the
    item has neither
  - The hover card looks like VS Code's (Scry draws it): resting the mouse on a word for a moment,
    or `K`, shows the server's markdown — code blocks (the path and signature) in the code font
    with syntax colors, `---` as thin dividers, documentation in the UI font with inline code
    tinted, links in the link color (web links open in the browser), lists and bold / italic —
    with any diagnostics on that word first, and rust-analyzer's "Go to A | B" links last (Scry
    asks for its `hoverActions` extension; a link in this file moves the cursor, others open a tab). It opens above the line (below near the top), at
    most 600 × 360 px, scrolling when longer. Moving off the word and the card, typing, scrolling,
    Esc or leaving the editor closes it
  - Hover info (mouse or `K` in vim), go to definition
    (F12, ⌘-click, `gd` in vim) opening the target in a tab at the right line
  - Servers per language: Rust `rust-analyzer`; TypeScript / JavaScript (and TSX / JSX)
    `typescript-language-server --stdio`; Python `pyright-langserver --stdio`, else `pylsp`; Go
    `gopls`; C `clangd`. Found in this order:
    1. `config.toml`: `[lsp.rust] command = "rust-analyzer"`, `args = [...]`, `enabled = false`
       (any language Scry highlights can be given a server this way)
    2. PATH (plus `~/.cargo/bin`, `~/go/bin`, Homebrew…, since apps opened from Finder get a
       short PATH), but only a binary that actually runs its version command (`--version`,
       `gopls version`), so a rustup proxy without the component is skipped
    3. The native servers bundled inside installed VS Code / VS Code Insiders / Cursor extensions,
       newest version first (e.g. rust-analyzer from `rust-lang.rust-analyzer-*/server/`). Whole
       VS Code extensions can't run in Scry (they need Node.js and VS Code's API); their bundled
       servers can
    Nothing is ever downloaded. A server that isn't found, or crashes twice (it's restarted once),
    is reported in the status bar
  - Protocol details: one server per project and language, started lazily; full-text document
    sync (debounced ~150 ms while typing, and sent right away before any request, so completion
    after `.` sees the `.`), `didSave`, `didClose`; positions negotiated as UTF-32
    (characters) when the server allows, else UTF-8 / UTF-16, converted either way
  - Status bar: the active file's server (name, or "starting…" / "indexing…" / the failure) and
    the project's ⊗ errors ⚠ warnings
  - Keys: F12 / `gd` go to definition (⌘-click too), ⌃Space completion, `K` hover; definitions in
    other files (even outside the repo, e.g. the standard library) open in a tab at the target
  - Code actions (quick fixes, refactors): ⌘. opens the editor's menu of the server's actions for
    the cursor or selection (with the diagnostics there); picking one applies its edit, or runs its
    command on the server (which may send edits back with `workspace/applyEdit`)
  - Neovim's LSP defaults in vim mode: `grn` rename, `gra` code actions (also on a Visual
    selection), with `gd` and `K` as above
  - Rename symbol: F2, `grn`, or `:rename [name]` in vim, opens a small box just below the symbol
    with its name (from `prepareRename` when the server has it); Enter renames, Esc or a click
    anywhere else cancels
  - Edits from rename and code actions can span files: files not open yet open in tabs and every
    change stays unsaved (one undo step per file), so they can be reviewed and saved; the status
    bar says how many files changed. Creating / renaming / deleting files isn't supported yet


- **Edior window split**: The editor pane needs to support split 
  - Let it upto 3 split
  - Each split can open a individual file 
  - `ctrl+w+v` vertical split and `ctrl+w+s` for horizontal split
  - `ctrl+w` or `:q` close the Editor file 
  
- **Pane toggle keybind**: Keybinds for toggling the left and right panes 
  - `cmd+b` in mac and `ctrl+b` in other toggles left side pane
  - `cmd+optn+b` in mac and `ctrl+alt+b` in other toggles right side pane
  - While closing the scry if the panes were the keepm the panes on restart
  
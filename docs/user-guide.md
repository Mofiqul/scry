# User guide

This guide walks through everything Scry does, one area at a time. For installing, see
[Installation](installation.md). For settings, see [Configuration](configuration.md). For every
shortcut, see [Keyboard shortcuts](keyboard-shortcuts.md).

- [The window at a glance](#the-window-at-a-glance)
- [Projects](#projects)
- [Tabs and panes](#tabs-and-panes)
- [Working with AI agents](#working-with-ai-agents)
- [Terminals](#terminals)
- [Editing files](#editing-files)
- [Quick Open](#quick-open)
- [Find, replace and Search](#find-replace-and-search)
- [Language servers](#language-servers)
- [Problems](#problems)
- [Markdown preview](#markdown-preview)
- [Explorer](#explorer)
- [Source Control](#source-control)
- [Diffs](#diffs)
- [Vim mode](#vim-mode)
- [Closing, detaching and coming back](#closing-detaching-and-coming-back)

---

## Projects

A project is a folder. It doesn't have to be a git repository: git features simply appear when
it is one.

**Opening a project**

- `scry ~/code/api` from a terminal (several paths open several projects)
- ⌘O, or **Open Folder…** in the project switcher
- Drag a folder onto the window or onto Scry's Dock icon
- In Finder: **Open With → Scry**
- ⌘⇧O, **Open Remote…**, for a folder on another machine (see [Remote projects](remote.md))

If Scry is already open, `scry <path>` sends the folder to the open window rather than starting a
second app. Running `scry` with no path reopens your last session.

**Switching projects**

Click the project switcher (the pill at the left of the title bar) to see your open projects,
grouped by machine. Each row shows the branch and how many files changed. A `●` means a project's
files changed in the background, for example because an agent was working there. Use ⌃Tab and
⌃⇧Tab to cycle through projects.

Every project keeps its own tabs, terminals and layout. Switching away doesn't stop anything:
terminals keep running and agents keep working.

---

## Tabs and panes

Scry's layout works like tmux or iTerm2. A project has **tabs**, shown as pills in the title bar.
Each tab is split into **panes**, and each pane shows a terminal, a file or a diff.

A tab's pill shows its panes' icons, the focused pane's title (the running program or the file
name) and its folder. A `●` means a file in that tab has unsaved changes.

**Tabs**

- ⌘T (or the `+` button) opens a new tab with a terminal, in the same folder as the terminal you're in
- ⌘1 … ⌘8 jump to a tab, ⌘9 to the last one, and ⌘⇧] / ⌘⇧[ go to the next or previous one
- Drag a pill to reorder tabs

**Panes**

- **Split**: ⌘\\ splits to the right and ⌘K ⌘\\ splits down. You can also use the buttons in the pane's
  header. Splitting a terminal gives you a new terminal in the same folder. Splitting a file
  gives you a second view of the same file
- **Move focus**: click a pane, or use ⌘K followed by an arrow key
- **Resize**: drag the line between panes. Double-click it to make the panes equal
- **Zoom**: ⌘⇧↵, or the full-screen button, makes one pane fill the tab. Press it again to restore
- **Float**: the floating button lifts a pane out of the layout into a card above the others. Drag its
  header to move it, and drag its edges to resize it. Press the button again to dock it
- **Rearrange**: drag a pane by its header. Drop it near another pane's edge to place it on that
  side, or in the middle to swap the two. Drop it on a tab's pill to move it to that tab
- **Close**: ⌘W, or the `×` in the header. If the file has unsaved changes, Scry asks first

**Where files open**

When you open a file or a diff, Scry focuses it if it's already open somewhere. Otherwise it
replaces a file or diff pane that has no unsaved changes, and splits to the right if there isn't
one. **A terminal is never replaced**, so opening a file never hides your agent.

A single click (in the Explorer or Source Control) opens a **preview**, with its title in
italics. The next single click replaces it. To keep it, double-click it, press Enter or start
editing.

Panes and tabs glide to their new places. To turn this off, set `animations = false`, or turn on
macOS Reduce Motion.

---

## Working with AI agents

Scry is built for working next to a coding agent. The agent runs in a terminal pane, and
everything it changes shows up in the Explorer, Source Control and diffs as soon as it lands on
disk.

**Run an agent**

Every project opens on a terminal. Type `claude`, `codex`, `gemini`, `aider` or any other CLI
agent. To start one automatically in every new project, add this to `config.toml`:

```toml
agent_command = "claude"
```

**Review what it did**

- Open Source Control (⌃⇧G). Changed files appear within about 200 ms, and rows that just
  changed flash
- Click a file to see its diff. Press F7 to step through the changes
- Stage, discard and commit right there. See [Source Control](#source-control)

**Point the agent at code**

- **Add to Agent** (⌥⌘K in a file, or right-click the code): types a mention like
  `@src/main.rs#L10-20` into the agent's terminal and focuses it, ready for your question. It
  goes to the last terminal you used that runs an agent
- **Copy location** (⌥⌘C): copies `main.rs:10` or `main.rs:10-14` to paste anywhere

**Plans open beside the agent**

When Claude Code writes a plan file, Scry opens it in a pane to the right of the agent's
terminal, without taking focus. You can edit and save it there, and Claude Code reads your
version when you approve the plan.

**Agents keep working while you're away**

Close the window and the agent carries on: terminals live in a background server. Open Scry again
and the terminal is exactly where you left it. See
[Closing, detaching and coming back](#closing-detaching-and-coming-back).

> **The agent panel** (a native chat UI for agents over the Agent Client Protocol) is turned off
> for now while it's being reworked. Agents in terminals are the way to work today.

---

## Terminals

Terminals are full panes, powered by Ghostty's terminal engine. They support full colour,
the mouse, scrollback, the Kitty keyboard protocol and bracketed paste.

- **New terminal**: ⌘T (new tab) or a split (⌘\\). It starts a login shell in the folder you're in
- **Titles and icons** follow the program that's running: `zsh` at the prompt, `claude`, `nvim`,
  `cargo` while they run. Common tools get their logo
- **Selecting**: drag to select, hold ⌥ for a rectangle, double-click a word, triple-click a line.
  Hold ⇧ to select inside programs that use the mouse (vim, htop, agents)
- **Copy and paste**: ⌘C copies (wrapped lines are joined) and ⌘V pastes
- **Right-click** for Copy, Paste, Select All, split, float, zoom, **Clear Terminal** and close
- **When the shell exits**, press Enter to start a new one
- **The folder follows you.** When you `cd` in a terminal, the Explorer and Source Control follow
  it. Focus another terminal and they move to its folder

Text is drawn on a whole-pixel grid, as in Ghostty and iTerm2, so it stays crisp. Box-drawing
characters join without gaps, and Nerd Font icons in your prompt are sized correctly even if your
code font isn't a Nerd Font.

To change the terminal's font, size or line height, see [Fonts](configuration.md#fonts).

---

## Editing files

Files open in Scry's own editor, with:

- Syntax highlighting for Rust, JavaScript / JSX, TypeScript / TSX, Python, Go, JSON, TOML, YAML,
  Bash, CSS, HTML, C and Markdown. Other files open as plain text
- Line numbers, folding, multiple cursors and soft wrap (on by default; `soft_wrap = false` turns
  it off)
- **Saving**: ⌘S. Files are written atomically, so a crash never leaves half a file
- **Unsaved changes**: a `●` in the pane header and the tab. Closing asks Save / Don't Save /
  Cancel
- **Changes on disk**: if an agent (or anything else) changes the file and you have no unsaved
  edits, it reloads by itself. If you do have edits, Scry asks
- **Git gutter**: a thin strip beside the line numbers marks lines added (green), changed (blue)
  or deleted (red) since the last stage. It updates as you type
- **Right-click** for Go to Definition, Rename Symbol, Code Actions, Cut, Copy, Paste, Copy
  Location, Add to Agent and Select All

---

## Quick Open

Press **⌘P** to jump anywhere.

| Type | To |
|---|---|
| nothing | see recently opened files (hover one and click `×` to remove it) |
| `main` | find files by name. Letters only need to be in order, so `fl` finds `file_list.rs` |
| `app/src/main` | include `/` to match the whole path |
| `main.rs:42` | open a file at line 42 (`main.rs:42:7` for line and column) |
| `:42` | go to line 42 in the current file |
| `@` | list the symbols in the current file (needs a language server). Type to filter. The editor previews each one as you move |
| a pasted path | open it directly: `/abs/path`, `~/…`, `file://…`, or a project-relative path, with or without `:line` |

Use ↑ ↓ to move, Enter to open and Esc to close.

---

## Find, replace and Search

**In one file**: ⌘F opens the find box, filled with the selected text or the word under the
cursor. ⌥⌘F opens it with a replace field.

- The toggles are **Aa** match case, **ab** whole word and **.\*** regular expression
- Every match is highlighted. The box shows `3 of 12`
- Enter / ⇧Enter go to the next / previous match. ⌥Enter selects all matches as multiple cursors
- In the replace field, Enter replaces one match and ⌘Enter replaces all (one undo step)

**Across the project**: ⇧⌘F opens the **Search** tab in the side pane.

- It searches as you type. The same three toggles apply
- **files to include** and **files to exclude** take plain text or globs (`*.rs`, `src/**`),
  separated by commas
- Results are grouped by file. Click a result to preview it, and double-click or press Enter to go there
- Open the replace field with the chevron. Hover a result for **Replace** or **Dismiss**, or
  use **Replace All**, which asks first. Open files get the change as unsaved edits, and other
  files are written to disk
- Ignored and binary files are skipped. Files you have open are searched with your unsaved text

---

## Language servers

With a language server, the editor gets:

- **Diagnostics**: squiggles under errors and warnings, marks on the scrollbar, and counts in the
  status bar. Hover over a squiggle to read the message. F8 / ⇧F8 step through them
- **Completion** as you type, or with ⌃Space. It looks like VS Code's suggestion list and has a
  details panel. Words from the file are suggested too
- **Hover cards**: rest the mouse on a word (or press `K` in vim) for its type and
  documentation
- **Go to definition**: F12, ⌘-click or `gd`. Opens the target, even in the standard library
- **Code actions**: ⌘. or `gra` for quick fixes and refactors
- **Rename**: F2, `grn` or `:rename`. Changes across files are left unsaved, so you can review
  them before saving
- **Symbols**: `@` in Quick Open

Scry doesn't download servers. It uses ones you already have: on your PATH, or bundled inside
your installed VS Code or Cursor extensions. If a language already works in your VS Code, it most
likely works in Scry with no setup.
See [Language servers](configuration.md#language-servers) to choose or turn off a server.

The status bar shows the server's state (*starting…*, *indexing…*, or an error).

---

## Problems

Press **⇧⌘M** (or click the error counts in the status bar) to open Problems in the bottom panel.
It lists every diagnostic in the project, grouped by file, including files you don't have open.

- Click a problem to preview it, and double-click or press Enter to go there
- Use the filter box to search messages, codes and paths, or the toggle to show errors only
- ⌘J hides and shows the bottom panel

---

## Markdown preview

In a Markdown file:

- **⌘K V** shows the preview **beside** the editor, inside the same pane. Drag the divider to resize it
- **⌘⇧V** shows the preview **in place** of the editor
- Press the same keys again to go back. The buttons in the pane header do the same

The preview updates as you type and scrolls with the editor both ways.

---

## Explorer

**⇧⌘E** shows the Explorer, a file tree of the folder you're working in.

- **It follows your terminal.** The tree's root is the folder of the terminal you used last
- All files are listed, tracked or not. Gitignored files are dimmed, and big ignored folders such
  as `node_modules/` load only when you open them
- Files are coloured by git status (modified, added, deleted), and folders containing changes get a dot
- The tree selects the file you're editing
- A single click previews a file and a double-click keeps it

**File operations**: right-click, or use the shortcut keys:

| Action | Key |
|---|---|
| New File / New Folder | A / ⇧A |
| Open to the Side | V |
| Rename | R |
| Cut / Copy / Paste | X / Y / ⌘V |
| Delete (to the Trash, asks first) | ⌘⌫ |
| Copy Path / Copy Relative Path | ⌥⌘C / ⌥⇧⌘R |
| Reveal in Finder | ⌥⌘R |

New names are typed right in the tree: Enter confirms and Esc cancels. Renaming or moving a file
updates any panes it's open in.

**Drag and drop**: drag files onto a folder to move them (Scry asks first). Drag files in from
Finder to copy them in. This works for remote projects too.

---

## Source Control

**⌃⇧G** shows Source Control for the git repository you're in (it follows your terminal's folder,
like the Explorer).

**The list**

- Files are grouped as in VS Code: **Staged Changes**, **Changes** and **Merge Changes**, each
  with a status letter: **M** modified, **A** added, **D** deleted, **R** renamed, **U**
  untracked, **C** conflict
- Switch between a flat list and a folder tree with the button in the title row
- **Filter** at the bottom (press `/`): plain text matches anywhere in the path, and globs like
  `*.rs` or `src/**/mod.rs` match names or paths
- The list updates live, within about 200 ms of a change on disk

**Staging and discarding**

Hover a row (or select it) for its buttons:

- **Changes**: stage (`+`) or discard
- **Staged Changes**: unstage (`−`)
- **Merge Changes**: stage, which marks the conflict as resolved

The same buttons appear on group headers (for every file in the group) and on folders in tree
view. From the keyboard, Space stages or unstages and ⌘⌫ discards.

Discard always asks first. Changes to tracked files are restored from git, and **new files go to
the Trash**, never deleted outright.

**Committing**

- Type a message and press **⌘Enter**, or click **Commit**
- If nothing is staged, Scry offers to stage everything and commit
- The arrow beside Commit offers **Commit (Amend)** and **Commit & Push**. Amend asks first if
  the last commit was already pushed. Push publishes a new branch to `origin` automatically
- Git hooks run in the background. If one fails, you see git's output
- **✨ Generate Commit Message** writes a message from your staged changes using
  `claude -p` (or the command set in `commit_message_command`). Your diff is sent only when you
  click it

**Graph**

Below the changes, **Graph** shows the commit history with VS Code's coloured lanes, branch and
tag badges. Click a commit to see the files it changed, and click a file for a read-only diff.

---

## Diffs

Click a file in Source Control to see its diff.

- **Side by side** (⌃⌘1) shows old and new next to each other, scrolling together, with curved
  ribbons joining the matching changes. **Inline** (⌃⌘2) shows removed lines above added lines.
  The status bar shows the current mode, and clicking it switches
- Changed words are highlighted within changed lines, with syntax colours on both sides
- Long unchanged stretches fold into "⋯ N unchanged lines"
- **F7 / ⇧F7** jump to the next / previous change (`]c` / `[c` in vim). The header shows
  `2 of 5`
- **⌘E**, Enter, `o`, or double-clicking a line opens the real file at that line, ready to edit
- Binary files and files over 2 MB aren't diffed. Scry says so instead
- Diffs update live as the file changes

What each group compares:

| Group | Compares |
|---|---|
| Staged Changes | the last commit → what's staged |
| Changes | what's staged → your working files |
| Merge Changes | the last commit → the file with conflict markers |
| A commit in the Graph | its parent → the commit |

---

## Vim mode

Vim mode is **on by default**, in files, diffs and lists. It's Scry's own engine. To turn it off,
set `vim_mode = false`. The current mode shows in the status bar: NORMAL, INSERT, VISUAL, VISUAL
LINE, VISUAL BLOCK, SEARCH or COMMAND.

**In files**

- Modes: Normal, Insert, Visual (`v`), Visual Line (`V`), Visual Block (`⌃v`). Esc, `⌃[` or
  `⌃c` return to Normal
- Motions: `h j k l`, `w b e`, `0 ^ $`, `gg G`, `{ }`, `f t F T ; ,`, `%`, `⌃d ⌃u ⌃f ⌃b`, with
  counts (`5j`)
- Search: `/ ?`, `n N`, `* #` (smart-case)
- Editing: `i a I A o O s S`, `x X`, `r`, `J`, `~`, `p P`
- Operators `d c y > <` with motions, counts and text objects: `iw aw`, `i" a" i' a'`,
  `i( a( ib`, `i[`, `i{ iB`, `i<`. Also `dd cc yy >> <<` and `D C Y`
- Visual mode: `d x c y r > < J ~ u U p`. In Visual Block, `I` and `A` type on every line
- Undo `u`, redo `⌃r`, and `.` repeats the last change
- Registers: `"a`–`"z` (`"A` appends) and `"+` / `"*` for the system clipboard. Yanks also go to
  the clipboard
- Language server keys, as in Neovim: `gd`, `K`, `grn`, `gra`, `]d` `[d`
- `gt` / `gT` switch tabs
- Mouse: dragging or double-clicking selects in Visual mode, and a click returns to Normal

Outside Insert mode the file is read-only, so stray keys never type into your code.

**Ex commands**

| Command | Does |
|---|---|
| `:w`, `:q`, `:wq`, `:x` | save, close, save and close |
| `:e <file>` | open a file (`:e` alone reloads) |
| `:42` | go to line 42 |
| `:s/old/new/g` | replace, with ranges `%`, `a,b` and `'<,'>` (plain text, not regex) |
| `:rename [name]` | rename the symbol |
| `:tabnext`, `:tabprev` | switch tabs |
| `:split`, `:inline` | diff view mode |

**In diffs**: every motion and search works (read-only), plus `]c [c` for changes, `zo za` to open
a fold, `zc zM` to fold everything, `zR` to open all folds, and `⌃w h` / `⌃w l` to switch sides.

**In lists** (Source Control, Explorer, Search, Problems): `j k` move, `gg G` go to the first or
last row, `h l` fold or unfold, `o` opens, `/` filters, and `d` discards in Source Control.

Vim's window keys (`⌃w v`, `⌃w s`, `⌃w h/j/k/l` between panes) are not supported yet.

---

## Closing, detaching and coming back

Scry has two parts: the window you see, and a **background server** that runs your terminals and
holds your unsaved edits. This is what lets agents keep going without the window.

- **Closing the window** detaches. Everything keeps running. Open Scry again and every project,
  tab, terminal screen and unsaved edit comes back
- **Closing a project** with running terminals or unsaved edits asks **Detach** (keep them for
  later), **Stop** (end the shells and drop the edits) or Cancel
- **Quit Server** (in the Scry menu) or `scry --kill-server` stops the server and everything in it
- The server stops itself after ten idle minutes when nothing is left: no window, no terminals
  and no unsaved edits

**Session restore**: projects, tabs, splits, open files and the window's position come back when
you relaunch. Diff panes aren't restored because they follow the live state of the repository.

**A throwaway window**: `scry --new-instance .` opens a window that doesn't read or save your
session.

The same server runs on other machines too. See [Remote projects](remote.md).

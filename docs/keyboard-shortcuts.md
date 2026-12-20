# Keyboard shortcuts

Scry uses VS Code's default shortcuts wherever there is one, so most of your muscle memory
carries over. Keys are shown for macOS.

Two rules are worth knowing:

- **In a terminal**, every key goes to the program running there, except **⌘ shortcuts** and
  **⌃⇧ + letter** chords (such as ⌃⇧G). Those still reach Scry, as in VS Code's terminal. Esc
  goes to the program, so you can interrupt an agent
- **With vim on**, vim gets plain and ⌃ keys. ⌘, ⌃⇧ and ⌃⌥ chords always go to Scry, so ⇧⌘E
  and ⌃⇧G work even while you're in a file

Contents: [Window and projects](#window-and-projects) ·
[Tabs and panes](#tabs-and-panes) · [Side pane](#side-pane) · [Files](#files) ·
[Find and replace](#find-and-replace-in-a-file) · [Code intelligence](#code-intelligence) ·
[Quick Open](#quick-open) · [Diffs](#diffs) · [Source Control](#source-control) ·
[Explorer](#explorer) · [Search](#search) · [Problems](#problems) · [Terminal](#terminal) ·
[Vim](#vim) · [Linux and Windows](#linux-and-windows)

---

## Window and projects

| Keys | Action |
|---|---|
| ⌘O | open a folder as a project |
| ⌘⇧O | Open Remote… (connect to another machine) |
| ⌃Tab / ⌃⇧Tab | next / previous project |
| ⌘K ⌘T | pick a colour theme |
| ⌘Q | quit the window (your terminals keep running in the background) |

## Tabs and panes

| Keys | Action |
|---|---|
| ⌘T or ⌃⇧\` | new tab with a terminal |
| ⌘W | close the focused pane (closes the project once none are left) |
| ⌘1 … ⌘8 | go to tab 1 … 8 |
| ⌘9 | go to the last tab |
| ⌘⇧] / ⌘⇧[ | next / previous tab |
| ⌘\\ | split the pane to the right |
| ⌘K ⌘\\ | split the pane down |
| ⌘K ⌘← ⌘→ ⌘↑ ⌘↓ | focus the neighbouring pane |
| ⌘⇧↵ | zoom the pane to fill the tab (again to restore) |
| ⌘\` | jump to the last terminal, and back to the file list |

## Side pane

| Keys | Action |
|---|---|
| ⌘B | show or hide the side pane |
| ⇧⌘E | show the Explorer |
| ⌃⇧G | show Source Control |
| ⇧⌘F | show Search |
| ⌘J | show or hide the bottom panel |
| ⇧⌘M | show Problems |
| Tab | move between the side list and the diff |

## Files

| Keys | Action |
|---|---|
| ⌘S | save |
| ⌘P | Quick Open (go to a file, line or symbol) |
| ⌥⌘C | copy the location, such as `main.rs:10` or `main.rs:10-14` |
| ⌥⌘K | Add to Agent: type `@file#L10-20` into the agent's terminal |
| ⌘⇧V | Markdown preview in place (again to go back) |
| ⌘K V | Markdown preview to the side (again to close) |

## Find and replace in a file

| Keys | Action |
|---|---|
| ⌘F | find |
| ⌥⌘F | find and replace |
| Enter, F3, ⌘G | next match |
| ⇧Enter, ⇧F3, ⇧⌘G | previous match |
| ⌥Enter | select every match (multiple cursors) |
| Enter (in the replace field) | replace this match and go to the next |
| ⌘Enter | replace all |
| ⌥⌘C / ⌥⌘W / ⌥⌘R | match case / whole word / regular expression |
| Tab / ⇧Tab | switch between the find and replace fields |
| Esc | close |

## Code intelligence

These need a language server for the file (see [Configuration](configuration.md#language-servers)).

| Keys | Action |
|---|---|
| F12 or ⌘-click | go to definition |
| F2 | rename symbol (Enter to confirm, Esc to cancel) |
| ⌘. | code actions and quick fixes |
| ⌃Space | show completions |
| ↑ ↓ or ⌃N ⌃P | move in the completion list |
| Enter or Tab | accept a completion |
| F8 / ⇧F8 | next / previous problem |

## Quick Open

| Keys | Action |
|---|---|
| ⌘P | open Quick Open |
| ↑ ↓, ⌃N ⌃P, or ⌘P again | move the selection |
| Enter | open the selected item |
| Esc | close |

What you can type: see [Quick Open](user-guide.md#quick-open) in the user guide.

## Diffs

| Keys | Action |
|---|---|
| F7 / ⇧F7 | next / previous change (from anywhere) |
| ⌃⌘1 / ⌃⌘2 | side-by-side / inline view |
| ⌘E, Enter, or o | open the file at the current line |
| Esc | back to the file list |

## Source Control

| Keys | Action |
|---|---|
| ↑ ↓, Home, End | move |
| ← → | fold / unfold a group or folder |
| Space | stage the file (unstage it in Staged Changes; folds a header or folder) |
| Enter | open the selected file's diff |
| ⌘⌫ | discard the selected file, group or folder (asks first) |
| / or ⌘F | focus the filter |
| ⌘Enter | commit |
| Esc | leave the commit box, or clear the filter |

## Explorer

| Keys | Action |
|---|---|
| ↑ ↓, Home, End | move |
| ← → | fold / unfold a folder |
| Space | fold / unfold |
| Enter | open the file |
| A / ⇧A | new file / new folder |
| V | open to the side |
| R | rename |
| X / Y / ⌘V | cut / copy / paste |
| ⌘⌫ | move to Trash (asks first) |
| ⌥⌘C | copy path |
| ⌥⇧⌘R | copy relative path |
| ⌥⌘R | reveal in Finder |
| Enter / Esc | confirm / cancel a name you're typing |

## Search

| Keys | Action |
|---|---|
| ⇧⌘F | open Search (filled with the selected text) |
| Enter (in a field) | move to the results (searching happens as you type) |
| ⌥⌘C / ⌥⌘W / ⌥⌘R | match case / whole word / regular expression |
| ⌘Enter | replace all |
| ↑ ↓, Home, End, ← → | move and fold in the results |
| Enter | go to the match |
| Esc | back to the editor |

## Problems

| Keys | Action |
|---|---|
| ⇧⌘M | open Problems |
| ↑ ↓, Home, End, ← → | move and fold |
| Enter | go to the problem |
| / | focus the filter |
| Esc | back to the editor |

## Terminal

| Keys | Action |
|---|---|
| ⌘C | copy the selection |
| ⌘V | paste |
| ⌘A | select all |
| ⌥ + drag | select a rectangle |
| ⇧ + drag | select text in programs that use the mouse (vim, htop, agents) |

## Vim

With vim on (the default), you also get vim's keys. This is a summary. The
[user guide](user-guide.md#vim-mode) has the full list.

| Where | Keys |
|---|---|
| Lists (Source Control, Explorer, Search, Problems) | `j` `k` move, `gg` `G` first / last, `h` `l` fold / unfold, `o` open, `/` filter |
| Source Control list | `d` discard, `]c` `[c` next / previous change |
| Diffs | all motions, `]c` `[c` changes, `zo` `za` `zc` `zM` `zR` folds, `⌃w h` / `⌃w l` other side, `:split` / `:inline` |
| Files | Normal, Insert, Visual, Visual Line and Visual Block modes, operators, text objects, registers, `.` repeat |
| Code intelligence | `gd` definition, `K` hover, `grn` rename, `gra` code actions, `]d` `[d` problems |
| Tabs | `gt` / `gT` next / previous tab |

## Linux and Windows

The app runs on macOS. On Linux and Windows builds, ⌘ shortcuts use Ctrl, with these
differences: Ctrl+B toggles the side pane (except in a terminal or a vim editor, where it stays
the program's), Ctrl+J the bottom panel, Ctrl+H find and replace, and Ctrl+Alt+V reveals a file in
the file manager.

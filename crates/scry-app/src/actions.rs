//! App-wide actions and their default key bindings (spec Article 5).

use gpui::{App, KeyBinding, actions};

actions!(
    scry,
    [
        Quit,
        QuitServer,
        OpenProject,
        OpenRemote,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        ActivateTab1,
        ActivateTab2,
        ActivateTab3,
        ActivateTab4,
        ActivateTab5,
        ActivateTab6,
        ActivateTab7,
        ActivateTab8,
        ActivateLastTab,
        ToggleFileList,
        ToggleAgentPanel,
        FocusAgentPrompt,
        CopyAgentSelection,
        ShowExplorer,
        ShowSourceControl,
        SaveFile,
        NextProject,
        PreviousProject,
        ShowSideBySide,
        ShowInline,
        ToggleDiffMode,
        OpenFile,
        FocusOtherPane,
        FocusFileList,
        FocusTerminal,
        GoToFile,
        NewTerminal,
        SplitRight,
        SplitDown,
        ToggleZoomPane,
        ToggleFloatPane,
        ClearTerminal,
        FocusGroupLeft,
        FocusGroupRight,
        FocusGroupUp,
        FocusGroupDown,
        SelectColorTheme,
        TogglePanel,
        ShowProblems,
        NextProblem,
        PreviousProblem,
    ]
);

// Problems (key context "Problems"; spec 11.9).
actions!(problems, [LeaveProblems]);

// Quick Open's box (key context "QuickOpen").
actions!(quick_open, [SelectNextResult, SelectPreviousResult, ConfirmResult, DismissQuickOpen]);
// The agent panel (spec 14.2, 14.3).
actions!(
    agent,
    [SendAgentPrompt, NewAgentThread, CancelAgentTurn, EditAgentPlan, ApproveAgentPlan, CompletionNext, CompletionPrevious, AcceptCompletion, DismissCompletion]
);

// File list (key context "FileList"; spec 10.2).
actions!(
    file_list,
    [SelectNext, SelectPrevious, SelectFirst, SelectLast, Collapse, Expand, ToggleGroup, OpenSelected, FocusFilter]
);

// Diff view (key context "DiffView").
actions!(diff_view, [NextChange, PreviousChange]);

// Filter field (key context "FileFilter").
actions!(file_filter, [ClearFilter, AcceptFilter]);

// Rename symbol (spec 11.7): F2 in the editor, Enter / Esc in the rename box.
actions!(rename, [RenameSymbol, ConfirmRename, CancelRename]);

// ⌃Space: Scry's completion list (spec 11.4).
actions!(completion, [TriggerSuggest]);

// ⌥⌘C in a file tab: copy `name.rs:10` / `name.rs:10-14`.
actions!(file_editor, [CopyLocation, AddToAgent]);

// Commit message field (key context "CommitBox").
actions!(commit_box, [CommitChanges, LeaveCommitBox]);

// Source control keys in the file list.
actions!(file_list_scm, [DiscardSelected]);

// The terminal's copy, paste and select all (key context "Terminal"; its context menu, spec 12.1).
actions!(terminal, [TerminalCopy, TerminalPaste, TerminalSelectAll]);

// Explorer context-menu operations (spec 7.2), plus the inline name row's keys.
actions!(
    explorer,
    [
        NewFile,
        NewFolder,
        OpenToSide,
        RevealInFinder,
        CutFile,
        CopyFile,
        PasteFile,
        CopyFilePath,
        CopyRelativePath,
        RenameFile,
        DeleteFile,
        ConfirmName,
        CancelName,
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-o", OpenProject, None),
        KeyBinding::new("cmd-shift-o", OpenRemote, None),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        // ⌃Tab cycles projects; a project's tabs keep ⌘⇧] / ⌘⇧[ (spec 5.1).
        KeyBinding::new("ctrl-tab", NextProject, None),
        KeyBinding::new("ctrl-shift-tab", PreviousProject, None),
        KeyBinding::new("cmd-s", SaveFile, None),
        // Language server actions in the editor (GPUI Kit's editor has no keys for them).
        KeyBinding::new("f12", gpui_kit::component::input::GoToDefinition, Some("Input")),
        KeyBinding::new("ctrl-space", TriggerSuggest, Some("Input")),
        KeyBinding::new("cmd-.", gpui_kit::component::input::ToggleCodeActions, Some("Input")),
        KeyBinding::new("f2", RenameSymbol, Some("Input")),
        KeyBinding::new("cmd-alt-c", CopyLocation, Some("Input")),
        // A mention of the file (and selected lines) typed into the agent's terminal (spec 12.7).
        KeyBinding::new("cmd-alt-k", AddToAgent, Some("Input")),
        KeyBinding::new("enter", ConfirmRename, Some("RenameBox")),
        KeyBinding::new("escape", CancelRename, Some("RenameBox")),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-1", ActivateTab1, None),
        KeyBinding::new("cmd-2", ActivateTab2, None),
        KeyBinding::new("cmd-3", ActivateTab3, None),
        KeyBinding::new("cmd-4", ActivateTab4, None),
        KeyBinding::new("cmd-5", ActivateTab5, None),
        KeyBinding::new("cmd-6", ActivateTab6, None),
        KeyBinding::new("cmd-7", ActivateTab7, None),
        KeyBinding::new("cmd-8", ActivateTab8, None),
        KeyBinding::new("cmd-9", ActivateLastTab, None),
        KeyBinding::new("cmd-b", ToggleFileList, None),
        KeyBinding::new("escape", CancelAgentTurn, Some("AgentPanel")),
        KeyBinding::new("cmd-n", NewAgentThread, Some("AgentPanel")),
        KeyBinding::new("cmd-e", EditAgentPlan, Some("AgentPanel")),
        KeyBinding::new("cmd-enter", ApproveAgentPlan, Some("AgentPanel")),
        // Text selected in a thread (14.2), while the thread (not the prompt) has focus.
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", CopyAgentSelection, Some("AgentThread")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", CopyAgentSelection, Some("AgentThread")),
        // The prompt's `@` / `/` list (14.2): bound at the text area's own level so these win over
        // its own keys, only while the list is open.
        KeyBinding::new("down", CompletionNext, Some("AgentCompleting > Input")),
        KeyBinding::new("ctrl-n", CompletionNext, Some("AgentCompleting > Input")),
        KeyBinding::new("up", CompletionPrevious, Some("AgentCompleting > Input")),
        KeyBinding::new("ctrl-p", CompletionPrevious, Some("AgentCompleting > Input")),
        KeyBinding::new("enter", AcceptCompletion, Some("AgentCompleting > Input")),
        KeyBinding::new("tab", AcceptCompletion, Some("AgentCompleting > Input")),
        KeyBinding::new("escape", DismissCompletion, Some("AgentCompleting > Input")),
        // VS Code's keys elsewhere; the terminal keeps ⌃B (tmux, shells).
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-b", ToggleFileList, Some("!Terminal")),
        KeyBinding::new("cmd-shift-e", ShowExplorer, None),
        // The bottom panel and Problems (spec 5.2, 11.9); next / previous diagnostic (11.3).
        KeyBinding::new("cmd-j", TogglePanel, None),
        KeyBinding::new("cmd-shift-m", ShowProblems, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-j", TogglePanel, Some("!Terminal")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-m", ShowProblems, None),
        KeyBinding::new("f8", NextProblem, None),
        KeyBinding::new("shift-f8", PreviousProblem, None),
        KeyBinding::new("down", SelectNext, Some("Problems")),
        KeyBinding::new("up", SelectPrevious, Some("Problems")),
        KeyBinding::new("home", SelectFirst, Some("Problems")),
        KeyBinding::new("end", SelectLast, Some("Problems")),
        KeyBinding::new("left", Collapse, Some("Problems")),
        KeyBinding::new("right", Expand, Some("Problems")),
        KeyBinding::new("space", ToggleGroup, Some("Problems")),
        KeyBinding::new("enter", OpenSelected, Some("Problems")),
        KeyBinding::new("/", FocusFilter, Some("Problems")),
        KeyBinding::new("escape", LeaveProblems, Some("Problems")),
        KeyBinding::new("ctrl-shift-g", ShowSourceControl, None),
        KeyBinding::new("ctrl-cmd-1", ShowSideBySide, None),
        KeyBinding::new("ctrl-cmd-2", ShowInline, None),
        // The selected change's file in a file tab at the diff's line (spec 9.1).
        KeyBinding::new("cmd-e", OpenFile, None),
        KeyBinding::new("cmd-`", FocusTerminal, None),
        // Terminals and editor groups (spec 9.8, 12.1).
        KeyBinding::new("ctrl-shift-`", NewTerminal, None),
        KeyBinding::new("ctrl-~", NewTerminal, None),
        KeyBinding::new("cmd-\\", SplitRight, None),
        KeyBinding::new("cmd-k cmd-\\", SplitDown, None),
        // Full: the focused pane fills its tab (spec 9.8).
        KeyBinding::new("cmd-shift-enter", ToggleZoomPane, None),
        // The terminal's ⌘C / ⌘V / ⌘A (its context menu shows them; spec 12.1).
        KeyBinding::new("cmd-c", TerminalCopy, Some("Terminal")),
        KeyBinding::new("cmd-v", TerminalPaste, Some("Terminal")),
        KeyBinding::new("cmd-a", TerminalSelectAll, Some("Terminal")),
        KeyBinding::new("cmd-k cmd-left", FocusGroupLeft, None),
        KeyBinding::new("cmd-k cmd-right", FocusGroupRight, None),
        KeyBinding::new("cmd-k cmd-up", FocusGroupUp, None),
        KeyBinding::new("cmd-k cmd-down", FocusGroupDown, None),
        // The colour theme picker, as in VS Code (spec 4.2).
        KeyBinding::new("cmd-k cmd-t", SelectColorTheme, None),
        KeyBinding::new("cmd-p", GoToFile, None),
        KeyBinding::new("down", SelectNextResult, Some("QuickOpen")),
        KeyBinding::new("ctrl-n", SelectNextResult, Some("QuickOpen")),
        KeyBinding::new("up", SelectPreviousResult, Some("QuickOpen")),
        KeyBinding::new("ctrl-p", SelectPreviousResult, Some("QuickOpen")),
        KeyBinding::new("enter", ConfirmResult, Some("QuickOpen")),
        KeyBinding::new("escape", DismissQuickOpen, Some("QuickOpen")),
        // Tab switches between the file list and the diff; Esc in the diff goes back to the list.
        KeyBinding::new("tab", FocusOtherPane, Some("FileList")),
        KeyBinding::new("tab", FocusOtherPane, Some("DiffView && !ext_keys")),
        KeyBinding::new("escape", FocusFileList, Some("DiffView && !ext_keys")),
        KeyBinding::new("enter", OpenFile, Some("DiffView && !ext_keys")),
        KeyBinding::new("o", OpenFile, Some("DiffView && !ext_keys")),
        // File list and Explorer: arrows (an extension adds letters: vim's j / k / g g …, spec 13.4).
        KeyBinding::new("tab", FocusOtherPane, Some("Explorer")),
        KeyBinding::new("down", SelectNext, Some("Explorer")),
        KeyBinding::new("up", SelectPrevious, Some("Explorer")),
        KeyBinding::new("home", SelectFirst, Some("Explorer")),
        KeyBinding::new("end", SelectLast, Some("Explorer")),
        KeyBinding::new("left", Collapse, Some("Explorer")),
        KeyBinding::new("right", Expand, Some("Explorer")),
        KeyBinding::new("space", ToggleGroup, Some("Explorer")),
        KeyBinding::new("enter", OpenSelected, Some("Explorer")),
        // Explorer context-menu operations (spec 7.2). While the inline name row is open the tree
        // uses the "ExplorerEditing" context instead, so these letters reach the text field.
        KeyBinding::new("a", NewFile, Some("Explorer")),
        KeyBinding::new("shift-a", NewFolder, Some("Explorer")),
        KeyBinding::new("v", OpenToSide, Some("Explorer")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-cmd-r", RevealInFinder, Some("Explorer")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-ctrl-v", RevealInFinder, Some("Explorer")),
        KeyBinding::new("x", CutFile, Some("Explorer")),
        KeyBinding::new("y", CopyFile, Some("Explorer")),
        KeyBinding::new("cmd-v", PasteFile, Some("Explorer")),
        KeyBinding::new("alt-cmd-c", CopyFilePath, Some("Explorer")),
        KeyBinding::new("alt-shift-cmd-r", CopyRelativePath, Some("Explorer")),
        KeyBinding::new("r", RenameFile, Some("Explorer")),
        KeyBinding::new("cmd-backspace", DeleteFile, Some("Explorer")),
        KeyBinding::new("enter", ConfirmName, Some("ExplorerInput")),
        KeyBinding::new("escape", CancelName, Some("ExplorerInput")),
        KeyBinding::new("down", SelectNext, Some("FileList")),
        KeyBinding::new("up", SelectPrevious, Some("FileList")),
        KeyBinding::new("home", SelectFirst, Some("FileList")),
        KeyBinding::new("end", SelectLast, Some("FileList")),
        KeyBinding::new("left", Collapse, Some("FileList")),
        KeyBinding::new("right", Expand, Some("FileList")),
        KeyBinding::new("space", ToggleGroup, Some("FileList")),
        KeyBinding::new("enter", OpenSelected, Some("FileList")),
        KeyBinding::new("/", FocusFilter, Some("FileList")),
        KeyBinding::new("cmd-f", FocusFilter, None),
        // Diff: next/previous change (`]c` `[c`; VS Code's F7 / ⇧F7 from anywhere).
        KeyBinding::new("] c", NextChange, Some("DiffView && !ext_keys")),
        KeyBinding::new("[ c", PreviousChange, Some("DiffView && !ext_keys")),
        KeyBinding::new("f7", NextChange, None),
        KeyBinding::new("shift-f7", PreviousChange, None),
        KeyBinding::new("cmd-enter", CommitChanges, Some("CommitBox")),
        KeyBinding::new("cmd-enter", CommitChanges, Some("FileList")),
        KeyBinding::new("cmd-backspace", DiscardSelected, Some("FileList")),
        KeyBinding::new("escape", LeaveCommitBox, Some("CommitBox")),
        KeyBinding::new("escape", ClearFilter, Some("FileFilter")),
        KeyBinding::new("enter", AcceptFilter, Some("FileFilter")),
        KeyBinding::new("down", AcceptFilter, Some("FileFilter")),
    ]);
    // The agent panel's own keys, while it can be opened (spec Article 14).
    if crate::agent_panel::AGENT_PANEL {
        cx.bind_keys([
            KeyBinding::new("cmd-alt-b", ToggleAgentPanel, None),
            KeyBinding::new("cmd-l", FocusAgentPrompt, None),
            #[cfg(not(target_os = "macos"))]
            KeyBinding::new("ctrl-alt-b", ToggleAgentPanel, Some("!Terminal")),
        ]);
    }
}

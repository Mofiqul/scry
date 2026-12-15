//! An agent thread's transcript (spec 14.2): what was said, the tool calls, plans and permission
//! requests, built by folding in the agent's ACP `session/update`s. Plain data, so whoever holds
//! the agent's connection (the server, client-server.md 4.9) and whoever draws it build the same
//! transcript: the holder makes each [`Change`] and sends it on, and both apply it with
//! [`Transcript::change`].

use std::path::PathBuf;

use agent_client_protocol::v1::schema::{
    ContentBlock, PermissionOption, PermissionOptionId, PlanEntryStatus, RequestPermissionRequest, SessionModeState, SessionUpdate, ToolCallContent, ToolCallStatus,
    ToolKind,
};
use serde::{Deserialize, Serialize};

use crate::session::SavedEntry;

/// A thread's transcript, and what the agent told it about itself.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub title: String,
    pub entries: Vec<Entry>,
    /// The agent's modes (e.g. Claude's plan mode), and the current one.
    pub modes: Option<SessionModeState>,
    /// The agent's `/` commands: name and description.
    pub commands: Vec<(String, String)>,
    /// Plan files the agent wrote (Claude Code's `~/.claude/plans/*.md`), newest last.
    pub plan_files: Vec<PathBuf>,
    /// When the last prompt was sent (unix milliseconds): the running card's timer (14.2).
    #[serde(default)]
    pub turn_started: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    User(String),
    Agent(String),
    Thought(String),
    Tool(Tool),
    Plan(Vec<(String, PlanEntryStatus)>),
    Permission(Permission),
    Notice(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub id: String,
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolCallStatus,
    pub text: String,
    /// Edits: path, old text (none for a new file), new text.
    pub diffs: Vec<(PathBuf, Option<String>, String)>,
    /// The server terminals its command runs in (`terminal/*`, 14.2), by id.
    #[serde(default)]
    pub terminals: Vec<u64>,
    pub raw_input: Option<serde_json::Value>,
}

/// A permission request (14.2), or a plan to approve (14.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Permission {
    /// Which request this is, to answer it by.
    pub request: u64,
    pub title: String,
    pub options: Vec<PermissionOption>,
    /// Still waiting for an answer (not answered, and the agent hasn't ended).
    pub pending: bool,
    /// The option chosen (its name), once answered.
    pub chosen: Option<String>,
    /// When this asks to leave planning: the plan.
    pub plan: Option<PlanRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRequest {
    pub text: String,
    /// The agent's own plan file, which it reads back when approved.
    pub agent_file: Option<PathBuf>,
    /// Where Scry wrote the plan for editing, once opened.
    pub scry_file: Option<PathBuf>,
}

/// One change to a transcript, as the server sends it to clients (client-server.md 4.9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// What the agent sent (`session/update`).
    Update { update: SessionUpdate },
    /// A prompt you sent, and when the server sent it on (unix milliseconds; the running card's
    /// timer, 14.2). The time travels in the change so every client has the same one.
    Prompt {
        text: String,
        #[serde(default)]
        at: Option<u64>,
    },
    /// The agent asks permission; `request` is how it's answered.
    Ask { request: u64, asked: RequestPermissionRequest },
    Answer { request: u64, option: usize },
    Notice { text: String },
    /// The agent is ready: its name (titles a new thread) and modes.
    Ready { agent: Option<String>, modes: Option<SessionModeState> },
    SetMode { mode: String },
    /// The agent ended: nothing waits for an answer any more.
    End,
}

/// Where a thread's agent is (spec 14.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "why", rename_all = "snake_case")]
pub enum ThreadStatus {
    /// Kept from before: no agent yet; it starts (in its session) on the next prompt.
    Saved,
    Starting,
    Idle,
    Working,
    /// The agent exited or failed, and why.
    Ended(String),
}

impl ThreadStatus {
    /// A turn is running or about to (the agent is busy for its thread).
    pub fn is_busy(&self) -> bool {
        matches!(self, ThreadStatus::Starting | ThreadStatus::Working)
    }
}

/// A kept thread keeps its last this-many entries, each cut to this many characters.
pub const SAVED_ENTRIES: usize = 300;
const SAVED_CHARS: usize = 20_000;

impl Transcript {
    /// Applies a change, as the server did when it made it.
    pub fn change(&mut self, change: &Change) {
        match change {
            Change::Update { update } => self.apply(update.clone()),
            Change::Prompt { text, at } => {
                self.prompt(text);
                if at.is_some() {
                    self.turn_started = *at;
                }
            }
            Change::Ask { request, asked } => self.ask(*request, asked),
            Change::Answer { request, option } => {
                self.answer(*request, *option);
            }
            Change::Notice { text } => self.entries.push(Entry::Notice(text.clone())),
            Change::Ready { agent, modes } => {
                self.modes = modes.clone();
                if let Some(name) = agent
                    && self.entries.is_empty()
                {
                    self.title = format!("New thread with {name}");
                }
            }
            Change::SetMode { mode } => {
                if let Some(modes) = &mut self.modes {
                    modes.current_mode_id = mode.clone().into();
                }
            }
            Change::End => self.end(),
        }
    }

    /// Folds a session update in: chunks extend the last reply or thought, tool calls are added
    /// and updated in place, the plan replaces the last one.
    pub fn apply(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                let text = block_text(&chunk.content);
                match self.entries.last_mut() {
                    Some(Entry::Agent(existing)) => existing.push_str(&text),
                    _ => self.entries.push(Entry::Agent(text)),
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                let text = block_text(&chunk.content);
                match self.entries.last_mut() {
                    Some(Entry::Thought(existing)) => existing.push_str(&text),
                    _ => self.entries.push(Entry::Thought(text)),
                }
            }
            SessionUpdate::UserMessageChunk(chunk) => {
                let text = block_text(&chunk.content);
                match self.entries.last_mut() {
                    Some(Entry::User(existing)) => existing.push_str(&text),
                    _ => self.entries.push(Entry::User(text)),
                }
            }
            SessionUpdate::ToolCall(call) => {
                let mut tool = Tool {
                    id: call.tool_call_id.0.to_string(),
                    title: call.title,
                    kind: call.kind,
                    status: call.status,
                    text: String::new(),
                    diffs: Vec::new(),
                    terminals: Vec::new(),
                    raw_input: call.raw_input,
                };
                set_content(&mut tool, &call.content);
                self.note_plan_file(&tool.kind, tool.raw_input.as_ref());
                self.entries.push(Entry::Tool(tool));
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                let fields = update.fields;
                let Some(tool) = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Tool(tool) if tool.id == id => Some(tool),
                    _ => None,
                }) else {
                    return;
                };
                if let Some(title) = fields.title {
                    tool.title = title;
                }
                if let Some(kind) = fields.kind {
                    tool.kind = kind;
                }
                if let Some(status) = fields.status {
                    tool.status = status;
                }
                if let Some(raw) = fields.raw_input {
                    tool.raw_input = Some(raw);
                }
                if let Some(content) = fields.content {
                    set_content(tool, &content);
                }
                let (kind, raw) = (tool.kind, tool.raw_input.clone());
                self.note_plan_file(&kind, raw.as_ref());
            }
            SessionUpdate::Plan(plan) => {
                let entries = plan.entries.into_iter().map(|e| (e.content, e.status)).collect();
                match self.entries.last_mut() {
                    Some(Entry::Plan(existing)) => *existing = entries,
                    _ => self.entries.push(Entry::Plan(entries)),
                }
            }
            SessionUpdate::AvailableCommandsUpdate(update) => {
                self.commands = update.available_commands.into_iter().map(|c| (c.name, c.description)).collect();
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                if let Some(modes) = &mut self.modes {
                    modes.current_mode_id = update.current_mode_id;
                }
            }
            SessionUpdate::SessionInfoUpdate(info) => {
                if let Some(Some(title)) = serde_json::to_value(&info).ok().map(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_string)) {
                    self.title = title;
                }
            }
            _ => {}
        }
    }

    /// A prompt you sent; the first one names the thread.
    pub fn prompt(&mut self, text: &str) {
        if self.entries.iter().all(|e| !matches!(e, Entry::User(_))) {
            self.title = text.lines().next().unwrap_or_default().chars().take(60).collect();
        }
        self.entries.push(Entry::User(text.to_string()));
    }

    /// The files the thread changed (the change bar, 14.2): one per path, in the order first
    /// edited, with the lines added and removed across its edits. Failed edits don't count.
    pub fn edits(&self) -> Vec<FileEdit> {
        let mut edits: Vec<FileEdit> = Vec::new();
        for entry in &self.entries {
            let Entry::Tool(tool) = entry else { continue };
            if tool.status == ToolCallStatus::Failed {
                continue;
            }
            let running = matches!(tool.status, ToolCallStatus::Pending | ToolCallStatus::InProgress);
            for (path, old, new) in &tool.diffs {
                let (added, removed) = diff_stats(old.as_deref(), new);
                let at = match edits.iter().position(|e| e.path == *path) {
                    Some(at) => at,
                    None => {
                        edits.push(FileEdit { path: path.clone(), added: 0, removed: 0, created: old.is_none(), running: false });
                        edits.len() - 1
                    }
                };
                let edit = &mut edits[at];
                edit.added += added;
                edit.removed += removed;
                edit.running |= running;
            }
        }
        edits
    }

    /// The latest plan's progress (the running card, 14.2), if the agent sent one.
    pub fn tasks(&self) -> Option<Tasks> {
        let plan = self.entries.iter().rev().find_map(|e| match e {
            Entry::Plan(plan) => Some(plan),
            _ => None,
        })?;
        let done = plan.iter().filter(|(_, s)| *s == PlanEntryStatus::Completed).count();
        let current = plan
            .iter()
            .position(|(_, s)| *s == PlanEntryStatus::InProgress)
            .or_else(|| plan.iter().position(|(_, s)| *s == PlanEntryStatus::Pending))
            .map(|i| (i + 1, plan[i].0.clone()));
        Some(Tasks { done, total: plan.len(), current })
    }

    /// The tool call running now (the last one pending or in progress).
    pub fn running_tool(&self) -> Option<&Tool> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Tool(tool) if matches!(tool.status, ToolCallStatus::Pending | ToolCallStatus::InProgress) => Some(tool),
            _ => None,
        })
    }

    /// Adds a permission request as `request`, finding the plan in it when it asks to leave
    /// planning (14.3).
    pub fn ask(&mut self, request: u64, asked: &RequestPermissionRequest) {
        let id = asked.tool_call.tool_call_id.0.to_string();
        let fields = &asked.tool_call.fields;
        let earlier = self.entries.iter().rev().find_map(|e| match e {
            Entry::Tool(tool) if tool.id == id => Some(tool),
            _ => None,
        });
        let title = fields.title.clone().or_else(|| earlier.map(|t| t.title.clone())).unwrap_or_else(|| "Permission".into());
        let raw = fields.raw_input.clone().or_else(|| earlier.and_then(|t| t.raw_input.clone()));
        let text = fields.content.as_deref().map(content_text).unwrap_or_default();
        let plan = plan_request(fields.kind.as_ref(), raw.as_ref(), &text, &self.plan_files);
        self.entries.push(Entry::Permission(Permission { request, title, options: asked.options.clone(), pending: true, chosen: None, plan }));
    }

    /// Answers a waiting request with its `option`th option: the option's id, or none when it
    /// isn't waiting any more (answered already, or the agent ended).
    pub fn answer(&mut self, request: u64, option: usize) -> Option<PermissionOptionId> {
        let permission = self.permission_mut(request).filter(|p| p.pending)?;
        let chosen = permission.options.get(option)?.clone();
        permission.pending = false;
        permission.chosen = Some(chosen.name);
        Some(chosen.option_id)
    }

    pub fn permission(&self, request: u64) -> Option<&Permission> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Permission(p) if p.request == request => Some(p),
            _ => None,
        })
    }

    pub fn permission_mut(&mut self, request: u64) -> Option<&mut Permission> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Permission(p) if p.request == request => Some(p),
            _ => None,
        })
    }

    /// The agent ended: nothing waits for an answer any more.
    pub fn end(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Permission(permission) = entry {
                permission.pending = false;
            }
        }
    }

    /// The transcript as kept: what was said and the tool calls; plans and answered questions are
    /// left out (they were for then). Only the last [`SAVED_ENTRIES`].
    pub fn saved(&self) -> Vec<SavedEntry> {
        let cut = |text: &str| text.chars().take(SAVED_CHARS).collect::<String>();
        let name = |value: serde_json::Result<serde_json::Value>| value.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let saved: Vec<SavedEntry> = self
            .entries
            .iter()
            .filter_map(|entry| {
                Some(match entry {
                    Entry::User(text) => SavedEntry::User { text: cut(text) },
                    Entry::Agent(text) => SavedEntry::Agent { text: cut(text) },
                    Entry::Thought(text) => SavedEntry::Thought { text: cut(text) },
                    Entry::Tool(tool) => SavedEntry::Tool {
                        title: tool.title.clone(),
                        kind: name(serde_json::to_value(tool.kind)),
                        status: name(serde_json::to_value(tool.status)),
                        text: cut(&tool.text),
                        raw_input: tool.raw_input.as_ref().map(|raw| raw.to_string()),
                    },
                    Entry::Notice(text) => SavedEntry::Notice { text: cut(text) },
                    Entry::Plan(_) | Entry::Permission(_) => return None,
                })
            })
            .collect();
        let skip = saved.len().saturating_sub(SAVED_ENTRIES);
        saved.into_iter().skip(skip).collect()
    }

    /// A kept transcript, read back.
    pub fn restored(title: &str, saved: &[SavedEntry]) -> Self {
        Self { title: title.to_string(), entries: saved.iter().map(restored_entry).collect(), ..Self::default() }
    }

    /// Remembers a markdown file the agent writes under a `plans` folder (Claude Code's plan file).
    fn note_plan_file(&mut self, kind: &ToolKind, raw: Option<&serde_json::Value>) {
        if !matches!(kind, ToolKind::Edit) {
            return;
        }
        let Some(path) = raw.and_then(|raw| ["file_path", "filePath", "path"].iter().find_map(|k| raw.get(k)?.as_str())) else { return };
        if is_plan_path(path) {
            let path = PathBuf::from(path);
            self.plan_files.retain(|p| p != &path);
            self.plan_files.push(path);
        }
    }
}

fn restored_entry(saved: &SavedEntry) -> Entry {
    match saved {
        SavedEntry::User { text } => Entry::User(text.clone()),
        SavedEntry::Agent { text } => Entry::Agent(text.clone()),
        SavedEntry::Thought { text } => Entry::Thought(text.clone()),
        SavedEntry::Tool { title, kind, status, text, raw_input } => Entry::Tool(Tool {
            id: String::new(),
            title: title.clone(),
            kind: serde_json::from_value(serde_json::Value::String(kind.clone())).unwrap_or(ToolKind::Other),
            status: serde_json::from_value(serde_json::Value::String(status.clone())).unwrap_or(ToolCallStatus::Completed),
            text: text.clone(),
            diffs: Vec::new(),
            terminals: Vec::new(),
            raw_input: raw_input.as_deref().and_then(|raw| serde_json::from_str(raw).ok()),
        }),
        SavedEntry::Notice { text } => Entry::Notice(text.clone()),
    }
}

/// Whether an update is part of the conversation (what a loaded session replays), rather than
/// the agent's commands or mode.
pub fn is_replayed(update: &SessionUpdate) -> bool {
    matches!(
        update,
        SessionUpdate::UserMessageChunk(_) | SessionUpdate::AgentMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_) | SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_) | SessionUpdate::Plan(_)
    )
}

/// Whether a permission request asks to leave planning, and its plan (14.3): a `plan` in the
/// tool's input (Claude's `ExitPlanMode`), or a mode switch carrying text. The agent's own plan
/// file is the one named in the input, else the last one it wrote.
pub fn plan_request(kind: Option<&ToolKind>, raw: Option<&serde_json::Value>, content_text: &str, plan_files: &[PathBuf]) -> Option<PlanRequest> {
    let named = raw.and_then(|raw| ["planFilePath", "plan_file_path", "planFile"].iter().find_map(|k| raw.get(k)?.as_str())).map(PathBuf::from);
    let text = raw.and_then(|raw| raw.get("plan")?.as_str().map(str::to_string)).or_else(|| {
        (matches!(kind, Some(ToolKind::SwitchMode)) && !content_text.trim().is_empty()).then(|| content_text.to_string())
    })?;
    let agent_file = named.or_else(|| plan_files.last().cloned());
    Some(PlanRequest { text, agent_file, scry_file: None })
}

/// `limit` lines from 1-based `line` (ACP's `fs/read_text_file`).
pub fn slice_lines(text: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_string();
    }
    let skip = line.map_or(0, |l| l.saturating_sub(1) as usize);
    let lines = text.split_inclusive('\n').skip(skip);
    match limit {
        Some(limit) => lines.take(limit as usize).collect(),
        None => lines.collect(),
    }
}

fn set_content(tool: &mut Tool, content: &[ToolCallContent]) {
    tool.text = content_text(content);
    tool.diffs = content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Diff(diff) => Some((diff.path.clone(), diff.old_text.clone(), diff.new_text.clone())),
            _ => None,
        })
        .collect();
    tool.terminals = content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Terminal(terminal) => terminal.terminal_id.0.parse().ok(),
            _ => None,
        })
        .collect();
}

fn content_text(content: &[ToolCallContent]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Content(content) => Some(block_text(&content.content)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(text) => text.text.clone(),
        ContentBlock::ResourceLink(link) => format!("[{}]({})", link.name, link.uri),
        ContentBlock::Image(_) => "[image]".into(),
        _ => String::new(),
    }
}

fn is_plan_path(path: &str) -> bool {
    path.ends_with(".md") && path.contains("/plans/")
}

/// Milliseconds since the Unix epoch (what [`Change::Prompt`] carries).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A file a thread changed, its edits added up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    pub path: PathBuf,
    pub added: usize,
    pub removed: usize,
    /// Its first edit made it.
    pub created: bool,
    /// An edit to it is still running.
    pub running: bool,
}

/// A plan's progress: tasks done of the total, and the current task (1-based) and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tasks {
    pub done: usize,
    pub total: usize,
    pub current: Option<(usize, String)>,
}

/// A line of an edit's diff as the agent panel draws it, with its line number counted from the
/// edit's first line (1): the new text's for context and added lines, the old text's for removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Context(usize, String),
    Added(usize, String),
    Removed(usize, String),
    /// Unchanged lines left out between two groups of changes.
    Gap,
}

/// An edit's changed lines in order, each group with `context` unchanged lines around it.
/// A new file (`old` none) is all added.
pub fn diff_hunks(old: Option<&str>, new: &str, context: usize) -> Vec<DiffLine> {
    use similar::{ChangeTag, TextDiff};
    let old = old.unwrap_or("");
    let diff = TextDiff::from_lines(old, new);
    let mut lines = Vec::new();
    for (g, group) in diff.grouped_ops(context).iter().enumerate() {
        if g > 0 {
            lines.push(DiffLine::Gap);
        }
        for op in group {
            for change in diff.iter_changes(op) {
                let text = change.value().trim_end_matches(['\n', '\r']).to_string();
                let new_line = change.new_index().map_or(0, |i| i + 1);
                lines.push(match change.tag() {
                    ChangeTag::Equal => DiffLine::Context(new_line, text),
                    ChangeTag::Insert => DiffLine::Added(new_line, text),
                    ChangeTag::Delete => DiffLine::Removed(change.old_index().map_or(0, |i| i + 1), text),
                });
            }
        }
    }
    lines
}

/// The line (from 1) `snippet` starts on in `file`, if it's there: where an agent's edit sits,
/// since agents send the edited snippet rather than the whole file.
pub fn snippet_line(file: &str, snippet: &str) -> Option<usize> {
    if snippet.is_empty() {
        return None;
    }
    let at = file.find(snippet)?;
    Some(file[..at].matches('\n').count() + 1)
}

/// Lines an edit adds and removes.
pub fn diff_stats(old: Option<&str>, new: &str) -> (usize, usize) {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old.unwrap_or(""), new);
    diff.iter_all_changes().fold((0, 0), |(a, r), c| match c.tag() {
        ChangeTag::Insert => (a + 1, r),
        ChangeTag::Delete => (a, r + 1),
        ChangeTag::Equal => (a, r),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        ContentChunk, PermissionOptionKind, Plan, PlanEntry, PlanEntryPriority, TextContent, ToolCall, ToolCallUpdate, ToolCallUpdateFields,
    };

    fn chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
    }

    #[test]
    fn replies_stream_into_one_entry_and_tools_update_in_place() {
        let mut t = Transcript::default();
        t.apply(SessionUpdate::AgentThoughtChunk(chunk("hmm ")));
        t.apply(SessionUpdate::AgentThoughtChunk(chunk("ok")));
        t.apply(SessionUpdate::AgentMessageChunk(chunk("# Hi\n")));
        t.apply(SessionUpdate::AgentMessageChunk(chunk("there")));
        assert!(matches!(&t.entries[0], Entry::Thought(text) if text == "hmm ok"));
        assert!(matches!(&t.entries[1], Entry::Agent(text) if text == "# Hi\nthere"));

        t.apply(SessionUpdate::ToolCall(ToolCall::new("t1", "Read file").kind(ToolKind::Read)));
        t.apply(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("t1", ToolCallUpdateFields::new().status(ToolCallStatus::Completed))));
        assert!(matches!(&t.entries[2], Entry::Tool(tool) if tool.status == ToolCallStatus::Completed && tool.title == "Read file"));

        // A new reply after a tool call starts a new entry; plans replace the latest one.
        t.apply(SessionUpdate::AgentMessageChunk(chunk("done")));
        assert_eq!(t.entries.len(), 4);
        let plan = |status| Plan::new(vec![PlanEntry::new("step", PlanEntryPriority::Medium, status)]);
        t.apply(SessionUpdate::Plan(plan(PlanEntryStatus::Pending)));
        t.apply(SessionUpdate::Plan(plan(PlanEntryStatus::Completed)));
        assert_eq!(t.entries.len(), 5);
        assert!(matches!(&t.entries[4], Entry::Plan(entries) if entries[0].1 == PlanEntryStatus::Completed));
    }

    #[test]
    fn diffs_keep_changes_in_order_with_context() {
        use DiffLine::*;
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nh\ni\n";
        assert_eq!(
            diff_hunks(Some(old), new, 1),
            [
                Context(1, "a".into()),
                Removed(2, "b".into()),
                Added(2, "B".into()),
                Context(3, "c".into()),
                Gap,
                Context(8, "h".into()),
                Added(9, "i".into())
            ]
        );
        assert_eq!(diff_hunks(None, "x\ny", 1), [Added(1, "x".into()), Added(2, "y".into())]);
        assert_eq!(diff_stats(Some(old), new), (2, 1));
    }

    #[test]
    fn snippets_are_found_by_line() {
        let file = "fn main() {\n    let x = 2;\n}\n";
        assert_eq!(snippet_line(file, "fn main"), Some(1));
        assert_eq!(snippet_line(file, "    let x = 2;\n}"), Some(2));
        assert_eq!(snippet_line(file, "let y"), None);
        assert_eq!(snippet_line(file, ""), None);
    }

    #[test]
    fn edits_tasks_and_the_running_tool_are_read_off_the_transcript() {
        let edit = |id: &str, path: &str, old: Option<&str>, new: &str, status| {
            Entry::Tool(Tool {
                id: id.into(),
                title: "Edit".into(),
                kind: ToolKind::Edit,
                status,
                text: String::new(),
                diffs: vec![(PathBuf::from(path), old.map(str::to_string), new.to_string())],
                terminals: Vec::new(),
                raw_input: None,
            })
        };
        let mut t = Transcript::default();
        assert!(t.tasks().is_none() && t.edits().is_empty() && t.running_tool().is_none());
        t.entries.push(edit("1", "/p/new.rs", None, "a\nb\n", ToolCallStatus::Completed));
        t.entries.push(edit("2", "/p/old.rs", Some("x\n"), "y\n", ToolCallStatus::Completed));
        t.entries.push(edit("3", "/p/new.rs", Some("a\n"), "a\nc\n", ToolCallStatus::InProgress));
        t.entries.push(edit("4", "/p/bad.rs", Some("x\n"), "y\n", ToolCallStatus::Failed));
        assert_eq!(
            t.edits(),
            [
                FileEdit { path: "/p/new.rs".into(), added: 3, removed: 0, created: true, running: true },
                FileEdit { path: "/p/old.rs".into(), added: 1, removed: 1, created: false, running: false },
            ]
        );
        assert_eq!(t.running_tool().map(|tool| tool.id.as_str()), Some("3"));

        let entry = |text: &str, status| PlanEntry::new(text, PlanEntryPriority::Medium, status);
        t.apply(SessionUpdate::Plan(Plan::new(vec![
            entry("one", PlanEntryStatus::Completed),
            entry("two", PlanEntryStatus::InProgress),
            entry("three", PlanEntryStatus::Pending),
        ])));
        assert_eq!(t.tasks(), Some(Tasks { done: 1, total: 3, current: Some((2, "two".into())) }));

        assert!(t.turn_started.is_none());
        t.change(&Change::Prompt { text: "go".into(), at: Some(42) });
        assert_eq!(t.turn_started, Some(42));
        // A transcript kept before the timer existed still reads.
        let old: Transcript = serde_json::from_str(r#"{"title":"t","entries":[],"modes":null,"commands":[],"plan_files":[]}"#).unwrap();
        assert_eq!(old.turn_started, None);
    }

    #[test]
    fn plans_are_found_with_the_agents_own_file() {
        let mut t = Transcript::default();
        // Claude Code writes its plan file, then asks to leave planning with the plan.
        let write = ToolCall::new("w", "Write").kind(ToolKind::Edit).raw_input(serde_json::json!({"file_path": "/Users/me/.claude/plans/plan.md", "content": "x"}));
        t.apply(SessionUpdate::ToolCall(write));
        assert_eq!(t.plan_files, [PathBuf::from("/Users/me/.claude/plans/plan.md")]);

        let raw = serde_json::json!({"plan": "# Plan\n1. do it"});
        let plan = plan_request(Some(&ToolKind::SwitchMode), Some(&raw), "", &t.plan_files).unwrap();
        assert_eq!(plan.text, "# Plan\n1. do it");
        assert_eq!(plan.agent_file, Some(PathBuf::from("/Users/me/.claude/plans/plan.md")));

        // A file named in the request wins; an agent with no file gets Scry's.
        let raw = serde_json::json!({"plan": "p", "planFilePath": "/tmp/p.md"});
        assert_eq!(plan_request(None, Some(&raw), "", &t.plan_files).unwrap().agent_file, Some(PathBuf::from("/tmp/p.md")));
        assert_eq!(plan_request(Some(&ToolKind::SwitchMode), None, "the plan", &[]).unwrap(), PlanRequest { text: "the plan".into(), agent_file: None, scry_file: None });

        // Not a plan: an ordinary permission.
        assert!(plan_request(Some(&ToolKind::Execute), Some(&serde_json::json!({"command": "ls"})), "", &[]).is_none());
    }

    #[test]
    fn permissions_are_answered_once_and_not_after_the_agent_ends() {
        let mut t = Transcript::default();
        t.apply(SessionUpdate::ToolCall(ToolCall::new("t1", "Run ls").kind(ToolKind::Execute)));
        let options = vec![
            PermissionOption::new("yes", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("no", "Reject", PermissionOptionKind::RejectOnce),
        ];
        let asked = RequestPermissionRequest::new("s", ToolCallUpdate::new("t1", ToolCallUpdateFields::new()), options);
        t.ask(7, &asked);
        assert!(matches!(&t.entries[1], Entry::Permission(p) if p.title == "Run ls" && p.pending && p.plan.is_none()), "the title comes from the tool call");

        assert_eq!(t.answer(7, 1).map(|id| id.0.to_string()), Some("no".into()));
        assert!(matches!(&t.entries[1], Entry::Permission(p) if !p.pending && p.chosen.as_deref() == Some("Reject")));
        assert_eq!(t.answer(7, 0), None, "answered already");

        t.ask(8, &asked);
        t.end();
        assert_eq!(t.answer(8, 0), None, "the agent ended");
    }

    #[test]
    fn the_first_prompt_names_the_thread() {
        let mut t = Transcript { title: "New thread with Claude".into(), ..Transcript::default() };
        t.prompt("fix the bug\nin main");
        t.prompt("and the other one");
        assert_eq!(t.title, "fix the bug");
    }

    #[test]
    fn file_reads_take_line_and_limit() {
        let text = "a\nb\nc\nd\n";
        assert_eq!(slice_lines(text, None, None), text);
        assert_eq!(slice_lines(text, Some(2), Some(2)), "b\nc\n");
        assert_eq!(slice_lines(text, Some(3), None), "c\nd\n");
    }

    #[test]
    fn a_kept_transcript_reads_back_as_it_was() {
        let tool = Tool {
            id: "t".into(),
            title: "Run".into(),
            kind: ToolKind::Execute,
            status: ToolCallStatus::Failed,
            text: "out".into(),
            diffs: Vec::new(),
            terminals: Vec::new(),
            raw_input: Some(serde_json::json!({"command": "ls"})),
        };
        let entries = vec![Entry::User("u".into()), Entry::Agent("a".into()), Entry::Thought("t".into()), Entry::Tool(tool), Entry::Plan(Vec::new()), Entry::Notice("n".into())];
        let t = Transcript { title: "T".into(), entries, ..Transcript::default() };
        let saved = t.saved();
        assert_eq!(saved.len(), 5, "plans are left out");
        let back = Transcript::restored("T", &saved);
        assert_eq!(back.title, "T");
        assert!(matches!(&back.entries[3], Entry::Tool(t) if t.kind == ToolKind::Execute && t.status == ToolCallStatus::Failed && t.text == "out" && t.raw_input == Some(serde_json::json!({"command": "ls"}))));
        assert!(matches!(&back.entries[4], Entry::Notice(n) if n == "n"));
        // Only the last ones are kept.
        let many = Transcript { entries: (0..SAVED_ENTRIES + 5).map(|i| Entry::User(i.to_string())).collect(), ..Transcript::default() };
        let kept = many.saved();
        assert_eq!((kept.len(), &kept[0]), (SAVED_ENTRIES, &SavedEntry::User { text: "5".into() }));
    }

    #[test]
    fn changes_applied_on_both_sides_give_the_same_transcript() {
        let options = vec![PermissionOption::new("yes", "Allow", PermissionOptionKind::AllowOnce)];
        let changes = vec![
            Change::Ready { agent: Some("Claude".into()), modes: None },
            Change::Prompt { text: "hi".into(), at: Some(1) },
            Change::Update { update: SessionUpdate::AgentMessageChunk(chunk("hello")) },
            Change::Ask { request: 1, asked: RequestPermissionRequest::new("s", ToolCallUpdate::new("t", ToolCallUpdateFields::new().title("Run")), options) },
            Change::Answer { request: 1, option: 0 },
            Change::Notice { text: "n".into() },
            Change::End,
        ];
        let (mut server, mut client) = (Transcript::default(), Transcript::default());
        for change in &changes {
            server.change(change);
            // The client gets each change through JSON.
            let sent: Change = serde_json::from_str(&serde_json::to_string(change).unwrap()).unwrap();
            client.change(&sent);
        }
        assert_eq!(serde_json::to_value(&server).unwrap(), serde_json::to_value(&client).unwrap());
        assert_eq!(client.title, "hi");
        assert!(matches!(&client.entries[2], Entry::Permission(p) if p.chosen.as_deref() == Some("Allow") && !p.pending));
        let status: ThreadStatus = serde_json::from_str(&serde_json::to_string(&ThreadStatus::Ended("gone".into())).unwrap()).unwrap();
        assert_eq!(status, ThreadStatus::Ended("gone".into()));
    }

    #[test]
    fn a_transcript_survives_the_wire() {
        // The server will send transcripts to clients as JSON (client-server.md 4.9).
        let mut t = Transcript::default();
        t.apply(SessionUpdate::ToolCall(ToolCall::new("t1", "Edit").kind(ToolKind::Edit).raw_input(serde_json::json!({"file_path": "/a"}))));
        t.prompt("hi");
        let back: Transcript = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back.title, "hi");
        assert!(matches!(&back.entries[0], Entry::Tool(tool) if tool.kind == ToolKind::Edit && tool.raw_input == Some(serde_json::json!({"file_path": "/a"}))));
    }
}

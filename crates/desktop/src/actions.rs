use gpui_kit::{Action, App, KeyBinding, Keystroke, Menu, MenuItem, component::kbd::Kbd};
gpui_kit::actions!(
    zevria_desktop,
    [
        Quit,
        OpenWorkspace,
        QuickOpen,
        QuoteFileSelection,
        QuoteSideSelection,
        ToggleMarkdownPreview,
        ToggleMarkdownSplit,
        ToggleFileOutline,
        FindInFile,
        FindNext,
        FindPrevious,
        FileNext,
        FilePrevious,
        FileCancel,
        NewSession,
        ToggleSidebar,
        ToggleFileExplorer,
        ToggleGitDiff,
        ToggleGitGraph,
        ToggleJobs,
        ToggleSubtasks,
        ToggleSideChat,
        NewSideChat,
        FocusSideChat,
        NextSideChat,
        PreviousSideChat,
        ExpandSideChat,
        CloseSideChat,
        Cancel,
        Stop,
        Submit,
        EditQueued,
        Complete,
        CompletionUp,
        CompletionDown,
        ToggleFold,
        Fold,
        Unfold,
        ExpandAllThinking,
        CollapseAllThinking,
        FoldEarlier,
        FoldOlder,
        UnfoldAll,
        PreviousTurn,
        NextTurn,
        JumpToBeginning,
        JumpToLatest,
        ConfirmDecision,
        ToggleMode,
        OpenModels,
        ModelPrevious,
        ModelNext,
        ModelAccept,
        ModelFocusNext,
        ModelFocusPrevious,
        ToggleShortcuts,
        ShortcutsFocusNext,
        ShortcutsFocusPrevious
    ]
);
#[derive(Action, Clone, PartialEq)]
#[action(namespace = zevria_desktop, no_json)]
pub struct SelectSideChat(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutPlatform {
    MacOs,
    Windows,
}

impl ShortcutPlatform {
    pub(crate) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Windows
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
        }
    }
}

/// The same keys drive GPUI registration, local dispatch, and rendered hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shortcut {
    macos: &'static str,
    windows: &'static str,
}

impl Shortcut {
    const fn platform(macos: &'static str, windows: &'static str) -> Self {
        Self { macos, windows }
    }

    const fn shared(key: &'static str) -> Self {
        Self::platform(key, key)
    }

    pub const TOGGLE_SHORTCUTS: Self = Self::platform("cmd-/", "ctrl-/");
    pub const QUICK_OPEN: Self = Self::platform("cmd-p", "ctrl-p");
    pub const QUOTE_FILE: Self = Self::platform("cmd-l", "ctrl-l");
    pub const MARKDOWN_PREVIEW: Self = Self::platform("shift-cmd-v", "ctrl-shift-v");
    pub const MARKDOWN_SPLIT: Self = Self::platform("alt-cmd-v", "alt-shift-v");
    pub const FILE_OUTLINE: Self = Self::platform("shift-cmd-o", "ctrl-shift-o");
    pub const FIND_IN_FILE: Self = Self::platform("cmd-f", "ctrl-f");
    pub const OPEN_WORKSPACE: Self = Self::platform("cmd-o", "ctrl-o");
    pub const NEW_SESSION: Self = Self::platform("cmd-n", "ctrl-n");
    pub const QUIT: Self = Self::platform("cmd-q", "ctrl-q");
    pub const TOGGLE_SIDEBAR: Self = Self::platform("ctrl-cmd-s", "ctrl-shift-s");
    pub const TOGGLE_FILE_EXPLORER: Self = Self::platform("shift-cmd-e", "ctrl-shift-e");
    pub const TOGGLE_GIT_DIFF: Self = Self::platform("shift-cmd-g", "ctrl-shift-g");
    pub const TOGGLE_GIT_GRAPH: Self = Self::platform("alt-cmd-g", "alt-shift-g");
    pub const TOGGLE_JOBS: Self = Self::platform("shift-cmd-j", "ctrl-shift-y");
    pub const TOGGLE_SIDE_CHAT: Self = Self::platform("shift-cmd-s", "ctrl-shift-l");
    pub const FOCUS_SIDE_CHAT: Self = Self::platform("cmd-i", "ctrl-i");
    pub const NEW_SIDE_CHAT: Self = Self::platform("cmd-t", "ctrl-t");
    pub const NEXT_SIDE_CHAT: Self = Self::shared("ctrl-tab");
    pub const PREVIOUS_SIDE_CHAT: Self = Self::shared("ctrl-shift-tab");
    pub const EXPAND_SIDE_CHAT: Self = Self::platform("shift-cmd-enter", "ctrl-shift-enter");
    pub const CLOSE_SIDE_CHAT: Self = Self::platform("cmd-w", "ctrl-w");
    pub const SIDE_TABS: [Self; 9] = [
        Self::platform("cmd-1", "ctrl-1"),
        Self::platform("cmd-2", "ctrl-2"),
        Self::platform("cmd-3", "ctrl-3"),
        Self::platform("cmd-4", "ctrl-4"),
        Self::platform("cmd-5", "ctrl-5"),
        Self::platform("cmd-6", "ctrl-6"),
        Self::platform("cmd-7", "ctrl-7"),
        Self::platform("cmd-8", "ctrl-8"),
        Self::platform("cmd-9", "ctrl-9"),
    ];
    pub const TOGGLE_SUBTASKS: Self = Self::platform("shift-cmd-t", "ctrl-shift-t");
    pub const TOGGLE_MODE: Self = Self::platform("shift-cmd-m", "ctrl-shift-m");
    pub const OPEN_MODELS: Self = Self::platform("ctrl-cmd-m", "ctrl-shift-p");
    pub const STOP: Self = Self::platform("cmd-.", "ctrl-.");
    pub const ESCAPE: Self = Self::shared("escape");
    pub const CONFIRM: Self = Self::platform("cmd-enter", "ctrl-enter");
    pub const COPY_DISCLOSURE: Self = Self::platform("cmd-c", "ctrl-c");
    pub const PREVIOUS_TURN: Self = Self::platform("alt-cmd-up", "ctrl-k");
    pub const NEXT_TURN: Self = Self::platform("alt-cmd-down", "ctrl-j");
    pub const JUMP_TO_BEGINNING: Self = Self::platform("alt-shift-cmd-up", "ctrl-shift-k");
    pub const JUMP_TO_LATEST: Self = Self::platform("alt-shift-cmd-down", "ctrl-shift-j");
    pub const FOLD: Self = Self::platform("alt-cmd-left", "ctrl-shift-f");
    pub const UNFOLD: Self = Self::platform("alt-cmd-right", "ctrl-shift-u");
    pub const COLLAPSE_THINKING: Self = Self::platform("alt-shift-cmd-left", "ctrl-shift-h");
    pub const EXPAND_THINKING: Self = Self::platform("alt-shift-cmd-right", "ctrl-shift-x");
    pub const FOLD_EARLIER: Self = Self::platform("shift-cmd-r", "ctrl-shift-r");
    pub const FOLD_OLDER: Self = Self::platform("alt-shift-cmd-r", "alt-shift-r");
    pub const UNFOLD_ALL: Self = Self::platform("alt-cmd-r", "ctrl-shift-a");

    // Contextual keys, including the bindings Kit already owns for text input,
    // native buttons, and focus traversal.
    pub const ENTER: Self = Self::shared("enter");
    pub const SHIFT_ENTER: Self = Self::shared("shift-enter");
    pub const TAB: Self = Self::shared("tab");
    pub const SHIFT_TAB: Self = Self::shared("shift-tab");
    pub const SPACE: Self = Self::shared("space");
    pub const UP: Self = Self::shared("up");
    pub const DOWN: Self = Self::shared("down");
    pub const LEFT: Self = Self::shared("left");
    pub const RIGHT: Self = Self::shared("right");
    pub const SHIFT_LEFT: Self = Self::shared("shift-left");
    pub const SHIFT_RIGHT: Self = Self::shared("shift-right");

    pub(crate) const fn spec(self, platform: ShortcutPlatform) -> &'static str {
        match platform {
            ShortcutPlatform::MacOs => self.macos,
            ShortcutPlatform::Windows => self.windows,
        }
    }

    pub(crate) const fn key(self) -> &'static str {
        self.spec(ShortcutPlatform::current())
    }

    pub(crate) fn keystroke_for(self, platform: ShortcutPlatform) -> Keystroke {
        Keystroke::parse(self.spec(platform)).expect("static desktop shortcut")
    }

    pub(crate) fn keystroke(self) -> Keystroke {
        self.keystroke_for(ShortcutPlatform::current())
    }

    pub(crate) fn is_pressed(self, key: &Keystroke) -> bool {
        let expected = self.keystroke();
        key.key == expected.key && key.modifiers == expected.modifiers
    }

    pub(crate) fn label(self) -> String {
        Kbd::format(&self.keystroke())
    }

    pub(crate) fn label_for(self, platform: ShortcutPlatform) -> String {
        format_keystroke(&self.keystroke_for(platform), platform)
    }

    fn bind(self, action: impl Action, context: Option<&str>) -> (Self, KeyBinding) {
        (self, KeyBinding::new(self.key(), action, context))
    }
}

// Kit formats only for the host OS. Keep previews in the same modifier order
// and vocabulary; a test checks each catalog label against native Kit output.
fn format_keystroke(key: &Keystroke, platform: ShortcutPlatform) -> String {
    let mac = platform == ShortcutPlatform::MacOs;
    let mut parts = Vec::with_capacity(5);
    for (pressed, macos, windows) in [
        (key.modifiers.control, "⌃", "Ctrl"),
        (key.modifiers.alt, "⌥", "Alt"),
        (key.modifiers.shift, "⇧", "Shift"),
        (key.modifiers.platform, "⌘", "Win"),
    ] {
        if pressed {
            parts.push(if mac { macos } else { windows });
        }
    }
    let name;
    parts.push(match (key.key.as_str(), mac) {
        ("ctrl", true) => "⌃",
        ("alt", true) => "⌥",
        ("shift", true) => "⇧",
        ("cmd", true) => "⌘",
        ("cmd", false) => "Win",
        ("backspace" | "delete", true) => "⌫",
        ("escape", true) => "⎋",
        ("escape", false) => "Esc",
        ("enter", true) => "⏎",
        ("left", true) => "←",
        ("right", true) => "→",
        ("up", true) => "↑",
        ("down", true) => "↓",
        ("pageup", _) => "Page Up",
        ("pagedown", _) => "Page Down",
        (raw, _) => {
            let mut chars = raw.chars();
            name = chars
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(chars)
                .collect::<String>();
            &name
        }
    });
    parts.join(if mac { "" } else { "+" })
}

fn bindings() -> impl IntoIterator<Item = (Shortcut, KeyBinding)> {
    let desktop = Some("ZevriaDesktop");
    let input = Some("ZevriaDesktop > Input");
    let transcript = Some("ZevriaTranscript");
    let models = Some("ZevriaModels");
    let models_input = Some("ZevriaModels > Input");
    let shortcuts = Some("ZevriaShortcuts");
    let shortcuts_input = Some("ZevriaShortcuts > Input");
    let completion = Some("ZevriaCompletion > Input");
    let queue_recall = Some("ZevriaQueueRecall > Input");
    let side = Some("ZevriaSideChat");
    let side_input = Some("ZevriaSideChat > Input");
    let viewer = Some("ZevriaFileViewer");
    let viewer_input = Some("ZevriaFileViewer > Input");
    let find_input = Some("ZevriaFindInFile > Input");
    [
        Shortcut::TOGGLE_SHORTCUTS.bind(ToggleShortcuts, None),
        Shortcut::QUIT.bind(Quit, None),
        Shortcut::OPEN_WORKSPACE.bind(OpenWorkspace, None),
        Shortcut::QUICK_OPEN.bind(QuickOpen, desktop),
        Shortcut::QUICK_OPEN.bind(QuickOpen, input),
        Shortcut::QUOTE_FILE.bind(QuoteFileSelection, viewer_input),
        Shortcut::QUOTE_FILE.bind(QuoteFileSelection, viewer),
        Shortcut::MARKDOWN_PREVIEW.bind(ToggleMarkdownPreview, viewer_input),
        Shortcut::MARKDOWN_PREVIEW.bind(ToggleMarkdownPreview, viewer),
        Shortcut::MARKDOWN_SPLIT.bind(ToggleMarkdownSplit, viewer_input),
        Shortcut::MARKDOWN_SPLIT.bind(ToggleMarkdownSplit, viewer),
        Shortcut::FILE_OUTLINE.bind(ToggleFileOutline, viewer_input),
        Shortcut::FILE_OUTLINE.bind(ToggleFileOutline, viewer),
        Shortcut::FIND_IN_FILE.bind(FindInFile, viewer_input),
        Shortcut::FIND_IN_FILE.bind(FindInFile, viewer),
        Shortcut::ENTER.bind(FindNext, find_input),
        Shortcut::SHIFT_ENTER.bind(FindPrevious, find_input),
        Shortcut::UP.bind(FilePrevious, Some("ZevriaQuickOpen > Input")),
        Shortcut::DOWN.bind(FileNext, Some("ZevriaQuickOpen > Input")),
        Shortcut::ESCAPE.bind(FileCancel, Some("ZevriaQuickOpen > Input")),
        Shortcut::ESCAPE.bind(FileCancel, Some("ZevriaQuickOpen")),
        Shortcut::ESCAPE.bind(FileCancel, Some("ZevriaFileViewer > Input")),
        Shortcut::ESCAPE.bind(FileCancel, Some("ZevriaFileViewer")),
        Shortcut::NEW_SESSION.bind(NewSession, None),
        Shortcut::TOGGLE_SIDEBAR.bind(ToggleSidebar, desktop),
        Shortcut::TOGGLE_FILE_EXPLORER.bind(ToggleFileExplorer, desktop),
        Shortcut::TOGGLE_FILE_EXPLORER.bind(ToggleFileExplorer, input),
        Shortcut::ESCAPE.bind(Cancel, Some("ZevriaFileExplorer > Input")),
        Shortcut::TOGGLE_GIT_DIFF.bind(ToggleGitDiff, desktop),
        Shortcut::TOGGLE_GIT_DIFF.bind(ToggleGitDiff, input),
        Shortcut::ESCAPE.bind(Cancel, Some("ZevriaGitDiff > Input")),
        Shortcut::TOGGLE_GIT_GRAPH.bind(ToggleGitGraph, desktop),
        Shortcut::TOGGLE_GIT_GRAPH.bind(ToggleGitGraph, input),
        Shortcut::ESCAPE.bind(Cancel, Some("ZevriaGitGraph > Input")),
        Shortcut::TOGGLE_JOBS.bind(ToggleJobs, desktop),
        Shortcut::TOGGLE_JOBS.bind(ToggleJobs, input),
        Shortcut::ESCAPE.bind(Cancel, Some("ZevriaJobs")),
        Shortcut::TOGGLE_SIDE_CHAT.bind(ToggleSideChat, desktop),
        Shortcut::TOGGLE_SIDE_CHAT.bind(ToggleSideChat, input),
        Shortcut::FOCUS_SIDE_CHAT.bind(FocusSideChat, desktop),
        Shortcut::FOCUS_SIDE_CHAT.bind(FocusSideChat, input),
        Shortcut::NEW_SIDE_CHAT.bind(NewSideChat, desktop),
        Shortcut::NEW_SIDE_CHAT.bind(NewSideChat, input),
        Shortcut::QUOTE_FILE.bind(QuoteSideSelection, Some("ZevriaSideConversation")),
        Shortcut::TOGGLE_SUBTASKS.bind(ToggleSubtasks, desktop),
        Shortcut::TOGGLE_SUBTASKS.bind(ToggleSubtasks, input),
        Shortcut::ESCAPE.bind(Cancel, Some("ZevriaSubtasks")),
        Shortcut::STOP.bind(Stop, None),
        Shortcut::UNFOLD.bind(Unfold, transcript),
        Shortcut::FOLD.bind(Fold, transcript),
        Shortcut::COPY_DISCLOSURE.bind(gpui_kit::component::input::Copy, Some("ZevriaDisclosure")),
        Shortcut::EXPAND_THINKING.bind(ExpandAllThinking, desktop),
        Shortcut::COLLAPSE_THINKING.bind(CollapseAllThinking, desktop),
        Shortcut::FOLD_EARLIER.bind(FoldEarlier, desktop),
        Shortcut::FOLD_OLDER.bind(FoldOlder, desktop),
        Shortcut::UNFOLD_ALL.bind(UnfoldAll, desktop),
        Shortcut::FOLD_EARLIER.bind(FoldEarlier, input),
        Shortcut::FOLD_OLDER.bind(FoldOlder, input),
        Shortcut::UNFOLD_ALL.bind(UnfoldAll, input),
        Shortcut::PREVIOUS_TURN.bind(PreviousTurn, desktop),
        Shortcut::NEXT_TURN.bind(NextTurn, desktop),
        Shortcut::JUMP_TO_BEGINNING.bind(JumpToBeginning, desktop),
        Shortcut::JUMP_TO_LATEST.bind(JumpToLatest, desktop),
        // Kit's deeper Input context otherwise wins with add-cursor-above/below
        // on macOS. Register after Kit, as with the completion bindings below.
        Shortcut::PREVIOUS_TURN.bind(PreviousTurn, input),
        Shortcut::NEXT_TURN.bind(NextTurn, input),
        Shortcut::JUMP_TO_BEGINNING.bind(JumpToBeginning, input),
        Shortcut::JUMP_TO_LATEST.bind(JumpToLatest, input),
        Shortcut::CONFIRM.bind(ConfirmDecision, desktop),
        // On Windows, Kit binds Ctrl+Enter to secondary Enter in Input. Dispatch
        // the decision action instead, even with a question editor focused. The
        // handler only confirms a visible decision and never submits a draft.
        #[cfg(windows)]
        Shortcut::CONFIRM.bind(ConfirmDecision, input),
        Shortcut::TOGGLE_MODE.bind(ToggleMode, desktop),
        Shortcut::OPEN_MODELS.bind(OpenModels, desktop),
        Shortcut::OPEN_MODELS.bind(OpenModels, input),
        Shortcut::UP.bind(ModelPrevious, models_input),
        Shortcut::DOWN.bind(ModelNext, models_input),
        Shortcut::ENTER.bind(ModelAccept, models_input),
        Shortcut::ESCAPE.bind(Cancel, models_input),
        Shortcut::TAB.bind(ModelFocusNext, models),
        Shortcut::SHIFT_TAB.bind(ModelFocusPrevious, models),
        Shortcut::TAB.bind(ModelFocusNext, models_input),
        Shortcut::SHIFT_TAB.bind(ModelFocusPrevious, models_input),
        Shortcut::ESCAPE.bind(Cancel, desktop),
        Shortcut::UP.bind(EditQueued, queue_recall),
        Shortcut::TAB.bind(Complete, completion),
        Shortcut::UP.bind(CompletionUp, completion),
        Shortcut::DOWN.bind(CompletionDown, completion),
        // Register after other Input bindings, including Model Picker/Composer.
        Shortcut::ESCAPE.bind(Cancel, shortcuts),
        Shortcut::ESCAPE.bind(Cancel, shortcuts_input),
        Shortcut::TAB.bind(ShortcutsFocusNext, shortcuts),
        Shortcut::SHIFT_TAB.bind(ShortcutsFocusPrevious, shortcuts),
        Shortcut::TAB.bind(ShortcutsFocusNext, shortcuts_input),
        Shortcut::SHIFT_TAB.bind(ShortcutsFocusPrevious, shortcuts_input),
    ]
    .into_iter()
    .chain([side, side_input].into_iter().flat_map(|context| {
        [
            Shortcut::NEXT_SIDE_CHAT.bind(NextSideChat, context),
            Shortcut::PREVIOUS_SIDE_CHAT.bind(PreviousSideChat, context),
            Shortcut::EXPAND_SIDE_CHAT.bind(ExpandSideChat, context),
            Shortcut::CLOSE_SIDE_CHAT.bind(CloseSideChat, context),
        ]
        .into_iter()
        .chain(
            Shortcut::SIDE_TABS
                .into_iter()
                .enumerate()
                .map(move |(index, key)| key.bind(SelectSideChat(index), context)),
        )
    }))
}

pub(crate) struct ShortcutEntry {
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
    pub(crate) shortcuts: &'static [Shortcut],
    pub(crate) keywords: &'static str,
}

impl ShortcutEntry {
    const fn new(
        title: &'static str,
        description: &'static str,
        shortcuts: &'static [Shortcut],
        keywords: &'static str,
    ) -> Self {
        Self {
            title,
            description,
            shortcuts,
            keywords,
        }
    }
}

pub(crate) struct ShortcutGroup {
    pub(crate) title: &'static str,
    pub(crate) entries: &'static [ShortcutEntry],
}

pub(crate) const SHORTCUT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: "App & Session",
        entries: &[
            ShortcutEntry::new(
                "Keyboard shortcuts",
                "Show or hide this shortcuts sheet",
                &[Shortcut::TOGGLE_SHORTCUTS],
                "help hotkeys cheat sheet /shortcuts",
            ),
            ShortcutEntry::new(
                "Quick Open",
                "Find a workspace file or jump to path:line",
                &[Shortcut::QUICK_OPEN],
                "file search /open",
            ),
            ShortcutEntry::new(
                "Quote selection",
                "Quote the original workspace text in the draft",
                &[Shortcut::QUOTE_FILE],
                "file snippet",
            ),
            ShortcutEntry::new(
                "Toggle file preview",
                "Switch between source and preview for Markdown and SVG",
                &[Shortcut::MARKDOWN_PREVIEW],
                "markdown svg file render reading",
            ),
            ShortcutEntry::new(
                "Toggle Markdown split",
                "Show source and preview side by side",
                &[Shortcut::MARKDOWN_SPLIT],
                "file split scroll sync",
            ),
            ShortcutEntry::new(
                "Toggle file outline",
                "Show or hide the Markdown headings",
                &[Shortcut::FILE_OUTLINE],
                "file headings toc",
            ),
            ShortcutEntry::new(
                "Find in file",
                "Find text in the source or preview",
                &[Shortcut::FIND_IN_FILE],
                "file search matches",
            ),
            ShortcutEntry::new(
                "Next / previous match",
                "Move between matches from the file find field",
                &[Shortcut::ENTER, Shortcut::SHIFT_ENTER],
                "file find next previous",
            ),
            ShortcutEntry::new(
                "Open workspace",
                "Choose a project folder",
                &[Shortcut::OPEN_WORKSPACE],
                "file directory browse",
            ),
            ShortcutEntry::new(
                "New session",
                "Start a fresh session in this workspace",
                &[Shortcut::NEW_SESSION],
                "new conversation reset /new",
            ),
            ShortcutEntry::new(
                "Switch mode",
                "Toggle next-turn Build and Plan mode",
                &[Shortcut::TOGGLE_MODE],
                "workflow /build /plan",
            ),
            ShortcutEntry::new(
                "Change model",
                "Open the model, thinking effort, and service tier sheet",
                &[Shortcut::OPEN_MODELS],
                "picker reasoning provider /model /model-session",
            ),
            ShortcutEntry::new(
                "Confirm decision",
                "Advance, review or send answers, or implement the open Plan in a new session",
                &[Shortcut::CONFIRM],
                "approve apply submit return",
            ),
            ShortcutEntry::new(
                "Stop active work",
                "Cancel the running turn or focused Side Chat",
                &[Shortcut::STOP],
                "interrupt abort halt",
            ),
            ShortcutEntry::new(
                "Dismiss / cancel",
                "Close a sheet, panel, completion, or edit recall",
                &[Shortcut::ESCAPE],
                "back exit",
            ),
            ShortcutEntry::new(
                "Quit Zevria",
                "Shut down cleanly and exit",
                &[Shortcut::QUIT],
                "close app application",
            ),
        ],
    },
    ShortcutGroup {
        title: "Panels & Layout",
        entries: &[
            ShortcutEntry::new(
                "Toggle sidebar",
                "Show or hide the sessions sidebar",
                &[Shortcut::TOGGLE_SIDEBAR],
                "navigation history",
            ),
            ShortcutEntry::new(
                "Toggle file explorer",
                "Show or hide the workspace file tree on the left",
                &[Shortcut::TOGGLE_FILE_EXPLORER],
                "files tree navigation explorer sidebar",
            ),
            ShortcutEntry::new(
                "Toggle Git diff",
                "Inspect changed workspace files side by side",
                &[Shortcut::TOGGLE_GIT_DIFF],
                "changes status split review /diff",
            ),
            ShortcutEntry::new(
                "Toggle Git graph",
                "Inspect repository commit history, branches, and diffs",
                &[Shortcut::TOGGLE_GIT_GRAPH],
                "history commits branches log dag compare /graph /gitgraph",
            ),
            ShortcutEntry::new(
                "Toggle Jobs panel",
                "Show or hide background shell jobs",
                &[Shortcut::TOGGLE_JOBS],
                "tasks inspect terminal /jobs",
            ),
            ShortcutEntry::new(
                "Toggle Subtasks panel",
                "Show or hide subtask conversation panes",
                &[Shortcut::TOGGLE_SUBTASKS],
                "tasks inspect child /subtasks",
            ),
        ],
    },
    ShortcutGroup {
        title: "Side Chat",
        entries: &[
            ShortcutEntry::new(
                "Toggle Side Chat",
                "Show or hide the panel; quote selected text from the main chat",
                &[Shortcut::TOGGLE_SIDE_CHAT],
                "thread excerpt /side /btw",
            ),
            ShortcutEntry::new(
                "Focus Side Chat",
                "Open the current thread or switch between its draft and conversation",
                &[Shortcut::FOCUS_SIDE_CHAT],
                "composer input",
            ),
            ShortcutEntry::new(
                "New Side Chat",
                "Start a blank thread without quoting a selection",
                &[Shortcut::NEW_SIDE_CHAT],
                "create tab",
            ),
            ShortcutEntry::new(
                "Quote conversation selection",
                "Add selected Side Chat text to the same draft without sending",
                &[Shortcut::QUOTE_FILE],
                "snippet excerpt snapshot",
            ),
            ShortcutEntry::new(
                "Next / previous Side Chat",
                "Cycle through tabs while focused in Side Chat",
                &[Shortcut::NEXT_SIDE_CHAT, Shortcut::PREVIOUS_SIDE_CHAT],
                "switch thread",
            ),
            ShortcutEntry::new(
                "Select Side Chat tab 1–9",
                "Jump to a tab by position from inside the panel",
                &Shortcut::SIDE_TABS,
                "number thread",
            ),
            ShortcutEntry::new(
                "Expand / restore Side Chat",
                "Toggle the focused panel’s width or hide and restore its file",
                &[Shortcut::EXPAND_SIDE_CHAT],
                "maximize split",
            ),
            ShortcutEntry::new(
                "Close Side Chat panel",
                "Hide the focused panel without stopping work",
                &[Shortcut::CLOSE_SIDE_CHAT],
                "collapse dismiss",
            ),
            ShortcutEntry::new(
                "Open file in Side Chat",
                "Open a workspace file for the focused thread",
                &[Shortcut::QUICK_OPEN],
                "path search",
            ),
            ShortcutEntry::new(
                "Stop Side Chat turn",
                "Cancel only the focused thread’s turn and pause its queue",
                &[Shortcut::STOP],
                "interrupt",
            ),
        ],
    },
    ShortcutGroup {
        title: "Transcript Navigation",
        entries: &[
            ShortcutEntry::new(
                "Previous turn",
                "Jump to the start of the previous turn",
                &[Shortcut::PREVIOUS_TURN],
                "back history scroll",
            ),
            ShortcutEntry::new(
                "Next turn",
                "Jump to the start of the next turn",
                &[Shortcut::NEXT_TURN],
                "forward history scroll",
            ),
            ShortcutEntry::new(
                "Jump to beginning",
                "Scroll to the start of the transcript",
                &[Shortcut::JUMP_TO_BEGINNING],
                "top first history",
            ),
            ShortcutEntry::new(
                "Jump to latest",
                "Scroll to the end and resume following",
                &[Shortcut::JUMP_TO_LATEST],
                "bottom last tail",
            ),
        ],
    },
    ShortcutGroup {
        title: "Transcript Folding & Disclosures",
        entries: &[
            ShortcutEntry::new(
                "Toggle focused item",
                "Expand or collapse the focused disclosure",
                &[Shortcut::ENTER, Shortcut::SPACE],
                "open close tool thinking return spacebar",
            ),
            ShortcutEntry::new(
                "Fold focused item",
                "Collapse the focused thinking or tool row",
                &[Shortcut::FOLD],
                "hide details disclosure",
            ),
            ShortcutEntry::new(
                "Unfold focused item",
                "Expand the focused thinking or tool row",
                &[Shortcut::UNFOLD],
                "show details disclosure",
            ),
            ShortcutEntry::new(
                "Copy focused item",
                "Copy the full content of the focused disclosure",
                &[Shortcut::COPY_DISCLOSURE],
                "clipboard tool output thinking",
            ),
            ShortcutEntry::new(
                "Collapse all thinking",
                "Fold every thinking section in this pane",
                &[Shortcut::COLLAPSE_THINKING],
                "hide reasoning",
            ),
            ShortcutEntry::new(
                "Expand all thinking",
                "Unfold every thinking section in this pane",
                &[Shortcut::EXPAND_THINKING],
                "show reasoning",
            ),
            ShortcutEntry::new(
                "Fold earlier content",
                "Keep each turn’s final answer or Plan and summarize activity (TUI zm)",
                &[Shortcut::FOLD_EARLIER],
                "hide disclosures",
            ),
            ShortcutEntry::new(
                "Fold older turns",
                "Preview older answers and Plans, keeping the last turn’s output (TUI zM)",
                &[Shortcut::FOLD_OLDER],
                "history disclosures",
            ),
            ShortcutEntry::new(
                "Unfold all",
                "Restore this pane’s default view. TUI zR expands everything.",
                &[Shortcut::UNFOLD_ALL],
                "show disclosures",
            ),
        ],
    },
    ShortcutGroup {
        title: "Composer & Completions",
        entries: &[
            ShortcutEntry::new(
                "Send message",
                "Submit or queue a prompt, send the next queued item, or run the selected built-in command",
                &[Shortcut::ENTER],
                "composer input return queue follow-up",
            ),
            ShortcutEntry::new(
                "Edit latest queued message",
                "Restore the newest queued follow-up into an empty composer",
                &[Shortcut::UP],
                "queue follow-up recall edit pop arrow up",
            ),
            ShortcutEntry::new(
                "Insert newline",
                "Add a line break without sending",
                &[Shortcut::SHIFT_ENTER],
                "composer multiline return",
            ),
            ShortcutEntry::new(
                "Accept completion",
                "Insert the highlighted /command, $skill, or @side: reference",
                &[Shortcut::TAB],
                "autocomplete slash",
            ),
            ShortcutEntry::new(
                "Navigate completions",
                "Move through the open completion menu",
                &[Shortcut::UP, Shortcut::DOWN],
                "autocomplete suggestions arrows",
            ),
            ShortcutEntry::new(
                "Dismiss completion / edit",
                "Hide completions or cancel editing a message",
                &[Shortcut::ESCAPE],
                "recall close draft autocomplete",
            ),
        ],
    },
    ShortcutGroup {
        title: "Model Picker",
        entries: &[
            ShortcutEntry::new(
                "Stage model",
                "Move selection up or down the model list",
                &[Shortcut::UP, Shortcut::DOWN],
                "select navigate arrows",
            ),
            ShortcutEntry::new(
                "Cycle thinking effort",
                "Step through thinking effort options outside search",
                &[Shortcut::LEFT, Shortcut::RIGHT],
                "reasoning settings arrows",
            ),
            ShortcutEntry::new(
                "Cycle service tier",
                "Step through service tier options outside search",
                &[Shortcut::SHIFT_LEFT, Shortcut::SHIFT_RIGHT],
                "speed settings arrows",
            ),
            ShortcutEntry::new(
                "Focus sheet / apply",
                "Leave search, apply the selection, or confirm conversion",
                &[Shortcut::ENTER],
                "submit context return",
            ),
            ShortcutEntry::new(
                "Move focus within sheet",
                "Cycle through controls inside the model sheet",
                &[Shortcut::TAB, Shortcut::SHIFT_TAB],
                "forward backward navigation",
            ),
        ],
    },
    ShortcutGroup {
        title: "Lists & Focus",
        entries: &[
            ShortcutEntry::new(
                "Navigate list items",
                "Move between Sidebar sessions, Jobs, or Subtasks",
                &[Shortcut::UP, Shortcut::DOWN],
                "rows history arrows",
            ),
            ShortcutEntry::new(
                "Open / select item",
                "Open a session or inspect the highlighted Job or Subtask",
                &[Shortcut::ENTER, Shortcut::SPACE],
                "activate row return spacebar",
            ),
            ShortcutEntry::new(
                "Move focus",
                "Traverse controls forward or backward",
                &[Shortcut::TAB, Shortcut::SHIFT_TAB],
                "cycle keyboard navigation",
            ),
        ],
    },
];

pub fn install(cx: &mut App) {
    cx.bind_keys(bindings().into_iter().map(|(_, binding)| binding));
    #[cfg(target_os = "macos")]
    cx.set_menus(menus());
    // GPUI stores app menus on Windows but there is no system menu bar. Kit
    // renders these same actions in the window, dispatching to the prior focus.
    #[cfg(windows)]
    gpui_kit::base::GlobalState::global_mut(cx)
        .set_app_menus(menus().into_iter().map(Menu::owned).collect());
}

pub fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Zevria").items([
            MenuItem::action("Keyboard shortcuts…", ToggleShortcuts),
            MenuItem::separator(),
            MenuItem::action("Quit Zevria", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open workspace…", OpenWorkspace),
            MenuItem::action("Quick Open…", QuickOpen),
            MenuItem::action("Toggle file preview", ToggleMarkdownPreview),
            MenuItem::action("Quote selection", QuoteFileSelection),
            MenuItem::action("New session", NewSession),
        ]),
        Menu::new("Session").items([
            MenuItem::action("Switch next-turn mode", ToggleMode),
            MenuItem::action("Change model and thinking effort…", OpenModels),
            MenuItem::action("Confirm decision", ConfirmDecision),
            MenuItem::action("Stop", Stop),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Side Chat panel", ToggleSideChat),
            MenuItem::action("Focus Side Chat", FocusSideChat),
            MenuItem::action("Quote Side Chat selection", QuoteSideSelection),
            MenuItem::action("New Side Chat", NewSideChat),
            MenuItem::action("Next Side Chat", NextSideChat),
            MenuItem::action("Previous Side Chat", PreviousSideChat),
            MenuItem::action("Expand or restore Side Chat", ExpandSideChat),
            MenuItem::action("Close Side Chat panel", CloseSideChat),
            MenuItem::separator(),
            MenuItem::action("Toggle sidebar", ToggleSidebar),
            MenuItem::action("Toggle file explorer", ToggleFileExplorer),
            MenuItem::action("Toggle Git diff", ToggleGitDiff),
            MenuItem::action("Toggle Git graph", ToggleGitGraph),
            MenuItem::action("Toggle jobs panel", ToggleJobs),
            MenuItem::action("Toggle subtasks panel", ToggleSubtasks),
            MenuItem::separator(),
            MenuItem::action("Toggle fold", ToggleFold),
            MenuItem::action("Fold", Fold),
            MenuItem::action("Unfold", Unfold),
            MenuItem::action("Expand all thinking", ExpandAllThinking),
            MenuItem::action("Collapse all thinking", CollapseAllThinking),
            MenuItem::separator(),
            MenuItem::action("Fold earlier content", FoldEarlier),
            MenuItem::action("Fold older turns", FoldOlder),
            MenuItem::action("Unfold all", UnfoldAll),
            MenuItem::separator(),
            MenuItem::action("Previous turn", PreviousTurn),
            MenuItem::action("Next turn", NextTurn),
            MenuItem::action("Jump to beginning", JumpToBeginning),
            MenuItem::action("Jump to latest", JumpToLatest),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_includes_every_registered_shortcut() {
        for (shortcut, binding) in bindings() {
            assert!(
                SHORTCUT_GROUPS
                    .iter()
                    .flat_map(|group| group.entries)
                    .any(|entry| entry.shortcuts.contains(&shortcut)),
                "missing {binding:?} from the shortcut catalog"
            );
        }
    }

    #[test]
    fn catalog_parses_and_matches_kit_on_the_active_platform() {
        assert_eq!(SHORTCUT_GROUPS.len(), 8);
        let entries = SHORTCUT_GROUPS
            .iter()
            .flat_map(|group| group.entries)
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 59);
        for entry in entries {
            assert!(!entry.shortcuts.is_empty(), "{}", entry.title);
            for &shortcut in entry.shortcuts {
                assert!(
                    !shortcut
                        .keystroke_for(ShortcutPlatform::MacOs)
                        .key
                        .is_empty()
                );
                assert!(
                    !shortcut
                        .keystroke_for(ShortcutPlatform::Windows)
                        .key
                        .is_empty()
                );
                assert_eq!(
                    shortcut.label_for(ShortcutPlatform::current()),
                    shortcut.label()
                );
            }
        }
    }

    #[test]
    fn catalog_windows_shortcuts_avoid_fn_and_reserved_modifiers() {
        for entry in SHORTCUT_GROUPS.iter().flat_map(|group| group.entries) {
            for &shortcut in entry.shortcuts {
                let key = shortcut.keystroke_for(ShortcutPlatform::Windows);
                let function_key = key
                    .key
                    .strip_prefix('f')
                    .is_some_and(|n| n.parse::<u8>().is_ok());
                assert!(!function_key && !key.modifiers.function, "{shortcut:?}");
                assert!(
                    !matches!(key.key.as_str(), "pageup" | "pagedown" | "home" | "end"),
                    "{shortcut:?}"
                );
                assert!(!key.modifiers.platform, "{shortcut:?}");
                assert!(
                    !(key.modifiers.control && key.modifiers.alt),
                    "{shortcut:?}"
                );
            }
        }
    }

    #[test]
    fn preview_labels_use_platform_specific_bindings_and_modifier_order() {
        for (shortcut, macos, windows) in [
            (Shortcut::TOGGLE_SHORTCUTS, "⌘/", "Ctrl+/"),
            (Shortcut::PREVIOUS_TURN, "⌥⌘↑", "Ctrl+K"),
            (Shortcut::JUMP_TO_BEGINNING, "⌥⇧⌘↑", "Ctrl+Shift+K"),
            (Shortcut::TOGGLE_SIDE_CHAT, "⇧⌘S", "Ctrl+Shift+L"),
            (Shortcut::TOGGLE_FILE_EXPLORER, "⇧⌘E", "Ctrl+Shift+E"),
            (Shortcut::EXPAND_THINKING, "⌥⇧⌘→", "Ctrl+Shift+X"),
            (Shortcut::FOLD_EARLIER, "⇧⌘R", "Ctrl+Shift+R"),
            (Shortcut::FOLD_OLDER, "⌥⇧⌘R", "Alt+Shift+R"),
            (Shortcut::UNFOLD_ALL, "⌥⌘R", "Ctrl+Shift+A"),
            (Shortcut::ESCAPE, "⎋", "Esc"),
            (Shortcut::SHIFT_ENTER, "⇧⏎", "Shift+Enter"),
            (Shortcut::SHIFT_LEFT, "⇧←", "Shift+Left"),
        ] {
            assert_eq!(shortcut.label_for(ShortcutPlatform::MacOs), macos);
            assert_eq!(shortcut.label_for(ShortcutPlatform::Windows), windows);
        }
    }

    #[test]
    fn desktop_bindings_have_no_duplicate_keys_per_platform() {
        let desktop_shortcuts = [
            Shortcut::TOGGLE_SHORTCUTS,
            Shortcut::QUIT,
            Shortcut::OPEN_WORKSPACE,
            Shortcut::QUICK_OPEN,
            Shortcut::NEW_SESSION,
            Shortcut::TOGGLE_SIDEBAR,
            Shortcut::TOGGLE_FILE_EXPLORER,
            Shortcut::TOGGLE_GIT_DIFF,
            Shortcut::TOGGLE_GIT_GRAPH,
            Shortcut::TOGGLE_JOBS,
            Shortcut::TOGGLE_SIDE_CHAT,
            Shortcut::NEW_SIDE_CHAT,
            Shortcut::FOCUS_SIDE_CHAT,
            Shortcut::NEXT_SIDE_CHAT,
            Shortcut::PREVIOUS_SIDE_CHAT,
            Shortcut::CLOSE_SIDE_CHAT,
            Shortcut::EXPAND_SIDE_CHAT,
            Shortcut::QUOTE_FILE,
            Shortcut::TOGGLE_SUBTASKS,
            Shortcut::STOP,
            Shortcut::EXPAND_THINKING,
            Shortcut::COLLAPSE_THINKING,
            Shortcut::FOLD_EARLIER,
            Shortcut::FOLD_OLDER,
            Shortcut::UNFOLD_ALL,
            Shortcut::PREVIOUS_TURN,
            Shortcut::NEXT_TURN,
            Shortcut::JUMP_TO_BEGINNING,
            Shortcut::JUMP_TO_LATEST,
            Shortcut::CONFIRM,
            Shortcut::TOGGLE_MODE,
            Shortcut::OPEN_MODELS,
            Shortcut::ESCAPE,
        ];
        for platform in [ShortcutPlatform::MacOs, ShortcutPlatform::Windows] {
            let mut seen = std::collections::HashSet::new();
            for shortcut in desktop_shortcuts.into_iter().chain(Shortcut::SIDE_TABS) {
                let spec = shortcut.spec(platform);
                assert!(
                    seen.insert(spec),
                    "duplicate {platform:?} desktop shortcut: {spec}"
                );
            }
        }
    }
}

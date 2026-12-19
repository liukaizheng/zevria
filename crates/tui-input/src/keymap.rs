//! One binding catalogue. Printable text is resolved only in text-entry contexts.
use crate::action::Action;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyContext {
    Composer,
    Completion,
    Transcript,
    BlockNav,
    PromptDisclosure,
    SideBlockNav,
    TextNav,
    SideChatsList,
    OverlayList,
    OverlayInspect,
    SkillsList,
    SkillsInspect,
    JobsList,
    JobsInspect,
    SubtasksList,
    ModelList,
    ModelConfirm,
    PlanDecision,
    Question,
    TextEntry,
    Help,
}
impl KeyContext {
    pub fn title(self) -> &'static str {
        match self {
            Self::Composer => "Composer",
            Self::Completion => "Completion",
            Self::Transcript => "Normal",
            Self::BlockNav | Self::PromptDisclosure | Self::SideBlockNav => "Selection",
            Self::TextNav => "Text selection",
            Self::SideChatsList => "Side chats",
            Self::OverlayList => "Sessions",
            Self::OverlayInspect => "Inspect",
            Self::SkillsList | Self::SkillsInspect => "Skills",
            Self::JobsList | Self::JobsInspect => "Jobs",
            Self::SubtasksList => "Subtasks",
            Self::ModelList | Self::ModelConfirm => "Models",
            Self::PlanDecision => "Plan decision",
            Self::Question => "Question",
            Self::TextEntry => "Text entry",
            Self::Help => "Help",
        }
    }
    pub fn in_side_chat(self) -> Self {
        match self {
            Self::BlockNav => Self::SideBlockNav,
            other => other,
        }
    }

    pub fn has_help(self) -> bool {
        !matches!(self, Self::Composer | Self::Completion | Self::TextEntry)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
    pub prefix: Option<char>,
}
const fn key(code: KeyCode) -> Key {
    Key {
        code,
        modifiers: KeyModifiers::NONE,
        prefix: None,
    }
}
const fn ctrl(code: KeyCode) -> Key {
    Key {
        code,
        modifiers: KeyModifiers::CONTROL,
        prefix: None,
    }
}
const fn shift(code: KeyCode) -> Key {
    Key {
        modifiers: KeyModifiers::SHIFT,
        ..key(code)
    }
}
const fn chord(prefix: char, next: char) -> Key {
    Key {
        prefix: Some(prefix),
        ..key(KeyCode::Char(next))
    }
}

pub struct Binding {
    pub action: Action,
    pub keys: &'static [Key],
    /// Action description, not a second spelling of the key.
    pub label: &'static str,
    /// Smaller values win in narrow footers; zero means help-only.
    pub primary: u8,
    pub group: &'static str,
}
impl Binding {
    pub fn key_label(&self) -> String {
        let mut labels = Vec::new();
        for key in self.keys {
            let label = key_label(key.code, key.modifiers);
            let label = key
                .prefix
                .map_or_else(|| label.clone(), |prefix| format!("{prefix}{label}"));
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        labels.join("/")
    }
    pub fn hint_key_label(&self) -> String {
        let key = self.keys[0];
        let label = key_label(key.code, key.modifiers);
        key.prefix
            .map_or_else(|| label.clone(), |prefix| format!("{prefix}{label}"))
    }
    pub fn matches_key(&self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        self.keys
            .iter()
            .any(|key| key.prefix.is_none() && key.code == code && key.modifiers == modifiers)
    }
}

/// Canonical terminal key spelling, also used by form footers.
pub fn key_label(code: KeyCode, modifiers: KeyModifiers) -> String {
    let mut modifiers = modifiers;
    if code == KeyCode::BackTab {
        modifiers |= KeyModifiers::SHIFT;
    }
    let name = match code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(ch) if modifiers.contains(KeyModifiers::CONTROL) => {
            ch.to_ascii_uppercase().to_string()
        }
        KeyCode::Char(ch) => ch.to_string(),
        KeyCode::Enter => "Enter".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Tab | KeyCode::BackTab => "Tab".into(),
        KeyCode::Backspace => "Backspace".into(),
        KeyCode::Delete => "Delete".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PgUp".into(),
        KeyCode::PageDown => "PgDn".into(),
        KeyCode::Up => "↑".into(),
        KeyCode::Down => "↓".into(),
        KeyCode::Left => "←".into(),
        KeyCode::Right => "→".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    let mut label = String::new();
    for (modifier, text) in [
        (KeyModifiers::CONTROL, "Ctrl+"),
        (KeyModifiers::ALT, "Alt+"),
        (KeyModifiers::SHIFT, "Shift+"),
    ] {
        if modifiers.contains(modifier) {
            label.push_str(text);
        }
    }
    label.push_str(&name);
    label
}

use KeyCode::*;
macro_rules! b {
    ($action:ident, $label:literal, $primary:literal, $group:literal, $($key:expr),+ $(,)?) => {
        Binding { action: Action::$action, label: $label, primary: $primary, group: $group, keys: &[$($key),+] }
    };
}
const GLOBAL: &[Binding] = &[b!(Cancel, "cancel", 4, "Session", ctrl(Char('c')))];
const PANES: &[Binding] = &[
    b!(ReturnRoot, "root", 3, "Panes", ctrl(Char('o'))),
    b!(
        LatestPane,
        "latest pane",
        0,
        "Panes",
        key(Tab),
        ctrl(Char('i'))
    ),
];
const PAGES: &[Binding] = &[
    b!(
        PageUp,
        "page up",
        0,
        "Navigation",
        key(PageUp),
        ctrl(Char('b'))
    ),
    b!(
        PageDown,
        "page down",
        0,
        "Navigation",
        key(PageDown),
        ctrl(Char('f'))
    ),
    b!(HalfPageUp, "half page up", 0, "Navigation", ctrl(Char('u'))),
    b!(
        HalfPageDown,
        "half page down",
        0,
        "Navigation",
        ctrl(Char('d'))
    ),
    b!(Home, "start", 0, "Navigation", key(Home)),
    b!(End, "end", 0, "Navigation", key(End)),
];
const PHYSICAL_PAGES: &[Binding] = &[
    b!(PageUp, "page up", 0, "Navigation", key(PageUp)),
    b!(PageDown, "page down", 0, "Navigation", key(PageDown)),
    b!(Home, "start", 0, "Navigation", key(Home)),
    b!(End, "end", 0, "Navigation", key(End)),
];
const USER_JUMPS: &[Binding] = &[
    b!(HalfPageUp, "previous user", 0, "Selection", ctrl(Char('u'))),
    b!(HalfPageDown, "next user", 0, "Selection", ctrl(Char('d'))),
];
const LIST: &[Binding] = &[
    b!(Down, "next", 2, "Navigation", key(Char('j')), key(Down)),
    b!(Up, "previous", 0, "Navigation", key(Char('k')), key(Up)),
    b!(Home, "start", 0, "Navigation", key(Char('g'))),
    b!(End, "end", 0, "Navigation", key(Char('G'))),
    b!(Close, "close", 3, "Actions", key(Esc), key(Char('q'))),
];
const CONFIRM: &[Binding] = &[b!(Confirm, "confirm", 1, "Actions", key(Enter))];
const FILTER: &[Binding] = &[b!(Filter, "filter", 4, "Actions", key(Char('/')))];
const MODEL_RECOVERY: &[Binding] = &[b!(
    ContinueCurrentModel,
    "keep current model",
    1,
    "Models",
    key(Char('u'))
)];
const MODEL_CONTROLS: &[Binding] = &[
    b!(
        EffortPrevious,
        "previous effort",
        0,
        "Settings",
        key(Char('h')),
        key(Left)
    ),
    b!(
        EffortNext,
        "effort",
        2,
        "Settings",
        key(Char('l')),
        key(Right)
    ),
    b!(
        ServiceTierPrevious,
        "previous tier",
        0,
        "Settings",
        key(Char('H')),
        shift(Left)
    ),
    b!(
        ServiceTierNext,
        "tier",
        3,
        "Settings",
        key(Char('L')),
        shift(Right)
    ),
];
const INSPECT: &[Binding] = &[b!(
    Back,
    "back",
    2,
    "Actions",
    key(Char('b')),
    key(Left),
    key(Backspace)
)];
const SKILLS: &[Binding] = &[
    b!(Toggle, "toggle", 3, "Skills", key(Char(' '))),
    b!(Reload, "reload", 0, "Skills", key(Char('r'))),
];
const EDITOR: &[Binding] = &[
    b!(Submit, "send", 1, "Editing", ctrl(Enter)),
    b!(Newline, "newline", 0, "Editing", key(Enter)),
    b!(Close, "normal", 2, "Editing", key(Esc)),
    b!(Backspace, "delete left", 0, "Editing", key(Backspace)),
    b!(Left, "left", 0, "Editing", key(Left)),
    b!(Right, "right", 0, "Editing", key(Right)),
    b!(WordLeft, "word left", 0, "Editing", ctrl(Left)),
    b!(WordRight, "word right", 0, "Editing", ctrl(Right)),
    b!(Up, "up", 0, "Editing", key(Up)),
    b!(Down, "down", 0, "Editing", key(Down)),
    b!(Home, "line start", 0, "Editing", key(Home)),
    b!(End, "line end", 0, "Editing", key(End)),
    b!(PageUp, "page up", 0, "Editing", key(PageUp)),
    b!(PageDown, "page down", 0, "Editing", key(PageDown)),
    b!(Paste, "paste", 0, "Editing", ctrl(Char('v'))),
    b!(Undo, "undo", 3, "Editing", ctrl(Char('z'))),
    b!(Redo, "redo", 4, "Editing", ctrl(Char('y'))),
    b!(DeleteToEnd, "delete to end", 0, "Editing", ctrl(Char('k'))),
    b!(
        DeleteLine,
        "delete line",
        0,
        "Editing",
        Key {
            modifiers: KeyModifiers::CONTROL.union(KeyModifiers::SHIFT),
            ..key(Char('k'))
        },
        Key {
            modifiers: KeyModifiers::CONTROL.union(KeyModifiers::SHIFT),
            ..key(Char('K'))
        }
    ),
];
const MODE: &[Binding] = &[b!(
    ToggleMode,
    "mode",
    3,
    "Session",
    key(BackTab),
    Key {
        modifiers: KeyModifiers::SHIFT,
        ..key(BackTab)
    }
)];
const MODELS: &[Binding] = &[b!(
    ModelPicker,
    "model / effort",
    4,
    "Session",
    Key {
        modifiers: KeyModifiers::ALT,
        ..key(Char('m'))
    }
)];
const TEXT_NAV: &[Binding] = &[
    b!(Close, "leave Visual / text", 0, "Selection", key(Esc)),
    b!(
        TextLeft,
        "move cursor",
        0,
        "Selection",
        key(Left),
        key(Char('h'))
    ),
    b!(
        TextDown,
        "next line",
        0,
        "Selection",
        key(Down),
        key(Char('j'))
    ),
    b!(
        TextUp,
        "previous line",
        0,
        "Selection",
        key(Up),
        key(Char('k'))
    ),
    b!(
        TextRight,
        "move right",
        0,
        "Selection",
        key(Right),
        key(Char('l'))
    ),
    b!(
        VisualChar,
        "character selection",
        1,
        "Selection",
        key(Char('v'))
    ),
    b!(VisualLine, "line selection", 1, "Selection", key(Char('V'))),
    b!(
        AskInSideChat,
        "ask in Side Chat",
        2,
        "Selection",
        key(Char('s'))
    ),
    b!(
        Copy,
        "yank selection / yy line",
        2,
        "Selection",
        key(Char('y'))
    ),
    b!(
        TextFirstLine,
        "first line",
        0,
        "Motion",
        Key {
            prefix: Some('g'),
            ..key(Char('g'))
        }
    ),
    Binding {
        action: Action::Type('w'),
        keys: &[key(Char('w'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('b'),
        keys: &[key(Char('b'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('e'),
        keys: &[key(Char('e'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('W'),
        keys: &[key(Char('W'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('B'),
        keys: &[key(Char('B'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('E'),
        keys: &[key(Char('E'))],
        label: "word forward/back/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('0'),
        keys: &[key(Char('0'))],
        label: "line start/first/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('^'),
        keys: &[key(Char('^'))],
        label: "line start/first/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('$'),
        keys: &[key(Char('$'))],
        label: "line start/first/end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('G'),
        keys: &[key(Char('G'))],
        label: "last line",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('f'),
        keys: &[key(Char('f'))],
        label: "find/till character",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('t'),
        keys: &[key(Char('t'))],
        label: "find/till character",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('F'),
        keys: &[key(Char('F'))],
        label: "find/till character",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('T'),
        keys: &[key(Char('T'))],
        label: "find/till character",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type(';'),
        keys: &[key(Char(';'))],
        label: "repeat/reverse find",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type(','),
        keys: &[key(Char(','))],
        label: "repeat/reverse find",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('o'),
        keys: &[key(Char('o'))],
        label: "switch selection end",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('i'),
        keys: &[key(Char('i'))],
        label: "word object (then w/W)",
        primary: 0,
        group: "Motion",
    },
    Binding {
        action: Action::Type('a'),
        keys: &[key(Char('a'))],
        label: "word object (then w/W)",
        primary: 0,
        group: "Motion",
    },
];
const SIDE_PANE: &[Binding] = &[b!(
    InsertToMain,
    "quote in main",
    3,
    "Side Chat",
    key(Char('m'))
)];
const SIDE_LIST: &[Binding] = &[
    b!(
        SideChatOverlay,
        "close list",
        0,
        "Side Chat",
        Key {
            modifiers: KeyModifiers::ALT,
            ..key(Char('b'))
        }
    ),
    b!(NewSideChat, "new Side Chat", 1, "Side Chat", key(Char('n'))),
    b!(
        NewSideChatFromClipboard,
        "ask about clipboard",
        1,
        "Side Chat",
        key(Char('p'))
    ),
    b!(
        SideChatReferenceInsert,
        "insert reference",
        1,
        "Side Chat",
        key(Char('r'))
    ),
];
const ASK_IN_SIDE: &[Binding] = &[b!(
    AskInSideChat,
    "ask in Side Chat",
    4,
    "Selection",
    key(Char('s'))
)];
const OPEN_LISTS: &[Binding] = &[
    b!(
        FileQuotes,
        "file quotes",
        0,
        "Session",
        Key {
            modifiers: KeyModifiers::CONTROL,
            ..key(Char('p'))
        }
    ),
    b!(
        SideChatOverlay,
        "Side Chat",
        0,
        "Session",
        Key {
            modifiers: KeyModifiers::ALT,
            ..key(Char('b'))
        }
    ),
    b!(
        JobsOverlay,
        "jobs",
        0,
        "Session",
        Key {
            modifiers: KeyModifiers::ALT,
            ..key(Char('j'))
        }
    ),
    b!(
        SubtasksOverlay,
        "subtasks",
        0,
        "Session",
        Key {
            modifiers: KeyModifiers::ALT,
            ..key(Char('s'))
        }
    ),
];
const COMPLETION: &[Binding] = &[
    b!(AcceptCompletion, "accept/run", 1, "Completion", key(Enter)),
    b!(
        Complete,
        "complete",
        1,
        "Completion",
        key(Tab),
        ctrl(Char('i'))
    ),
];
const NORMAL: &[Binding] = &[
    b!(
        PreviousTurn,
        "previous turn start",
        0,
        "Navigation",
        key(Char('['))
    ),
    b!(NextTurn, "next turn start", 0, "Navigation", key(Char(']'))),
    b!(Insert, "input", 1, "Actions", key(Char('i'))),
    b!(Select, "select", 2, "Actions", key(Char('v'))),
    b!(PlanReview, "plan choices", 3, "Actions", key(Char('p'))),
    b!(RecoverDraft, "recover draft", 1, "Actions", key(Char('r'))),
    b!(EditQueued, "edit queued", 2, "Actions", key(Char('e'))),
    b!(
        ConfirmWorker,
        "confirm worker",
        1,
        "Actions",
        key(Char('c')),
        ctrl(Char('y'))
    ),
    b!(Diagnostics, "diagnostics", 0, "Actions", key(Char('d'))),
    b!(Confirm, "retry handoff", 1, "Actions", key(Enter)),
];
const TRANSCRIPT: &[Binding] = &[
    b!(
        Down,
        "scroll down",
        4,
        "Navigation",
        key(Char('j')),
        key(Down)
    ),
    b!(Up, "scroll up", 0, "Navigation", key(Char('k')), key(Up)),
    b!(Home, "start", 0, "Navigation", chord('g', 'g')),
    b!(End, "bottom", 0, "Navigation", key(Char('G'))),
    b!(Close, "normal / select", 0, "Actions", key(Esc)),
    b!(FoldTurns, "fold turns", 0, "Folds", chord('z', 'm')),
    b!(FoldOlder, "fold older turns", 0, "Folds", chord('z', 'M')),
    b!(UnfoldAll, "unfold all", 0, "Folds", chord('z', 'R')),
];
const SELECTION: &[Binding] = &[
    b!(Copy, "copy/params", 1, "Selection", key(Char('y'))),
    b!(CopyOutput, "output", 0, "Selection", chord('y', 'y')),
    b!(CopyList, "list", 0, "Selection", key(Char('Y'))),
    JOB_TERMINATE,
    JOB_BACKGROUND,
    b!(Edit, "edit", 3, "Selection", ctrl(Char('e'))),
    b!(
        Confirm,
        "blocks / inspect child",
        2,
        "Selection",
        key(Enter)
    ),
    b!(FoldToggle, "toggle fold", 0, "Folds", chord('z', 'a')),
    b!(FoldClose, "close fold", 0, "Folds", chord('z', 'c')),
    b!(FoldOpen, "open fold", 0, "Folds", chord('z', 'o')),
];
const PROMPT_DISCLOSURE: &[Binding] = &[b!(
    FoldToggle,
    "toggle prompt",
    2,
    "Selection",
    key(Char('z')),
    key(Enter)
)];
const PLAN: &[Binding] = &[
    b!(Copy, "copy", 2, "Plan", key(Char('y')), ctrl(Char('y'))),
    b!(
        PlanImplement,
        "implement (new session)",
        0,
        "Plan",
        key(Char('1'))
    ),
    b!(
        PlanRevise,
        "revise / return",
        0,
        "Plan",
        key(Char('2')),
        key(Char('n'))
    ),
];
const QUESTION: &[Binding] = &[
    b!(Confirm, "answer", 1, "Question", key(Enter)),
    b!(
        SwitchPageTarget,
        "switch scroll target",
        0,
        "Question",
        key(Tab)
    ),
    b!(EditChoiceNote, "add note", 2, "Question", key(Char('n'))),
    b!(Close, "dismiss", 2, "Question", key(Esc), key(Char('q'))),
    b!(Home, "first choice", 0, "Question", key(Char('g'))),
    b!(End, "last choice", 0, "Question", key(Char('G'))),
    b!(Down, "next", 3, "Question", key(Down), key(Char('j'))),
    b!(Up, "previous", 0, "Question", key(Up), key(Char('k'))),
    b!(Toggle, "toggle", 2, "Question", key(Char(' '))),
    b!(Back, "previous question", 0, "Question", key(Left)),
];
const TEXT: &[Binding] = &[
    b!(Confirm, "accept", 1, "Text entry", key(Enter)),
    b!(
        SwitchPageTarget,
        "switch scroll target",
        0,
        "Text entry",
        key(Tab)
    ),
    b!(Close, "back", 2, "Text entry", key(Esc)),
    b!(Backspace, "delete left", 0, "Text entry", key(Backspace)),
    b!(Delete, "delete right", 0, "Text entry", key(Delete)),
    b!(Left, "left", 0, "Text entry", key(Left)),
    b!(Right, "right", 0, "Text entry", key(Right)),
    b!(WordLeft, "word left", 0, "Text entry", ctrl(Left)),
    b!(WordRight, "word right", 0, "Text entry", ctrl(Right)),
    b!(Home, "start", 0, "Text entry", key(Home)),
    b!(End, "end", 0, "Text entry", key(End)),
    b!(PageUp, "page up", 0, "Text entry", key(PageUp)),
    b!(PageDown, "page down", 0, "Text entry", key(PageDown)),
];
const JOB_TERMINATE: Binding = b!(Terminate, "terminate", 2, "Jobs", key(Char('x')));
const JOB_BACKGROUND: Binding = b!(MoveToBackground, "background", 3, "Jobs", key(Char('m')));
const JOBS: &[Binding] = &[JOB_TERMINATE];
const HELP: &[Binding] = &[b!(Help, "help", 5, "Help", key(Char('?')))];
const HELP_CLOSE: &[Binding] = &[b!(Help, "close", 5, "Help", key(Char('?')))];

pub fn bindings(context: KeyContext) -> impl Iterator<Item = &'static Binding> {
    use KeyContext::*;
    let selection = [
        if context == PromptDisclosure {
            PROMPT_DISCLOSURE
        } else {
            &[]
        },
        if context == SideBlockNav {
            SIDE_PANE
        } else {
            ASK_IN_SIDE
        },
        SELECTION,
        TRANSCRIPT,
        PHYSICAL_PAGES,
        USER_JUMPS,
        MODELS,
        OPEN_LISTS,
        PANES,
        GLOBAL,
        HELP,
    ];
    let groups: &[&[Binding]] = match context {
        Composer => &[EDITOR, MODE, MODELS, OPEN_LISTS, PANES, GLOBAL],
        Completion => &[
            COMPLETION,
            EDITOR,
            MODE,
            MODELS,
            OPEN_LISTS,
            &PANES[..1],
            GLOBAL,
        ],
        Transcript => &[
            NORMAL, TRANSCRIPT, PAGES, MODE, MODELS, OPEN_LISTS, PANES, SIDE_PANE, GLOBAL, HELP,
        ],
        BlockNav | PromptDisclosure | SideBlockNav => &selection,
        TextNav => &[TEXT_NAV, PANES, OPEN_LISTS, SIDE_PANE, GLOBAL, HELP],
        SideChatsList => &[SIDE_LIST, CONFIRM, LIST, PAGES, GLOBAL, HELP],
        OverlayList | SubtasksList => &[CONFIRM, LIST, PAGES, GLOBAL, HELP],
        OverlayInspect => &[LIST, PAGES, GLOBAL, HELP],
        SkillsList => &[CONFIRM, SKILLS, FILTER, LIST, PAGES, GLOBAL, HELP],
        SkillsInspect => &[INSPECT, SKILLS, FILTER, LIST, PAGES, GLOBAL, HELP],
        JobsList => &[CONFIRM, JOBS, LIST, PAGES, GLOBAL, HELP],
        JobsInspect => &[INSPECT, JOBS, LIST, PAGES, GLOBAL, HELP],
        ModelList => &[
            CONFIRM,
            MODEL_RECOVERY,
            MODEL_CONTROLS,
            FILTER,
            LIST,
            PAGES,
            GLOBAL,
            HELP,
        ],
        ModelConfirm => &[CONFIRM, MODEL_RECOVERY, LIST, PAGES, GLOBAL, HELP],
        PlanDecision => &[CONFIRM, PLAN, LIST, PHYSICAL_PAGES, GLOBAL, HELP],
        Question => &[QUESTION, PAGES, GLOBAL, HELP],
        TextEntry => &[TEXT, GLOBAL],
        Help => &[LIST, PAGES, GLOBAL, HELP_CLOSE],
    };
    // Preserve first binding precedence (completion before editor, for example).
    groups
        .iter()
        .flat_map(|group| group.iter())
        .filter(|binding| {
            // A focused prompt owns z and Enter immediately; other selection
            // contexts still expose the full transcript fold chords.
            context != PromptDisclosure
                || (binding.action != Action::Confirm
                    && binding.keys.iter().all(|key| key.prefix != Some('z')))
        })
        .collect::<Vec<_>>()
        .into_iter()
}

#[derive(Debug, Default)]
pub struct ChordState {
    context: Option<KeyContext>,
    prefix: Option<char>,
}
impl ChordState {
    pub fn clear(&mut self) {
        self.prefix = None;
        self.context = None;
    }
    pub fn pending(&self, prefix: char) -> bool {
        self.prefix == Some(prefix)
    }
    pub fn resolve(&mut self, context: KeyContext, mut event: KeyEvent) -> Option<Action> {
        if event.kind != KeyEventKind::Press {
            return None;
        }
        if let Char(ch) = event.code {
            if event.modifiers == KeyModifiers::SHIFT {
                event.modifiers = KeyModifiers::NONE;
            }
            if event.modifiers == KeyModifiers::CONTROL {
                event.code = Char(ch.to_ascii_lowercase());
            }
        }
        let prefix = if self.context == Some(context) {
            self.prefix.take()
        } else {
            self.prefix = None;
            None
        };
        self.context = Some(context);
        if let Some(prefix) = prefix
            && let Some(binding) = bindings(context).find(|b| {
                b.keys.iter().any(|key| {
                    key.prefix == Some(prefix)
                        && key.code == event.code
                        && key.modifiers == event.modifiers
                })
            })
        {
            return Some(binding.action);
        }
        if event.modifiers.is_empty()
            && let Char(ch @ ('g' | 'z')) = event.code
            && bindings(context).any(|b| b.keys.iter().any(|key| key.prefix == Some(ch)))
        {
            self.prefix = Some(ch);
            return None;
        }
        let action = bindings(context)
            .find(|b| b.matches_key(event.code, event.modifiers))
            .map(|b| b.action)
            .filter(|action| {
                !(prefix == Some('z') && matches!(action, Action::RecoverDraft | Action::Confirm))
            })
            .or_else(|| {
                if matches!(
                    context,
                    KeyContext::Composer
                        | KeyContext::Completion
                        | KeyContext::TextEntry
                        | KeyContext::TextNav
                ) && !event.modifiers.intersects(
                    KeyModifiers::CONTROL
                        | KeyModifiers::ALT
                        | KeyModifiers::SUPER
                        | KeyModifiers::HYPER
                        | KeyModifiers::META,
                ) && let Char(ch) = event.code
                {
                    return Some(Action::Type(ch));
                }
                None
            });
        // A first y is immediately useful; the second is an output-copy intent.
        // The selected entity still owns the timed, same-row admission check.
        if matches!(
            context,
            KeyContext::BlockNav | KeyContext::PromptDisclosure | KeyContext::SideBlockNav
        ) && action == Some(Action::Copy)
        {
            self.prefix = Some('y');
        }
        action
    }
}

impl Action {
    pub fn list_action(self) -> Option<zevria_tui_widgets::overlay::ListAction> {
        use zevria_tui_widgets::overlay::ListAction as L;
        Some(match self {
            Self::Up => L::Up,
            Self::Down => L::Down,
            Self::PageUp => L::PageUp,
            Self::PageDown => L::PageDown,
            Self::HalfPageUp => L::HalfPageUp,
            Self::HalfPageDown => L::HalfPageDown,
            Self::Home => L::Home,
            Self::End => L::End,
            Self::Close | Self::Cancel => L::Close,
            Self::Confirm => L::Confirm,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_picker_shortcut_is_noncapturing_press_only_and_keeps_ctrl_m() {
        for context in [
            KeyContext::Composer,
            KeyContext::Completion,
            KeyContext::Transcript,
            KeyContext::BlockNav,
        ] {
            let mut map = ChordState::default();
            let key = KeyEvent::new(Char('m'), KeyModifiers::ALT);
            assert_eq!(map.resolve(context, key), Some(Action::ModelPicker));
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                assert_eq!(map.resolve(context, KeyEvent { kind, ..key }), None);
            }
        }
        for context in [
            KeyContext::TextEntry,
            KeyContext::Help,
            KeyContext::Question,
            KeyContext::PlanDecision,
            KeyContext::ModelList,
        ] {
            assert_eq!(
                ChordState::default().resolve(context, KeyEvent::new(Char('m'), KeyModifiers::ALT)),
                None
            );
        }
        assert_eq!(
            ChordState::default().resolve(
                KeyContext::Composer,
                KeyEvent::new(Char('m'), KeyModifiers::CONTROL)
            ),
            None
        );
        assert_eq!(
            ChordState::default().resolve(
                KeyContext::Composer,
                KeyEvent::new(Enter, KeyModifiers::NONE)
            ),
            Some(Action::Newline)
        );
        assert_eq!(
            ChordState::default().resolve(
                KeyContext::Composer,
                KeyEvent::new(Enter, KeyModifiers::CONTROL)
            ),
            Some(Action::Submit)
        );
        assert_eq!(
            ChordState::default().resolve(
                KeyContext::Composer,
                KeyEvent::new(BackTab, KeyModifiers::NONE)
            ),
            Some(Action::ToggleMode)
        );
    }
    #[test]
    fn model_controls_distinguish_effort_and_tier_without_capturing_filter_text() {
        let mut map = ChordState::default();
        for (code, mods, action) in [
            (Char('h'), KeyModifiers::NONE, Action::EffortPrevious),
            (Left, KeyModifiers::NONE, Action::EffortPrevious),
            (Char('l'), KeyModifiers::NONE, Action::EffortNext),
            (Right, KeyModifiers::NONE, Action::EffortNext),
            (Char('H'), KeyModifiers::NONE, Action::ServiceTierPrevious),
            (Char('H'), KeyModifiers::SHIFT, Action::ServiceTierPrevious),
            (Left, KeyModifiers::SHIFT, Action::ServiceTierPrevious),
            (Char('L'), KeyModifiers::NONE, Action::ServiceTierNext),
            (Char('L'), KeyModifiers::SHIFT, Action::ServiceTierNext),
            (Right, KeyModifiers::SHIFT, Action::ServiceTierNext),
        ] {
            assert_eq!(
                map.resolve(KeyContext::ModelList, KeyEvent::new(code, mods)),
                Some(action)
            );
        }
        for ch in ['h', 'l', 'H', 'L'] {
            assert_eq!(
                map.resolve(
                    KeyContext::TextEntry,
                    KeyEvent::new(Char(ch), KeyModifiers::NONE)
                ),
                Some(Action::Type(ch))
            );
        }
    }
    #[test]
    fn chords_are_context_scoped_and_intervening_keys_consume_them() {
        let mut map = ChordState::default();
        let event = |ch| KeyEvent::new(Char(ch), KeyModifiers::NONE);
        assert_eq!(map.resolve(KeyContext::Transcript, event('g')), None);
        assert_eq!(
            map.resolve(KeyContext::Transcript, event('g')),
            Some(Action::Home)
        );
        for (ch, action) in [
            ('a', Action::FoldToggle),
            ('c', Action::FoldClose),
            ('o', Action::FoldOpen),
            ('m', Action::FoldTurns),
            ('M', Action::FoldOlder),
            ('R', Action::UnfoldAll),
        ] {
            assert_eq!(map.resolve(KeyContext::BlockNav, event('z')), None);
            assert_eq!(map.resolve(KeyContext::BlockNav, event(ch)), Some(action));
        }
        assert_eq!(
            map.resolve(KeyContext::BlockNav, event('y')),
            Some(Action::Copy)
        );
        assert_eq!(
            map.resolve(KeyContext::BlockNav, event('y')),
            Some(Action::CopyOutput)
        );
        map.resolve(KeyContext::Transcript, event('g'));
        assert_eq!(
            map.resolve(KeyContext::Composer, event('g')),
            Some(Action::Type('g'))
        );
        map.resolve(KeyContext::Transcript, event('z'));
        map.resolve(KeyContext::Transcript, event('j'));
        assert_eq!(map.resolve(KeyContext::Transcript, event('R')), None);
    }
    #[test]
    fn selected_prompt_toggles_without_starting_a_chord() {
        let mut map = ChordState::default();
        let z = KeyEvent::new(Char('z'), KeyModifiers::NONE);
        assert_eq!(map.resolve(KeyContext::BlockNav, z), None);
        assert!(map.pending('z'));
        for code in [Char('z'), Enter] {
            assert_eq!(
                map.resolve(
                    KeyContext::PromptDisclosure,
                    KeyEvent::new(code, KeyModifiers::NONE)
                ),
                Some(Action::FoldToggle)
            );
            assert!(!map.pending('z'));
        }
        assert_eq!(map.resolve(KeyContext::BlockNav, z), None);
        assert!(map.pending('z'));
    }

    #[test]
    fn overlays_share_keys_but_text_entry_keeps_printable_characters() {
        for context in [
            KeyContext::SideChatsList,
            KeyContext::OverlayList,
            KeyContext::SkillsList,
            KeyContext::SkillsInspect,
            KeyContext::JobsList,
            KeyContext::JobsInspect,
            KeyContext::SubtasksList,
            KeyContext::ModelList,
            KeyContext::ModelConfirm,
            KeyContext::Help,
        ] {
            let mut map = ChordState::default();
            for (ch, action) in [
                ('j', Action::Down),
                ('k', Action::Up),
                ('q', Action::Close),
                ('g', Action::Home),
                ('G', Action::End),
                ('?', Action::Help),
            ] {
                assert_eq!(
                    map.resolve(context, KeyEvent::new(Char(ch), KeyModifiers::NONE)),
                    Some(action)
                );
            }
        }
        for ch in ['j', 'q', '?'] {
            assert_eq!(
                ChordState::default().resolve(
                    KeyContext::TextEntry,
                    KeyEvent::new(Char(ch), KeyModifiers::NONE)
                ),
                Some(Action::Type(ch))
            );
        }
    }
    #[test]
    fn jobs_overlay_binds_terminate_but_not_move_to_background() {
        let mut map = ChordState::default();
        for context in [KeyContext::JobsList, KeyContext::JobsInspect] {
            assert_eq!(
                map.resolve(context, KeyEvent::new(Char('x'), KeyModifiers::NONE)),
                Some(Action::Terminate)
            );
            assert_eq!(
                map.resolve(context, KeyEvent::new(Char('m'), KeyModifiers::NONE)),
                None
            );
        }
    }
    #[test]
    fn side_selection_quotes_without_stealing_the_root_background_binding() {
        let m = KeyEvent::new(Char('m'), KeyModifiers::NONE);
        let mut map = ChordState::default();
        assert_eq!(
            map.resolve(KeyContext::BlockNav, m),
            Some(Action::MoveToBackground)
        );
        assert_eq!(
            map.resolve(KeyContext::SideBlockNav, m),
            Some(Action::InsertToMain)
        );
        assert_eq!(
            map.resolve(KeyContext::TextNav, m),
            Some(Action::InsertToMain)
        );
    }

    #[test]
    fn every_unshadowed_catalogue_binding_resolves_in_its_context() {
        for context in [
            KeyContext::Composer,
            KeyContext::Completion,
            KeyContext::Transcript,
            KeyContext::BlockNav,
            KeyContext::SideBlockNav,
            KeyContext::TextNav,
            KeyContext::SideChatsList,
            KeyContext::OverlayList,
            KeyContext::OverlayInspect,
            KeyContext::SkillsList,
            KeyContext::SkillsInspect,
            KeyContext::JobsList,
            KeyContext::JobsInspect,
            KeyContext::SubtasksList,
            KeyContext::ModelList,
            KeyContext::ModelConfirm,
            KeyContext::PlanDecision,
            KeyContext::Question,
            KeyContext::TextEntry,
            KeyContext::Help,
        ] {
            let mut seen = Vec::new();
            for binding in bindings(context) {
                for key in binding.keys {
                    let signature = (key.prefix, key.code, key.modifiers);
                    if seen.contains(&signature) {
                        continue;
                    }
                    seen.push(signature);
                    let mut resolver = ChordState::default();
                    if let Some(prefix) = key.prefix {
                        resolver.resolve(context, KeyEvent::new(Char(prefix), KeyModifiers::NONE));
                    }
                    assert_eq!(
                        resolver.resolve(context, KeyEvent::new(key.code, key.modifiers)),
                        Some(binding.action),
                        "{context:?}: {}",
                        binding.key_label()
                    );
                }
            }
        }
    }

    #[test]
    fn turn_navigation_is_normal_only_and_brackets_remain_text() {
        for (ch, action) in [('[', Action::PreviousTurn), (']', Action::NextTurn)] {
            let event = KeyEvent::new(Char(ch), KeyModifiers::NONE);
            assert_eq!(
                ChordState::default().resolve(KeyContext::Transcript, event),
                Some(action)
            );
            for context in [
                KeyContext::Composer,
                KeyContext::Completion,
                KeyContext::TextEntry,
            ] {
                assert_eq!(
                    ChordState::default().resolve(context, event),
                    Some(Action::Type(ch))
                );
            }
            for context in [
                KeyContext::BlockNav,
                KeyContext::OverlayList,
                KeyContext::OverlayInspect,
                KeyContext::SkillsList,
                KeyContext::SkillsInspect,
                KeyContext::JobsList,
                KeyContext::JobsInspect,
                KeyContext::SubtasksList,
                KeyContext::ModelList,
                KeyContext::ModelConfirm,
                KeyContext::PlanDecision,
                KeyContext::Question,
                KeyContext::Help,
            ] {
                assert_eq!(
                    ChordState::default().resolve(context, event),
                    None,
                    "{context:?}"
                );
            }
            let binding = bindings(KeyContext::Transcript)
                .find(|binding| binding.action == action)
                .unwrap();
            assert_eq!(binding.group, "Navigation");
            assert_eq!(binding.primary, 0, "help only, not the compact footer");
        }
        for (ch, action) in [('u', Action::HalfPageUp), ('d', Action::HalfPageDown)] {
            assert_eq!(
                ChordState::default().resolve(
                    KeyContext::BlockNav,
                    KeyEvent::new(Char(ch), KeyModifiers::CONTROL)
                ),
                Some(action)
            );
        }
    }

    #[test]
    fn edit_queued_is_transcript_only_and_has_one_spelling() {
        let event = KeyEvent::new(Char('e'), KeyModifiers::NONE);
        assert_eq!(
            ChordState::default().resolve(KeyContext::Transcript, event),
            Some(Action::EditQueued)
        );
        assert_eq!(
            ChordState::default().resolve(KeyContext::Composer, event),
            Some(Action::Type('e'))
        );
        assert_eq!(
            ChordState::default().resolve(KeyContext::BlockNav, event),
            None
        );
        for context in [KeyContext::Composer, KeyContext::BlockNav] {
            assert!(!bindings(context).any(|b| b.action == Action::EditQueued));
        }
        let entries = bindings(KeyContext::Transcript)
            .filter(|b| b.action == Action::EditQueued)
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key_label(), "e");
        assert_eq!(entries[0].label, "edit queued");
    }

    #[test]
    fn labels_have_one_spelling() {
        assert_eq!(key_label(Char('c'), KeyModifiers::CONTROL), "Ctrl+C");
        assert_eq!(key_label(Enter, KeyModifiers::CONTROL), "Ctrl+Enter");
        assert_eq!(key_label(BackTab, KeyModifiers::NONE), "Shift+Tab");
        assert_eq!(key_label(PageUp, KeyModifiers::NONE), "PgUp");
    }
}

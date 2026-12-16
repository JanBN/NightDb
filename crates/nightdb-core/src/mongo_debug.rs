//! Shared, engine-agnostic types for interactive MongoDB JavaScript debugging.
//!
//! Keeping these types in `nightdb-core` decouples `nightdb-app` (UI) from the
//! underlying JS debugger transport (currently out-of-process V8 via Node.js
//! `--inspect` CDP, and swappable to in-process `v8::inspector` later).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

/// Commands sent from the UI to an active JS debug session.
#[derive(Debug, Clone)]
pub enum DebugCommand {
    Continue,
    StepOver,
    StepInto,
    StepOut,
    Pause,
    Abort,
    /// Replaces the full set of active 1-based line breakpoints in the user script.
    SetBreakpoints {
        lines: Vec<u32>,
    },
    /// Evaluates an expression in the given call frame (or globally if `None`).
    Eval {
        request_id: u64,
        call_frame_id: Option<String>,
        expression: String,
    },
    /// Fetches child properties for an expandable object/array `object_id`.
    GetProperties {
        request_id: u64,
        object_id: String,
    },
    /// Serializes an object/array `object_id` as pretty-printed JSON.
    SerializeJson {
        request_id: u64,
        object_id: String,
    },
    /// Updates the list of watch expressions to evaluate on each pause / frame switch.
    SetWatches {
        expressions: Vec<String>,
    },
    /// Switches the active call frame (0 = top frame) and refreshes watches/scopes.
    SelectFrame {
        frame_index: usize,
    },
}

/// A single variable or property shown in Scopes, Watch, or Debug Console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugVar {
    pub name: String,
    pub value: String,
    pub type_name: String,
    pub subtype: Option<String>,
    pub object_id: Option<String>,
    pub expandable: bool,
}

/// Scope kind in a call frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugScopeKind {
    Local,
    Closure,
    Script,
    Block,
    Catch,
    With,
    Global,
    Other(String),
}

impl DebugScopeKind {
    pub fn label(&self) -> &str {
        match self {
            Self::Local => "Local",
            Self::Closure => "Closure",
            Self::Script => "Script",
            Self::Block => "Block",
            Self::Catch => "Catch",
            Self::With => "With",
            Self::Global => "Global",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// One lexical scope attached to a call frame.
#[derive(Debug, Clone)]
pub struct DebugScope {
    pub kind: DebugScopeKind,
    pub name: Option<String>,
    pub object_id: Option<String>,
    pub vars: Vec<DebugVar>,
}

/// One frame in the paused JavaScript call stack.
#[derive(Debug, Clone)]
pub struct DebugFrame {
    pub call_frame_id: String,
    pub function_name: String,
    /// 1-based line number in the user script.
    pub line: u32,
    /// 1-based column number in the user script.
    pub column: u32,
    pub scopes: Vec<DebugScope>,
}

/// Result of evaluating a single watch expression.
#[derive(Debug, Clone)]
pub struct WatchResult {
    pub expression: String,
    pub value: Result<DebugVar, String>,
}

/// Snapshot emitted whenever execution pauses (breakpoint, step, `debugger;`, or manual pause).
#[derive(Debug, Clone)]
pub struct DebugPausedState {
    pub reason: String,
    /// 1-based line number of the active frame.
    pub line: u32,
    /// 1-based column number of the active frame.
    pub column: u32,
    pub frames: Vec<DebugFrame>,
    pub selected_frame: usize,
    pub watches: Vec<WatchResult>,
}

/// Events streamed from the JS debug session to the UI.
#[derive(Debug, Clone)]
pub enum DebugEvent {
    Started {
        engine: String,
    },
    Paused(DebugPausedState),
    Resumed,
    ConsoleLog(String),
    EvalResult {
        request_id: u64,
        expression: String,
        result: Result<DebugVar, String>,
    },
    PropertiesResult {
        request_id: u64,
        object_id: String,
        result: Result<Vec<DebugVar>, String>,
    },
    JsonSerialized {
        request_id: u64,
        result: Result<String, String>,
    },
    WatchesUpdated(Vec<WatchResult>),
}

/// Handle held by the UI to control a running JS debug session.
#[derive(Clone)]
pub struct MongoDebugSessionHandle {
    tx: mpsc::Sender<DebugCommand>,
    aborted: Arc<AtomicBool>,
}

impl MongoDebugSessionHandle {
    pub fn new(tx: mpsc::Sender<DebugCommand>, aborted: Arc<AtomicBool>) -> Self {
        Self { tx, aborted }
    }

    pub fn send(&self, cmd: DebugCommand) {
        if matches!(cmd, DebugCommand::Abort) {
            self.aborted.store(true, Ordering::SeqCst);
        }
        let _ = self.tx.send(cmd);
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

//! What goes over the pipe of a VM. Both sides come from the same build; `VERSION` catches a program that was updated
//! while a VM was on.

use devices::StopReason;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToEngine {
    /// First message.
    Hello { version: u32 },
    Key { code: u8, extended: bool, down: bool },
    PointerAbs { x: u32, y: u32 },
    PointerButtons(u8),
    PointerWheel(i32),
    Serial(Vec<u8>),
    /// The console is only for this client until it gives it back or leaves: the others can neither type nor see. Answered with
    /// `Done`: whether nobody else has it.
    TakeSerial { id: u32 },
    FreeSerial,
    /// Answered with `Done` of the same `id`.
    Pause { id: u32 },
    /// Asks the operating system to shut down. Answered with `Done`: whether it listens to the button.
    PowerButton { id: u32 },
    /// This client acts for an AI agent. `owner`: the agent turned the VM on, so it goes off some time after the agent left.
    Agent { owner: bool },
    /// Whether this client wants the VM to be heard on this PC. Without any that does, it is silent.
    Listen(bool),
    Resume,
    Stop,
    Reset,
    /// Nobody looks at the picture sent with this `hold` any more: its memory may be drawn on again.
    ScreenDone { hold: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromEngine {
    /// First message.
    Hello { version: u32, name: String, dir: String },
    /// A machine was built: the first one, or the one after a guest reset. Input goes to it from now on.
    Ready { epoch: u32, display: bool, pointer: bool },
    Paused(bool),
    Done { id: u32, ok: bool },
    Serial(Vec<u8>),
    Screen { epoch: u32, generation: u64, frame: Option<u64>, picture: Option<Picture> },
    Cursor { epoch: u32, cursor: Option<Cursor> },
    CursorMoved { epoch: u32, x: i32, y: i32 },
    Accelerator { epoch: u32, name: Option<String> },
    /// Last message.
    Exited(Exit),
}

/// Where the pixels are: a named section of `size` bytes, first pixel at `offset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub hold: u64,
    pub section: String,
    pub size: u64,
    pub offset: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub x: i32,
    pub y: i32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exit {
    PowerOff,
    Reset,
    HostRequest,
    DebugExit(i32),
    Error(String),
    /// The machine could not be built.
    Failed(String),
}

impl From<Result<StopReason, String>> for Exit {
    fn from(r: Result<StopReason, String>) -> Self {
        match r {
            Ok(StopReason::PowerOff) => Exit::PowerOff,
            Ok(StopReason::Reset) => Exit::Reset,
            Ok(StopReason::HostRequest) => Exit::HostRequest,
            Ok(StopReason::DebugExit(c)) => Exit::DebugExit(c),
            Ok(StopReason::Error(e)) => Exit::Error(e),
            Err(e) => Exit::Failed(e),
        }
    }
}

impl From<Exit> for Result<StopReason, String> {
    fn from(e: Exit) -> Self {
        Ok(match e {
            Exit::PowerOff => StopReason::PowerOff,
            Exit::Reset => StopReason::Reset,
            Exit::HostRequest => StopReason::HostRequest,
            Exit::DebugExit(c) => StopReason::DebugExit(c),
            Exit::Error(e) => StopReason::Error(e),
            Exit::Failed(e) => return Err(e),
        })
    }
}

//! The trace session: one of the system logger, for the processes with their command line, with the kernel's other providers in it.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};

use crate::decode::{FILE_EVENTS, FILE_KEYWORDS, NETWORK_KEYWORDS, PROCESS_KEYWORDS, Provider, REGISTRY_KEYWORDS, decode};
use crate::tracker::Raw;

const NAME: &str = "SharpnessVM-Lab";
const SYSTEM_PROCESS: GUID = GUID::from_u128(0x3d6fa8d0_fe05_11d0_9dda_00c04fd7ba7c);
/// The events the trace itself reports as lost.
const LOST: GUID = GUID::from_u128(0x6a399ae0_4bc6_4de9_870b_3657f8947e7e);
const PROVIDERS: [(GUID, Provider, u64); 4] = [
    (GUID::from_u128(0x22fb2cd6_0e7b_422b_a0c7_2fad1fd0e716), Provider::Process, PROCESS_KEYWORDS),
    (GUID::from_u128(0xedd08927_9cc4_4e65_b970_c2560fb5c289), Provider::File, FILE_KEYWORDS),
    (GUID::from_u128(0x70eb4f03_c1de_4f73_a051_33d13d5413bd), Provider::Registry, REGISTRY_KEYWORDS),
    (GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88), Provider::Network, NETWORK_KEYWORDS),
];

/// `EVENT_FILTER_EVENT_ID` with its list.
#[repr(C)]
struct Ids {
    only_these: u8,
    reserved: u8,
    count: u16,
    ids: [u16; FILE_EVENTS.len()],
}

type Handler = Box<dyn Fn(u64, Raw) + Send + Sync>;

struct Context {
    handler: Handler,
    lost: AtomicU64,
}

pub struct Trace {
    session: CONTROLTRACE_HANDLE,
    reader: Option<JoinHandle<()>>,
    context: Arc<Context>,
}

#[repr(C)]
struct Properties {
    base: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

impl Properties {
    fn new() -> Self {
        let mut p = Self { base: EVENT_TRACE_PROPERTIES::default(), name: [0; 64] };
        p.base.Wnode.BufferSize = size_of::<Self>() as u32;
        p.base.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        // The clock of the system, which is the one the events are told in.
        p.base.Wnode.ClientContext = 2;
        p.base.BufferSize = 256;
        p.base.MinimumBuffers = 32;
        p.base.MaximumBuffers = 128;
        p.base.FlushTimer = 1;
        p.base.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        p.base.EnableFlags = EVENT_TRACE_FLAG_PROCESS;
        p.base.LoggerNameOffset = std::mem::offset_of!(Self, name) as u32;
        p
    }
}

fn check(what: &str, e: WIN32_ERROR) -> Result<(), String> {
    if e == ERROR_SUCCESS { Ok(()) } else { Err(format!("{what}: {}", windows::core::Error::from(e))) }
}

/// Stops the session with this name or handle, and returns how many events it lost.
fn stop(session: CONTROLTRACE_HANDLE, name: PCWSTR) -> u64 {
    let mut p = Properties::new();
    // SAFETY: the properties have room for the name, as their size says.
    let _ = unsafe { ControlTraceW(session, name, &mut p.base, EVENT_TRACE_CONTROL_STOP) };
    p.base.EventsLost as u64 + p.base.RealTimeBuffersLost as u64
}

impl Trace {
    pub fn start(handler: Handler) -> Result<Self, String> {
        let name = HSTRING::from(NAME);
        let mut session = CONTROLTRACE_HANDLE::default();
        // SAFETY: the properties have room for the name, as their size says.
        let mut begin = || unsafe { StartTraceW(&mut session, &name, &mut Properties::new().base) };
        let mut result = begin();
        if result == ERROR_ALREADY_EXISTS {
            // One left by a helper that did not end well.
            stop(CONTROLTRACE_HANDLE::default(), PCWSTR(name.as_ptr()));
            result = begin();
        }
        check("the trace session did not start", result)?;
        let mut trace = Self { session, reader: None, context: Arc::new(Context { handler, lost: AtomicU64::new(0) }) };
        // The reader first: the providers only talk once somebody listens.
        let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(name.as_ptr() as *mut u16), ..Default::default() };
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        log.Context = Arc::as_ptr(&trace.context) as *mut c_void;
        // SAFETY: the name lives through the call, and the context until the reader has ended (`end`).
        let reader = unsafe { OpenTraceW(&mut log) };
        if reader.Value == u64::MAX {
            return Err(format!("the trace could not be read: {}", windows::core::Error::from_thread()));
        }
        trace.reader = Some(std::thread::spawn(move || {
            // SAFETY: the handle was just opened and is closed here, once.
            unsafe {
                let _ = ProcessTrace(&[reader], None, None);
                let _ = CloseTrace(reader);
            }
        }));
        let ids = Ids { only_these: 1, reserved: 0, count: FILE_EVENTS.len() as u16, ids: FILE_EVENTS };
        let mut filter = EVENT_FILTER_DESCRIPTOR { Ptr: &ids as *const _ as u64, Size: size_of::<Ids>() as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
        let only_ids = ENABLE_TRACE_PARAMETERS {
            Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
            EnableFilterDesc: &mut filter,
            FilterDescCount: 1,
            ..Default::default()
        };
        for (id, provider, keywords) in PROVIDERS {
            let parameters = (provider == Provider::File).then_some(&only_ids as *const _);
            // SAFETY: the session is open, and the id and the filter live through the call.
            let r = unsafe { EnableTraceEx2(session, &id, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_VERBOSE as u8, keywords, 0, 0, parameters) };
            check(&format!("events of {provider:?}"), r)?;
        }
        Ok(trace)
    }

    fn end(&mut self) -> u64 {
        let Some(reader) = self.reader.take() else {
            stop(self.session, PCWSTR::null());
            return 0;
        };
        let lost = stop(self.session, PCWSTR::null());
        // It gives what is left in the buffers and then ends.
        let _ = reader.join();
        lost.max(self.context.lost.load(Relaxed))
    }

    /// Ends once every event has been handled. Returns how many Windows lost.
    pub fn finish(mut self) -> u64 {
        let lost = self.end();
        self.session = CONTROLTRACE_HANDLE::default();
        lost
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if self.session != CONTROLTRACE_HANDLE::default() {
            self.end();
        }
    }
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    // SAFETY: Windows gives a valid record, and `Context` outlives the reader.
    let (record, context) = unsafe { (&*record, &*((*record).UserContext as *const Context)) };
    let header = &record.EventHeader;
    if header.ProviderId == LOST {
        context.lost.fetch_add(1, Relaxed);
        return;
    }
    let (provider, kind) = if header.ProviderId == SYSTEM_PROCESS {
        (Provider::System, header.EventDescriptor.Opcode as u16)
    } else if let Some((_, p, _)) = PROVIDERS.iter().find(|p| p.0 == header.ProviderId) {
        (*p, header.EventDescriptor.Id)
    } else {
        return;
    };
    let data = if record.UserDataLength == 0 {
        &[]
    } else {
        // SAFETY: the record says how long its data is.
        unsafe { std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize) }
    };
    // From 1601 in tenths of a microsecond to 1970 in microseconds.
    let time = (header.TimeStamp as u64 / 10).saturating_sub(11_644_473_600_000_000);
    // A panic must not cross into Windows.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(raw) = decode(provider, kind, header.EventDescriptor.Version, header.ProcessId, data) {
            (context.handler)(time, raw);
        }
    }));
}

/// The kernel's name of each drive, such as `\Device\HarddiskVolume3` for `C:`.
pub fn volumes() -> Vec<(String, String)> {
    ('A'..='Z')
        .filter_map(|letter| {
            let drive = format!("{letter}:");
            let mut buf = [0u16; 512];
            // SAFETY: the buffer goes with its length.
            let n = unsafe { QueryDosDeviceW(&HSTRING::from(&drive), Some(&mut buf)) } as usize;
            let name = String::from_utf16_lossy(buf[..n].split(|&c| c == 0).next()?);
            (!name.is_empty()).then_some((name, drive))
        })
        .collect()
}

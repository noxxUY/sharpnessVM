//! Events, timers and task priority levels.
//!
//! Interrupts stay off in this firmware: timers are looked at whenever a program waits, stalls, polls an event or goes
//! back to the application level, and that is when their notification functions run.
use super::{guids, st};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use r_efi::efi::{self, Event, Guid, Status};

pub struct EventRec {
    ty: u32,
    tpl: usize,
    notify: Option<efi::EventNotify>,
    ctx: *mut c_void,
    group: Option<Guid>,
    signaled: bool,
    /// Its notification function has to run once the priority level allows it.
    queued: bool,
    deadline_us: Option<u64>,
    period_us: u64,
    is_key: bool,
}

fn add(e: EventRec) -> Event {
    let e = Box::into_raw(Box::new(e));
    st().events.push(e);
    e as Event
}

/// The event behind the console's `WaitForKey`: signaled while a key waits.
pub fn new_key_event() -> Event {
    add(EventRec {
        ty: efi::EVT_NOTIFY_WAIT,
        tpl: efi::TPL_NOTIFY,
        notify: None,
        ctx: core::ptr::null_mut(),
        group: None,
        signaled: false,
        queued: false,
        deadline_us: None,
        period_us: 0,
        is_key: true,
    })
}

fn find(e: Event) -> Option<&'static mut EventRec> {
    st().events.iter().find(|&&p| p as Event == e).map(|&p| unsafe { &mut *p })
}

fn mark(ev: &mut EventRec) {
    if !ev.signaled {
        ev.signaled = true;
        ev.queued = ev.ty & efi::EVT_NOTIFY_SIGNAL != 0;
    }
}

/// Runs the notification functions above the current priority level, the most urgent first.
fn dispatch() {
    let level = st().tpl;
    loop {
        let next = st().events.iter().copied().filter(|&p| unsafe { (*p).queued && (*p).tpl > level }).max_by_key(|&p| unsafe { (*p).tpl });
        let Some(p) = next else { break };
        let ev = unsafe { &mut *p };
        ev.queued = false;
        ev.signaled = false;
        st().tpl = ev.tpl;
        if let Some(f) = ev.notify {
            let ctx = ev.ctx;
            // The function may close the event: `ev` is not used after this.
            unsafe { f(p as Event, ctx) };
        }
        st().tpl = level;
    }
}

/// Signals the timers that are due and runs what is waiting to run.
pub fn poll() {
    // The timer interrupt of real firmware comes at the highest level.
    if st().tpl < efi::TPL_HIGH_LEVEL {
        let now = crate::time::now_us();
        for &p in &st().events {
            let ev = unsafe { &mut *p };
            let Some(due) = ev.deadline_us.filter(|&d| now >= d) else { continue };
            // A period of 0 means every tick; missed ticks are not made up for.
            let period = ev.period_us;
            ev.deadline_us = (period > 0).then(|| (due + period).max(now));
            mark(ev);
        }
    }
    dispatch();
}

pub fn signal_group(group: &Guid) {
    for &p in &st().events {
        let ev = unsafe { &mut *p };
        if ev.group.as_ref().is_some_and(|g| guids::eq(g, group)) {
            mark(ev);
        }
    }
    dispatch();
}

/// Waits `us` microseconds while timers go on.
pub fn stall(us: u64) {
    let end = crate::time::now_us() + us;
    loop {
        poll();
        if crate::time::now_us() >= end {
            break;
        }
        core::hint::spin_loop();
    }
}

pub unsafe extern "efiapi" fn raise_tpl(new: usize) -> usize {
    core::mem::replace(&mut st().tpl, new)
}

pub unsafe extern "efiapi" fn restore_tpl(old: usize) {
    st().tpl = old;
    poll();
}

fn create(ty: u32, tpl: usize, notify: Option<efi::EventNotify>, ctx: *mut c_void, group: Option<Guid>, out: *mut Event) -> Status {
    super::trace("CreateEvent");
    let notifies = ty & (efi::EVT_NOTIFY_SIGNAL | efi::EVT_NOTIFY_WAIT) != 0;
    if out.is_null() || (notifies && (notify.is_none() || tpl <= efi::TPL_APPLICATION)) {
        return Status::INVALID_PARAMETER;
    }
    // The two event types older than groups.
    let group = match ty {
        efi::EVT_SIGNAL_EXIT_BOOT_SERVICES => Some(efi::EVENT_GROUP_EXIT_BOOT_SERVICES),
        efi::EVT_SIGNAL_VIRTUAL_ADDRESS_CHANGE => Some(efi::EVENT_GROUP_VIRTUAL_ADDRESS_CHANGE),
        _ => group,
    };
    let e = add(EventRec { ty, tpl, notify, ctx, group, signaled: false, queued: false, deadline_us: None, period_us: 0, is_key: false });
    if let (Some(f), true) = (notify, group.is_some_and(|g| guids::eq(&g, &efi::EVENT_GROUP_VIRTUAL_ADDRESS_CHANGE))) {
        if !super::runtime::on_address_change(e, f, ctx) {
            unsafe { close_event(e) };
            return Status::OUT_OF_RESOURCES;
        }
    }
    unsafe { *out = e };
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn create_event(ty: u32, tpl: usize, notify: Option<efi::EventNotify>, ctx: *mut c_void, out: *mut Event) -> Status {
    create(ty, tpl, notify, ctx, None, out)
}

pub unsafe extern "efiapi" fn create_event_ex(ty: u32, tpl: usize, notify: Option<efi::EventNotify>, ctx: *const c_void, group: *const Guid, out: *mut Event) -> Status {
    let group = if group.is_null() { None } else { Some(unsafe { *group }) };
    create(ty, tpl, notify, ctx as *mut c_void, group, out)
}

pub unsafe extern "efiapi" fn set_timer(e: Event, kind: u32, ticks_100ns: u64) -> Status {
    super::trace("SetTimer");
    let Some(ev) = find(e) else { return Status::INVALID_PARAMETER };
    let us = ticks_100ns / 10;
    let due = Some(crate::time::now_us().saturating_add(us));
    (ev.deadline_us, ev.period_us) = match kind {
        efi::TIMER_CANCEL => (None, 0),
        efi::TIMER_PERIODIC => (due, us.max(1000)),
        efi::TIMER_RELATIVE => (due, 0),
        _ => return Status::INVALID_PARAMETER,
    };
    Status::SUCCESS
}

/// Whether the event is signaled; if so, it no longer is.
fn take(e: Event) -> Result<bool, Status> {
    let Some(ev) = find(e) else { return Err(Status::INVALID_PARAMETER) };
    if ev.ty & efi::EVT_NOTIFY_SIGNAL != 0 {
        return Err(Status::INVALID_PARAMETER);
    }
    if ev.is_key {
        return Ok(super::console::key_pending());
    }
    if !ev.signaled && ev.ty & efi::EVT_NOTIFY_WAIT != 0 {
        if let Some(f) = ev.notify {
            let level = core::mem::replace(&mut st().tpl, ev.tpl);
            unsafe { f(e, ev.ctx) };
            st().tpl = level;
        }
    }
    Ok(find(e).is_some_and(|ev| core::mem::take(&mut ev.signaled)))
}

pub unsafe extern "efiapi" fn wait_for_event(n: usize, events: *mut Event, index: *mut usize) -> Status {
    super::trace("WaitForEvent");
    if n == 0 || events.is_null() {
        return Status::INVALID_PARAMETER;
    }
    if st().tpl != efi::TPL_APPLICATION {
        return Status::UNSUPPORTED;
    }
    loop {
        poll();
        for i in 0..n {
            let r = take(unsafe { *events.add(i) });
            if r == Ok(false) {
                continue;
            }
            if !index.is_null() {
                unsafe { *index = i };
            }
            return r.map_or_else(|e| e, |_| Status::SUCCESS);
        }
        core::hint::spin_loop();
    }
}

pub unsafe extern "efiapi" fn check_event(e: Event) -> Status {
    poll();
    match take(e) {
        Ok(true) => Status::SUCCESS,
        Ok(false) => Status::NOT_READY,
        Err(e) => e,
    }
}

pub unsafe extern "efiapi" fn signal_event(e: Event) -> Status {
    super::trace("SignalEvent");
    let Some(ev) = find(e) else { return Status::INVALID_PARAMETER };
    match ev.group {
        Some(g) => signal_group(&g),
        None => {
            mark(ev);
            dispatch();
        }
    }
    Status::SUCCESS
}

pub unsafe extern "efiapi" fn close_event(e: Event) -> Status {
    super::trace("CloseEvent");
    let s = st();
    let Some(i) = s.events.iter().position(|&p| p as Event == e) else { return Status::INVALID_PARAMETER };
    drop(unsafe { Box::from_raw(s.events.remove(i)) });
    super::runtime::forget_address_change(e);
    let closed: Vec<_> = s.notifies.iter().copied().filter(|&r| unsafe { (*r).event } == e).collect();
    s.notifies.retain(|r| !closed.contains(r));
    closed.into_iter().for_each(|r| drop(unsafe { Box::from_raw(r) }));
    Status::SUCCESS
}

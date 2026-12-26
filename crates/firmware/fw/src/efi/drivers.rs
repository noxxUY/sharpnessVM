//! The UEFI driver model: connecting drivers to controllers and keeping track of who uses what.
use super::{Open, protocols, st};
use alloc::vec::Vec;
use r_efi::efi::{self, Boolean, Guid, Handle, Status};
use r_efi::protocols::{device_path, driver_binding};

fn binding(h: Handle) -> Option<*mut driver_binding::Protocol> {
    protocols::find(h, &driver_binding::PROTOCOL_GUID).map(|p| p as *mut driver_binding::Protocol)
}

/// The drivers to try on a controller: the ones the caller names, then the rest from the newest version down.
fn candidates(first: *mut Handle) -> Vec<*mut driver_binding::Protocol> {
    let mut named = Vec::new();
    let mut p = first;
    while !p.is_null() && !unsafe { *p }.is_null() {
        let image = unsafe { *p };
        named.extend(protocols::handles_with(&driver_binding::PROTOCOL_GUID).into_iter().filter_map(binding).filter(|&b| unsafe { (*b).image_handle } == image));
        p = unsafe { p.add(1) };
    }
    let mut rest: Vec<_> = protocols::handles_with(&driver_binding::PROTOCOL_GUID).into_iter().filter_map(binding).filter(|b| !named.contains(b)).collect();
    rest.sort_by_key(|&b| core::cmp::Reverse(unsafe { (*b).version }));
    named.extend(rest);
    named
}

/// Every `Open` on a handle, with the protocol it is for.
fn opens(h: Handle) -> Vec<Open> {
    protocols::handle_rec(h).map_or(Vec::new(), |r| r.protocols.iter().flat_map(|p| p.opens.iter().copied()).collect())
}

fn children(h: Handle, agent: Option<Handle>) -> Vec<Handle> {
    let mut found = Vec::new();
    for o in opens(h) {
        if o.attributes & efi::OPEN_PROTOCOL_BY_CHILD_CONTROLLER != 0 && agent.is_none_or(|a| a == o.agent) && !found.contains(&o.controller) {
            found.push(o.controller);
        }
    }
    found
}

pub fn connect(h: Handle, first: *mut Handle, remaining: *mut device_path::Protocol, recursive: bool) -> Status {
    if protocols::handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    let mut started = false;
    let mut left = candidates(first);
    // A driver that starts can make the controller fit for one that was refused before: begin again after each.
    'again: loop {
        for (i, &b) in left.iter().enumerate() {
            let driver = unsafe { &*b };
            if unsafe { (driver.supported)(b, h, remaining) } != Status::SUCCESS {
                continue;
            }
            left.remove(i);
            started |= unsafe { (driver.start)(b, h, remaining) } == Status::SUCCESS;
            continue 'again;
        }
        break;
    }
    if recursive {
        for c in children(h, None) {
            connect(c, core::ptr::null_mut(), core::ptr::null_mut(), true);
        }
    }
    let nothing_left = !remaining.is_null() && unsafe { (*remaining).r#type } == device_path::TYPE_END;
    if started || nothing_left { Status::SUCCESS } else { Status::NOT_FOUND }
}

pub unsafe extern "efiapi" fn connect_controller(h: Handle, first: *mut Handle, remaining: *mut device_path::Protocol, recursive: Boolean) -> Status {
    super::trace("ConnectController");
    connect(h, first, remaining, recursive.into())
}

/// Stops the drivers of a controller: all of them, or only `driver`; for all their children, or only `child`.
pub unsafe extern "efiapi" fn disconnect_controller(h: Handle, driver: Handle, child: Handle) -> Status {
    super::trace("DisconnectController");
    if protocols::handle_rec(h).is_none() {
        return Status::INVALID_PARAMETER;
    }
    let mut agents: Vec<Handle> = Vec::new();
    for o in opens(h) {
        if o.attributes & efi::OPEN_PROTOCOL_BY_DRIVER != 0 && o.controller == h && !agents.contains(&o.agent) {
            agents.push(o.agent);
        }
    }
    let mut stopped = false;
    let mut failed = false;
    for agent in agents {
        let Some(b) = binding(agent) else { continue };
        let d = unsafe { &*b };
        if !driver.is_null() && d.image_handle != driver && agent != driver {
            continue;
        }
        let all = children(h, Some(agent));
        let mut stop: Vec<Handle> = all.iter().copied().filter(|&c| child.is_null() || c == child).collect();
        if !child.is_null() && stop.is_empty() {
            continue;
        }
        let whole = stop.len() == all.len();
        let mut status = Status::SUCCESS;
        if !stop.is_empty() {
            status = unsafe { (d.stop)(b, h, stop.len(), stop.as_mut_ptr()) };
        }
        if status == Status::SUCCESS && whole {
            status = unsafe { (d.stop)(b, h, 0, core::ptr::null_mut()) };
        }
        if status == Status::SUCCESS { stopped = true } else { failed = true }
    }
    match (stopped, failed) {
        (true, _) => Status::SUCCESS,
        (false, true) => Status::DEVICE_ERROR,
        // Nothing was managing it, which is what the caller wants.
        (false, false) if driver.is_null() => Status::SUCCESS,
        (false, false) => Status::NOT_FOUND,
    }
}

pub unsafe extern "efiapi" fn open_protocol_information(h: Handle, guid: *mut Guid, out: *mut *mut efi::OpenProtocolInformationEntry, count: *mut usize) -> Status {
    super::trace("OpenProtocolInformation");
    if guid.is_null() || out.is_null() || count.is_null() {
        return Status::INVALID_PARAMETER;
    }
    let Some(p) = protocols::record(h, unsafe { &*guid }) else { return Status::NOT_FOUND };
    let list: Vec<_> = p
        .opens
        .iter()
        .map(|o| efi::OpenProtocolInformationEntry { agent_handle: o.agent, controller_handle: o.controller, attributes: o.attributes, open_count: 1 })
        .collect();
    let size = core::mem::size_of_val(list.as_slice());
    let buf = unsafe { super::boot_services::pool_alloc(efi::BOOT_SERVICES_DATA, size) } as *mut efi::OpenProtocolInformationEntry;
    if buf.is_null() {
        return Status::OUT_OF_RESOURCES;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(list.as_ptr(), buf, list.len());
        *out = buf;
        *count = list.len();
    }
    Status::SUCCESS
}

/// Lets go of a protocol that is going away. False if a driver does not want to.
pub fn release(h: Handle, guid: &Guid) -> bool {
    let users: Vec<Handle> = protocols::record(h, guid)
        .map_or(Vec::new(), |p| p.opens.iter().filter(|o| o.attributes & efi::OPEN_PROTOCOL_BY_DRIVER != 0).map(|o| o.agent).collect());
    for agent in users {
        unsafe { disconnect_controller(h, agent, core::ptr::null_mut()) };
    }
    protocols::record(h, guid).is_none_or(|p| p.opens.iter().all(|o| o.attributes & (efi::OPEN_PROTOCOL_BY_DRIVER | efi::OPEN_PROTOCOL_EXCLUSIVE) == 0))
}

/// Drops the records of an image that is leaving.
pub fn forget_agent(agent: Handle) {
    for &r in &st().handles {
        for p in unsafe { &mut (*r).protocols } {
            p.opens.retain(|o| o.agent != agent);
        }
    }
}

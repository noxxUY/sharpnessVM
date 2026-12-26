//! VM lifecycle state shared by devices and vCPU threads: stop and pause.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// ACPI S5 (soft power off).
    PowerOff,
    /// Reset via port 0xCF9 or triple fault handling.
    Reset,
    /// `isa-debug-exit` style exit; the value is the process exit code.
    DebugExit(i32),
    /// The host asked the VM to stop (Ctrl+C, GUI button...).
    HostRequest,
    Error(String),
}

#[derive(Default)]
struct State {
    reason: Option<StopReason>,
    /// The host asked the vCPUs to stop running guest code until [`VmControl::resume`].
    paused: bool,
    /// vCPUs that registered with [`VmControl::vcpu_started`] and have not exited yet.
    vcpus: usize,
    /// vCPUs currently parked in [`VmControl::park_if_paused`].
    parked: usize,
    /// The pause hook was called with `true` (so `resume` owes it a `false`).
    hook_paused: bool,
}

type Hook = Box<dyn Fn() + Send>;

/// First stop request wins; the VMM kicks every vCPU when it is set.
///
/// Pause: [`VmControl::pause`] sets the flag and kicks the vCPUs; each vCPU thread calls
/// [`VmControl::park_if_paused`] between exits and sleeps there until resumed or stopped. Once every
/// vCPU is parked no guest code runs and no vCPU-thread device work (disk I/O included) is in flight.
#[derive(Default)]
pub struct VmControl {
    state: Mutex<State>,
    changed: Condvar,
    attention: AtomicBool,
    on_stop: Mutex<Option<Hook>>,
    on_pause: Mutex<Option<Box<dyn Fn(bool) + Send>>>,
}

impl VmControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called by the VMM once the vCPUs exist, to interrupt them on stop (and on pause).
    pub fn set_on_stop(&self, f: impl Fn() + Send + 'static) {
        *self.on_stop.lock().unwrap() = Some(Box::new(f));
    }

    /// Called with `true` once every vCPU is parked and with `false` just before they run again
    /// (the VMM freezes the guest clock there).
    pub fn set_on_pause(&self, f: impl Fn(bool) + Send + 'static) {
        *self.on_pause.lock().unwrap() = Some(Box::new(f));
    }

    fn kick(&self) {
        if let Some(f) = self.on_stop.lock().unwrap().as_ref() {
            f();
        }
    }

    pub fn request_stop(&self, reason: StopReason) {
        {
            let mut s = self.state.lock().unwrap();
            if s.reason.is_some() {
                return;
            }
            s.reason = Some(reason);
            self.attention.store(s.paused || s.reason.is_some(), Ordering::SeqCst);
        }
        self.changed.notify_all();
        self.kick();
    }

    pub fn stop_reason(&self) -> Option<StopReason> {
        self.state.lock().unwrap().reason.clone()
    }

    pub fn is_stopped(&self) -> bool {
        self.state.lock().unwrap().reason.is_some()
    }

    /// Whether a vCPU must inspect the locked stop/pause state before running.
    pub fn attention(&self) -> bool {
        self.attention.load(Ordering::SeqCst)
    }

    pub fn is_paused(&self) -> bool {
        self.state.lock().unwrap().paused
    }

    /// Asks the vCPUs to stop and waits (up to `timeout`) until all of them are parked.
    /// Returns false if they did not all park in time or the VM stopped meanwhile (it stays
    /// "paused" either way; call [`VmControl::resume`]).
    pub fn pause(&self, timeout: Duration) -> bool {
        {
            let mut s = self.state.lock().unwrap();
            if s.reason.is_some() {
                return false;
            }
            if s.paused && s.parked == s.vcpus {
                return true;
            }
            s.paused = true;
            self.attention.store(s.paused || s.reason.is_some(), Ordering::SeqCst);
        }
        self.kick();
        let deadline = Instant::now() + timeout;
        let mut s = self.state.lock().unwrap();
        loop {
            if s.reason.is_some() {
                return false;
            }
            if s.parked == s.vcpus {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            s = self.changed.wait_timeout(s, left).unwrap().0;
        }
        if !s.hook_paused {
            s.hook_paused = true;
            drop(s);
            if let Some(f) = self.on_pause.lock().unwrap().as_ref() {
                f(true);
            }
        }
        true
    }

    pub fn resume(&self) {
        let hook = {
            let mut s = self.state.lock().unwrap();
            if !s.paused {
                return;
            }
            std::mem::take(&mut s.hook_paused)
        };
        if hook && let Some(f) = self.on_pause.lock().unwrap().as_ref() {
            f(false);
        }
        let mut s = self.state.lock().unwrap();
        s.paused = false;
        self.attention.store(s.paused || s.reason.is_some(), Ordering::SeqCst);
        drop(s);
        self.changed.notify_all();
    }

    /// A vCPU thread starts running (pair with [`VmControl::vcpu_exited`]).
    pub fn vcpu_started(&self) {
        self.state.lock().unwrap().vcpus += 1;
    }

    pub fn vcpu_exited(&self) {
        self.state.lock().unwrap().vcpus -= 1;
        self.changed.notify_all();
    }

    /// Called by a vCPU thread between exits: sleeps while the VM is paused (and not stopped).
    pub fn park_if_paused(&self) {
        let mut s = self.state.lock().unwrap();
        if !s.paused || s.reason.is_some() {
            return;
        }
        s.parked += 1;
        self.changed.notify_all();
        while s.paused && s.reason.is_none() {
            s = self.changed.wait(s).unwrap();
        }
        s.parked -= 1;
    }

    /// For host threads that drive the guest without being vCPUs (timers): sleeps while paused,
    /// at most `max`. Returns true if it waited.
    pub fn wait_while_paused(&self, max: Duration) -> bool {
        let s = self.state.lock().unwrap();
        if !s.paused || s.reason.is_some() {
            return false;
        }
        let _ = self.changed.wait_timeout_while(s, max, |s| s.paused && s.reason.is_none()).unwrap();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    /// Two fake vCPU threads counting "guest work"; pause must stop the counting, resume restart it.
    #[test]
    fn pause_parks_vcpus_and_resume_releases_them() {
        let c = Arc::new(VmControl::new());
        let work = Arc::new(AtomicU64::new(0));
        let clock_frozen = Arc::new(AtomicBool::new(false));
        let cf = clock_frozen.clone();
        c.set_on_pause(move |p| cf.store(p, Ordering::SeqCst));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (c, work) = (c.clone(), work.clone());
                c.vcpu_started();
                std::thread::spawn(move || {
                    while !c.is_stopped() {
                        c.park_if_paused();
                        work.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_micros(100));
                    }
                    c.vcpu_exited();
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        assert!(c.pause(Duration::from_secs(5)));
        assert!(c.is_paused() && clock_frozen.load(Ordering::SeqCst));
        let w = work.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(work.load(Ordering::Relaxed), w, "a vCPU ran while paused");
        assert!(c.pause(Duration::from_secs(1)), "pausing twice is fine");
        c.resume();
        assert!(!c.is_paused() && !clock_frozen.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(30));
        assert!(work.load(Ordering::Relaxed) > w);
        // stopping while paused releases the parked threads
        assert!(c.pause(Duration::from_secs(5)));
        c.request_stop(StopReason::HostRequest);
        for t in threads {
            t.join().unwrap();
        }
        assert!(!c.pause(Duration::from_millis(10)));
    }

    #[test]
    fn pause_times_out_if_a_vcpu_never_parks() {
        let c = VmControl::new();
        c.vcpu_started(); // never calls park_if_paused
        assert!(!c.pause(Duration::from_millis(20)));
        c.resume();
        assert!(!c.is_paused());
    }

    #[test]
    fn attention_loop_survives_repeated_pause_resume_and_stop() {
        let c = Arc::new(VmControl::new());
        let mut threads = Vec::new();
        for _ in 0..4 {
            c.vcpu_started();
            let c = c.clone();
            threads.push(std::thread::spawn(move || loop {
                if c.attention() {
                    if c.is_stopped() {
                        break;
                    }
                    c.park_if_paused();
                    if c.is_stopped() {
                        break;
                    }
                }
                std::thread::yield_now();
            }));
        }
        for _ in 0..200 {
            assert!(c.pause(Duration::from_secs(1)));
            c.resume();
        }
        assert!(c.pause(Duration::from_secs(1)));
        c.request_stop(StopReason::HostRequest);
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(c.is_stopped());
    }
}

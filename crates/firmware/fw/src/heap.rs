//! Global allocator: a fixed 32 MiB heap at 16..48 MiB of guest RAM.
use crate::port::Global;
use core::alloc::{GlobalAlloc, Layout};
use linked_list_allocator::Heap;

pub const HEAP_BASE: u64 = 0x0100_0000;
pub const HEAP_SIZE: u64 = 0x0200_0000;
/// Largest program read whole, to check its signature: it has to fit the heap with room to spare.
pub const MAX_PROGRAM: usize = 24 << 20;

struct FwAlloc(Global<Heap>);
unsafe impl GlobalAlloc for FwAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        self.0.get().allocate_first_fit(l).map(|p| p.as_ptr()).unwrap_or(core::ptr::null_mut())
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { self.0.get().deallocate(core::ptr::NonNull::new_unchecked(p), l) }
    }
}

#[global_allocator]
static ALLOC: FwAlloc = FwAlloc(Global::new(Heap::empty()));

/// # Safety
/// `HEAP_BASE..HEAP_BASE+HEAP_SIZE` must be RAM that nothing else uses.
pub unsafe fn init() {
    unsafe { ALLOC.0.get().init(HEAP_BASE as *mut u8, HEAP_SIZE as usize) }
}

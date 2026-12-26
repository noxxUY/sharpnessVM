# Saving a running VM (feasibility, 2026-12-25)

Question of stage 1 of the [agents plan](plan-agentes.md): can a VM be saved with its RAM and brought back? **Yes**, for the
RAM and the processors. The state of the virtual devices is still to be written (stage 6).

## The test

Tag `archivo/ram-state` (local), not for merging as it is. With the VM on, again and again: pause, write RAM to a file, erase it, delete the
WHP partition, create another, load everything, go on. The device models stay the same objects, so this says nothing about them.

| Guest | Rebuilds | Result |
| --- | --- | --- |
| Alpine, 2 vCPUs | 24 in a row, RAM erased | a 60 MB file keeps its SHA-256, the clock keeps time |
| Windows 11, 4 vCPUs | 160 in a row, RAM left alone | a counter goes on, Notepad opens and takes text, clean shutdown |
| Windows 11, 4 vCPUs | 10, RAM erased | the counter goes on, clean shutdown |

1.7 GiB in use took from 1.5 s to 7 s (the PC was busy with other work); 185 MiB took about 0.4 s. Pages that are all zero are not written.

## What has to be moved, and in which order

1. Freeze the partition's time, block interrupts from the devices, read `ReferenceTime`.
2. Per vCPU: general and system registers together in one call, then MSRs one by one (guest OS ID before the hypercall page; the
   SynIC pages before `SCONTROL`), XSAVE, and the four `WHvVirtualProcessorStateType` blobs (interrupt controller, SynIC messages, SynIC
   events, synthetic timers). Last: `CR8`, pending interruption, interrupt shadow, activity.
3. New partition: suspend its time at once, set `ReferenceTime`, map the same memory, create the vCPUs, load.

## Traps

- **`CR8` is not in the interrupt controller's blob.** Windows keeps its interrupt level there. Without it Windows freezes after a few
  rebuilds; Linux does not notice.
- **A one-shot timer that expires while its vCPU is stopped is lost.** WHP shows it as disabled and expired, and the message it still owes is
  visible nowhere. That vCPU never gets another tick. `rearm_timers` arms it again; at worst the guest gets one tick too many.
- The interrupt controller's blob is Hyper-V's compact layout (ISR at word 5, IRR at word 21), not the APIC page.
- The hypercall MSR belongs to the whole VM and locks itself: vCPUs after the first refuse it. Harmless.
- "Halted" (activity 2) does not come back. The vCPU wakes up for nothing once, which guests tolerate. A vCPU that was not started yet has not been tested.
- WHP reads guest memory in pieces of 16 bytes at most (`WHvReadGpaRange`).

## Still to do in stage 6

- Save and load every device: queues and registers of virtio, AHCI, xHCI, e1000e, i8042, IOAPIC, PIT, RTC, serial, PCI and the screen.
- Wait for requests in flight before saving, instead of the fixed 200 ms of the test.
- Open network connections cannot survive a rewind: decide what the guest sees.
- The state of the 3D card lives in the host's driver. The plan already makes 3D optional in VMs with rewind.
- Only changed pages: WHP can track them (`WHvQueryGpaRangeDirtyBitmap`), which would make frequent save points cheap. Not tried.

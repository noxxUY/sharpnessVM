//! Prints the CPUID leaves that describe the processor topology, as a guest with four vCPUs sees them.
use hv::{Hypervisor, Vm, Native, VmConfig};

fn main() {
    let vm = Native::new().unwrap().create_vm(&VmConfig { cpu_count: 4, enlightenments: true, nested: false }).unwrap();
    for index in [0, 3] {
        let vcpu = vm.create_vcpu(index).unwrap();
        for (leaf, sub) in [(0, 0), (1, 0), (4, 0), (4, 3), (0xB, 0), (0xB, 1), (0x8000_0001, 0), (0x8000_0008, 0), (0x8000_001D, 0), (0x8000_001D, 3), (0x8000_001E, 0), (0x4000_0000, 0), (0x4000_0003, 0), (0x4000_0004, 0), (0x4000_0100, 0), (0x4000_0101, 0)] {
            let [a, b, c, d] = vcpu.cpuid(leaf, sub).unwrap();
            println!("vcpu{index} {leaf:#x}.{sub}: {a:08x} {b:08x} {c:08x} {d:08x}");
        }
    }
}

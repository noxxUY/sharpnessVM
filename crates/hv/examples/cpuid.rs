//! Prints the CPUID leaves that describe the processor topology, as a guest with four vCPUs sees them.
use hv::{Hypervisor, Vm, VmConfig, whp::Whp};

fn main() {
    let vm = Whp::new().unwrap().create_vm(&VmConfig { cpu_count: 4, enlightenments: true, nested: false, mac_cpu: std::env::args().any(|a| a == "mac") }).unwrap();
    for index in [0, 3] {
        let vcpu = vm.create_vcpu(index).unwrap();
        for (leaf, sub) in [(0, 0), (1, 0), (4, 0), (4, 3), (0xB, 0), (0xB, 1), (0x8000_0001, 0), (0x8000_0008, 0), (0x8000_001D, 0), (0x8000_001D, 3), (0x8000_001E, 0)] {
            let [a, b, c, d] = vcpu.cpuid(leaf, sub).unwrap();
            println!("vcpu{index} {leaf:#x}.{sub}: {a:08x} {b:08x} {c:08x} {d:08x}");
        }
    }
}

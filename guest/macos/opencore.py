"""opencore.py <OpenCorePkg folder> <Lilu folder> <VirtualSMC folder> <out.img> [boot arguments]

Makes the disk that starts macOS in SharpnessVM. The folders are the unpacked releases of
github.com/acidanthera/OpenCorePkg, Lilu and VirtualSMC. Nothing here depends on the PC: no kernel patches, no
ACPI tables, no properties of a graphics card.

To look into a problem, use the DEBUG releases and the arguments "-v keepsyms=1 debug=0x100 serial=3".
"""
import pathlib, plistlib, subprocess, sys, tempfile

if len(sys.argv) < 5:
    sys.exit(__doc__)
oc, lilu, smc = map(pathlib.Path, sys.argv[1:4])
out = pathlib.Path(sys.argv[4]).resolve()
args = sys.argv[5] if len(sys.argv) > 5 else ''
firmware = pathlib.Path(__file__).resolve().parents[2] / 'crates/firmware'

c = {k: v for k, v in plistlib.load(open(oc / 'Docs/Sample.plist', 'rb')).items() if not k.startswith('#')}
for part, lists in {'ACPI': ['Add', 'Delete', 'Patch'], 'Booter': ['MmioWhitelist', 'Patch'], 'Kernel': ['Add', 'Block', 'Force', 'Patch'],
                    'Misc': ['BlessOverride', 'Entries', 'Tools'], 'UEFI': ['Drivers', 'ReservedMemory', 'Unload']}.items():
    for name in lists:
        c[part][name] = []
c['DeviceProperties']['Add'] = {}
files = [(oc / 'X64/EFI/BOOT/BOOTx64.efi', 'EFI/BOOT/BOOTX64.EFI'), (oc / 'X64/EFI/OC/OpenCore.efi', 'EFI/OC/OpenCore.efi')]

for name, folder in (('Lilu', lilu), ('VirtualSMC', smc)):
    kext = next(p for p in folder.rglob(name + '.kext') if '.dSYM' not in str(p))
    exe = f'Contents/MacOS/{name}'
    c['Kernel']['Add'].append(dict(Arch='x86_64', BundlePath=kext.name, Comment='', Enabled=True, ExecutablePath=exe, MaxKernel='', MinKernel='', PlistPath='Contents/Info.plist'))
    files += [(kext / f, f'EFI/OC/Kexts/{kext.name}/{f}') for f in ('Contents/Info.plist', exe)]
for name in ('OpenRuntime.efi', 'OpenPartitionDxe.efi', 'OpenHfsPlus.efi'):
    c['UEFI']['Drivers'].append(dict(Arguments='', Comment='', Enabled=True, HideVerbose=False, LoadEarly=False, Path=name))
    files.append((oc / 'X64/EFI/OC/Drivers' / name, 'EFI/OC/Drivers/' + name))

c['Kernel']['Quirks'].update(PanicNoKextDump=True, PowerTimeoutKernelPanic=True)
c['Misc']['Boot'].update(HideAuxiliary=not args, Timeout=3, PickerMode='Builtin')
c['Misc']['Debug'].update(Target=9 if args else 0, DisplayLevel=0x80400042, AppleDebug=bool(args), ApplePanic=bool(args), DisableWatchDog=True)
c['Misc']['Security'].update(ScanPolicy=0, Vault='Optional', SecureBootModel='Disabled', DmgLoading='Any', AllowSetDefault=True)
c['Misc']['Serial']['Init'] = bool(args)
c['PlatformInfo']['Generic']['SystemProductName'] = 'iMac19,1'
c['NVRAM']['Add']['7C436110-AB2A-4BBB-A880-FE41995C9F82'].update({'boot-args': args, 'csr-active-config': bytes(4), 'prev-lang:kbd': b'en-US:0'})
c['UEFI']['APFS'].update(MinDate=-1, MinVersion=-1)
c['UEFI']['Input']['TimerResolution'] = 0  # there is no architectural timer to speed up
c['UEFI']['Quirks']['RequestBootVarRouting'] = True  # the firmware keeps the routed variables, not Boot####

with tempfile.TemporaryDirectory() as tmp:
    config, hidden = pathlib.Path(tmp, 'config.plist'), pathlib.Path(tmp, 'hidden')
    plistlib.dump(c, open(config, 'wb'))
    hidden.write_text('Disabled')  # OpenCore does not list itself
    check = oc / 'Utilities/ocvalidate/ocvalidate.exe'
    if check.exists():
        subprocess.run([check, config], check=True)
    files += [(config, 'EFI/OC/config.plist'), (hidden, 'EFI/BOOT/.contentVisibility')]
    subprocess.run(['cargo', 'xtask', 'mkdisk', out, '64', *(f'{src.resolve()}={dst}' for src, dst in files)], cwd=firmware, check=True)

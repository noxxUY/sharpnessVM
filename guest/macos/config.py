"""config.py <OpenCorePkg folder> <out.plist> [boot arguments]

Makes crates/disk/src/macos/config.plist, the configuration of OpenCore for every macOS VM, from the sample of the
release that `disk::macos` downloads. Nothing in it depends on the PC: no kernel patches, no ACPI tables, no properties
of a graphics card.

To look into a problem, make one with the DEBUG release and the arguments "-v keepsyms=1 debug=0x100 serial=3", and put
it with the DEBUG files on the VM's OpenCore disk.
"""
import pathlib, plistlib, subprocess, sys

if len(sys.argv) < 3:
    sys.exit(__doc__)
oc, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
args = sys.argv[3] if len(sys.argv) > 3 else ''

c = {k: v for k, v in plistlib.load(open(oc / 'Docs/Sample.plist', 'rb')).items() if not k.startswith('#')}
for part, lists in {'ACPI': ['Add', 'Delete', 'Patch'], 'Booter': ['MmioWhitelist', 'Patch'], 'Kernel': ['Add', 'Block', 'Force', 'Patch'],
                    'Misc': ['BlessOverride', 'Entries', 'Tools'], 'UEFI': ['Drivers', 'ReservedMemory', 'Unload']}.items():
    for name in lists:
        c[part][name] = []
c['DeviceProperties']['Add'] = {}
for name in ('Lilu', 'VirtualSMC'):
    c['Kernel']['Add'].append(dict(Arch='x86_64', BundlePath=name + '.kext', Comment='', Enabled=True, ExecutablePath='Contents/MacOS/' + name, MaxKernel='', MinKernel='', PlistPath='Contents/Info.plist'))
for name in ('OpenRuntime.efi', 'OpenPartitionDxe.efi', 'OpenHfsPlus.efi'):
    c['UEFI']['Drivers'].append(dict(Arguments='', Comment='', Enabled=True, HideVerbose=False, LoadEarly=False, Path=name))

c['Kernel']['Quirks'].update(PanicNoKextDump=True, PowerTimeoutKernelPanic=True)
c['Misc']['Boot'].update(HideAuxiliary=not args, Timeout=3, PickerMode='Builtin')
c['Misc']['Debug'].update(Target=9 if args else 0, DisplayLevel=0x80400042, AppleDebug=bool(args), ApplePanic=bool(args), DisableWatchDog=True)
c['Misc']['Security'].update(ScanPolicy=0, Vault='Optional', SecureBootModel='Disabled', DmgLoading='Any', AllowSetDefault=True)
c['Misc']['Serial']['Init'] = bool(args)
# The UUID and the ROM are places for the values `disk::macos` gives each VM.
c['PlatformInfo']['Generic'].update(SystemProductName='iMac19,1', SystemUUID='00000000-0000-0000-0000-000000000000', ROM=bytes.fromhex('112233445566'))
# vsmcgen=1: VirtualSMC registers its device when it starts. Without it, it waits to be told that AppleSMC was loaded, which
# sometimes never happens; then the drivers never finish starting and the screen stays black.
c['NVRAM']['Add']['7C436110-AB2A-4BBB-A880-FE41995C9F82'].update({'boot-args': f'vsmcgen=1 {args}'.strip(), 'csr-active-config': bytes(4), 'prev-lang:kbd': b'en-US:0'})
c['UEFI']['APFS'].update(MinDate=-1, MinVersion=-1)
c['UEFI']['Input']['TimerResolution'] = 0  # there is no architectural timer to speed up
c['UEFI']['Quirks']['RequestBootVarRouting'] = True  # the firmware keeps the routed variables, not Boot####

with open(out, 'wb') as f:
    plistlib.dump(c, f)
check = oc / 'Utilities/ocvalidate/ocvalidate.exe'
if check.exists():
    subprocess.run([check, out], check=True)

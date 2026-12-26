"""undmg.py <in.dmg> <out.img>: turns an Apple disk image (UDIF), such as BaseSystem.dmg, into a raw sparse disk."""
import bz2, ctypes, lzma, msvcrt, plistlib, struct, sys, zlib
from ctypes import wintypes

FSCTL_SET_SPARSE = 0x900C4
UNPACK = {1: bytes, 0x80000005: zlib.decompress, 0x80000006: bz2.decompress, 0x80000008: lzma.decompress}

if len(sys.argv) != 3:
    sys.exit(__doc__)
src = open(sys.argv[1], 'rb')
src.seek(-512, 2)
tail = src.read(512)
if tail[:4] != b'koly':
    sys.exit('not an Apple disk image')
data_at = struct.unpack('>Q', tail[24:32])[0]
xml_at, xml_len = struct.unpack('>QQ', tail[216:232])
sectors = struct.unpack('>Q', tail[492:500])[0]
src.seek(xml_at)
parts = plistlib.loads(src.read(xml_len))['resource-fork']['blkx']

out, done = open(sys.argv[2], 'wb'), wintypes.DWORD()
ctypes.windll.kernel32.DeviceIoControl(wintypes.HANDLE(msvcrt.get_osfhandle(out.fileno())), FSCTL_SET_SPARSE, None, 0, None, 0, ctypes.byref(done), None)
out.truncate(sectors * 512)
bad = 0
for part in parts:
    d = part['Data']
    first, _, base = struct.unpack('>QQQ', d[8:32])
    kind, _, want = struct.unpack('>III', d[64:76])
    crc = 0
    for i in range(struct.unpack('>I', d[200:204])[0]):
        how, _, start, count, at, length = struct.unpack('>IIQQQQ', d[204 + 40 * i:244 + 40 * i])
        if how in (0xFFFFFFFF, 0x7FFFFFFE):  # end, comment
            continue
        data = bytes(count * 512)
        if how not in (0, 2):  # zeros
            if how not in UNPACK:
                sys.exit(f'unknown compression {how:#x}')
            src.seek(data_at + base + at)
            data = UNPACK[how](src.read(length)).ljust(count * 512, b'\0')
            if any(data):
                out.seek((first + start) * 512)
                out.write(data)
        if how != 2:  # the checksum leaves these out
            crc = zlib.crc32(data, crc)
    if kind == 2 and crc != want:
        bad += 1
        print('wrong checksum:', part['Name'])
sys.exit(f'{bad} damaged parts' if bad else None)

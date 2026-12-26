#!/bin/bash
# Builds vms/alpine-gpu.img: a graphical Alpine Linux for testing virtio-gpu/virgl. Run as root in WSL (Ubuntu 24.04):
#   wsl -d Ubuntu-24.04 -u root -- bash /mnt/c/.../guest/gpu/build.sh [output.img]
# Everything heavy happens in $WORK, on WSL's own filesystem. Downloads and the glmark2 build are cached there.
set -euo pipefail

ALPINE_BRANCH=v3.25
ALPINE_VERSION=3.25.1
MINIROOTFS_SHA256=b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53
GLMARK2_VERSION=2023.01     # tag commit 42e3d8fe3aa88743ef90348138f643f7b04a9237
GLMARK2_SHA256=8fece3fc323b643644a525be163dc4931a4189971eda1de8ad4c1712c5db3d67
IMG_MIB=6144
ESP_MIB=256
ROOT_UUID=5a4b9f0e-6770-4755-8d00-000000003d01
ESP_ID=3D013D01
MIRROR=https://dl-cdn.alpinelinux.org/alpine

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
OUT=${1:-$HERE/../../vms/alpine-gpu.img}
OUT=$(realpath -m "$OUT")
WORK=${WORK:-/var/tmp/sharpnessvm-gpu}
DL=$WORK/downloads
ROOT=$WORK/root
BUILD=$WORK/glmark2-chroot

say() { printf '\n== %s\n' "$*"; }
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 1; }

need=()
for p in mkfs.vfat:dosfstools mcopy:mtools sgdisk:gdisk mkfs.ext4:e2fsprogs curl:curl; do
    command -v "${p%%:*}" >/dev/null || need+=("${p##*:}")
done
if [ ${#need[@]} -gt 0 ]; then apt-get update -q; DEBIAN_FRONTEND=noninteractive apt-get install -yq "${need[@]}"; fi

umount_chroot() {
    local d
    for d in var/cache/apk-host dev proc; do
        if mountpoint -q "$1/$d"; then umount "$1/$d" || umount -l "$1/$d"; fi
    done
}
cleanup() { umount_chroot "$ROOT"; umount_chroot "$BUILD"; }
trap cleanup EXIT
cleanup
mkdir -p "$DL" "$WORK/apk-cache"

fetch() { # url sha256 file
    if ! echo "$2  $3" | sha256sum -c --status 2>/dev/null; then
        curl -fL --retry 3 -o "$3" "$1"
        echo "$2  $3" | sha256sum -c
    fi
}

# A fresh Alpine root in $1: checked minirootfs, official repositories, signature checking left on.
new_root() {
    umount_chroot "$1"
    if mount | grep -q " $1/"; then echo "$1 still has mounts" >&2; exit 1; fi
    rm -rf --one-file-system "$1"
    mkdir -p "$1"
    tar xzf "$DL/minirootfs.tar.gz" -C "$1"
    printf '%s\n' "$MIRROR/$ALPINE_BRANCH/main" "$MIRROR/$ALPINE_BRANCH/community" > "$1/etc/apk/repositories"
    cp -L /etc/resolv.conf "$1/etc/resolv.conf"
    mkdir -p "$1/var/cache/apk-host"
    mount -t proc proc "$1/proc"
    mount --bind /dev "$1/dev"
    mount --bind "$WORK/apk-cache" "$1/var/cache/apk-host"
}
in_root() { local r=$1; shift; env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LANG=C.UTF-8 chroot "$r" "$@"; }
apk_in() { local r=$1; shift; in_root "$r" apk --cache-dir /var/cache/apk-host --cache-packages "$@"; }

say "downloads"
fetch "$MIRROR/$ALPINE_BRANCH/releases/x86_64/alpine-minirootfs-$ALPINE_VERSION-x86_64.tar.gz" "$MINIROOTFS_SHA256" "$DL/minirootfs.tar.gz"
fetch "https://github.com/glmark2/glmark2/archive/refs/tags/$GLMARK2_VERSION.tar.gz" "$GLMARK2_SHA256" "$DL/glmark2.tar.gz"

GLMARK2_OUT=$WORK/glmark2-$GLMARK2_VERSION-$ALPINE_VERSION.tar
if [ ! -f "$GLMARK2_OUT" ]; then
    say "glmark2 $GLMARK2_VERSION"
    new_root "$BUILD"
    apk_in "$BUILD" upgrade -U
    apk_in "$BUILD" add build-base meson pkgconf libjpeg-turbo-dev libpng-dev eudev-dev wayland-dev wayland-protocols \
        libx11-dev libxcb-dev libdrm-dev mesa-dev
    mkdir "$BUILD/src"
    tar xzf "$DL/glmark2.tar.gz" -C "$BUILD/src" --strip-components=1
    in_root "$BUILD" sh -ec 'cd /src
        meson setup build --prefix=/usr/local --buildtype=release \
            -Dflavors=drm-gl,drm-glesv2,gbm-gl,gbm-glesv2,wayland-gl,wayland-glesv2,x11-gl,x11-glesv2
        # upstream does not declare that main.cpp needs this generated header, so a parallel build can lose the race
        ninja -C build src/xdg-shell-client-protocol.h
        ninja -C build
        DESTDIR=/dest meson install -C build --strip'
    tar cf "$GLMARK2_OUT.tmp" --owner=0 --group=0 -C "$BUILD/dest" .
    mv "$GLMARK2_OUT.tmp" "$GLMARK2_OUT"
    umount_chroot "$BUILD"
fi

say "root filesystem"
new_root "$ROOT"
mkdir -p "$ROOT/etc/mkinitfs"
cp "$HERE/rootfs/etc/mkinitfs/mkinitfs.conf" "$ROOT/etc/mkinitfs/"
apk_in "$ROOT" upgrade -U
apk_in "$ROOT" add $(sed 's/#.*//' "$HERE/packages.txt")

in_root "$ROOT" sh -ec '
    adduser -D -s /bin/sh -g "Sharp" -u 1000 sharp
    for g in wheel video audio input seat render; do
        getent group $g >/dev/null || addgroup -S $g
        addgroup sharp $g
    done
    printf "sharp:sharp\nroot:root\n" | chpasswd'

# The checkout may be on a Windows drive, where every file looks executable: set the modes here.
tar cf - --owner=0 --group=0 --mode='u=rwX,go=rX' -C "$HERE/rootfs" . | tar xf - -C "$ROOT" --no-same-permissions
find "$HERE/rootfs" -type f -printf '%P\n' | while read -r f; do
    case $f in
        usr/local/bin/*|etc/init.d/*) chmod 755 "$ROOT/$f" ;;
        *) chmod 644 "$ROOT/$f" ;;
    esac
done
chmod 600 "$ROOT/etc/doas.conf"
tar xf "$GLMARK2_OUT" -C "$ROOT" --no-overwrite-dir
chown -R 1000:1000 "$ROOT/home/sharp"
in_root "$ROOT" sh -ec '
    for s in devfs dmesg udev udev-trigger udev-settle; do rc-update -q add $s sysinit; done
    for s in modules sysctl hostname bootmisc hwclock syslog networking seedrng; do rc-update -q add $s boot; done
    for s in acpid dbus seatd sharp-runtime; do rc-update -q add $s default; done
    for s in mount-ro killprocs savecache; do rc-update -q add $s shutdown; done
    fc-cache -s'

say "initramfs and boot files"
KVER=$(ls "$ROOT/lib/modules")
[ "$(wc -w <<<"$KVER")" = 1 ] || { echo "expected one kernel, found: $KVER" >&2; exit 1; }
in_root "$ROOT" mkinitfs -o /boot/initramfs-virt "$KVER"
mkdir -p "$ROOT/boot/sharpnessvm"
sed "s/@ROOT_UUID@/$ROOT_UUID/" "$HERE/boot.toml" > "$ROOT/boot/sharpnessvm/boot.toml"
cat > "$ROOT/etc/fstab" <<EOF
UUID=$ROOT_UUID / ext4 rw,relatime 0 1
UUID=${ESP_ID:0:4}-${ESP_ID:4} /boot vfat rw,noatime,umask=0077 0 2
tmpfs /tmp tmpfs rw,nosuid,nodev 0 0
EOF
in_root "$ROOT" apk list -I | sort > "$WORK/installed-packages.txt"
umount_chroot "$ROOT"
rmdir "$ROOT/var/cache/apk-host"
: > "$ROOT/etc/resolv.conf"

say "image"
IMG=$WORK/alpine-gpu.img
rm -f "$IMG" "$WORK/esp.img" "$WORK/rootfs.img"
rm -rf "$WORK/esp"
mv "$ROOT/boot" "$WORK/esp"
mkdir -m 755 "$ROOT/boot"
find "$WORK/esp" -type l -delete

truncate -s "${ESP_MIB}M" "$WORK/esp.img"
mkfs.vfat -F 32 -i "$ESP_ID" -n SHARPBOOT "$WORK/esp.img" >/dev/null
mcopy -s -i "$WORK/esp.img" "$WORK/esp"/* ::/
ROOT_MIB=$((IMG_MIB - ESP_MIB - 2))
truncate -s "${ROOT_MIB}M" "$WORK/rootfs.img"
mkfs.ext4 -q -F -U "$ROOT_UUID" -L alpine-gpu -E lazy_itable_init=0,lazy_journal_init=0 -d "$ROOT" "$WORK/rootfs.img"
e2fsck -fn "$WORK/rootfs.img"

truncate -s "${IMG_MIB}M" "$IMG"
sgdisk -n "1:1M:+${ESP_MIB}M" -t 1:ef00 -c 1:EFI -n "2:$((ESP_MIB + 1))M:+${ROOT_MIB}M" -t 2:8304 -c 2:alpine-gpu "$IMG"
dd if="$WORK/esp.img" of="$IMG" bs=1M seek=1 conv=notrunc,sparse status=none
dd if="$WORK/rootfs.img" of="$IMG" bs=1M seek=$((ESP_MIB + 1)) conv=notrunc,sparse status=none
sgdisk -v -i 1 -i 2 "$IMG"
rm -f "$WORK/esp.img" "$WORK/rootfs.img"

say "copy to $OUT"
mkdir -p "$(dirname "$OUT")"
TMP=$OUT.new
rm -f "$TMP"
: > "$TMP"
# NTFS only keeps holes in files marked as sparse
FSUTIL=/mnt/c/Windows/System32/fsutil.exe
case $(realpath "$TMP") in
    /mnt/?/*) [ -x "$FSUTIL" ] && "$FSUTIL" sparse setflag "$(wslpath -w "$TMP")" || echo "note: the image will not be sparse" ;;
esac
truncate -s "${IMG_MIB}M" "$TMP"
dd if="$IMG" of="$TMP" bs=1M conv=notrunc,sparse status=none
dd if="$TMP" bs=4M status=none | cmp - "$IMG"   # large reads: cmp alone is very slow on /mnt/c
mv -f "$TMP" "$OUT"
rm -f "$IMG"
say "done: $OUT ($(du -h "$OUT" | cut -f1) used); package list: $WORK/installed-packages.txt"

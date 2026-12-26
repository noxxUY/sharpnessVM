#!/bin/sh
# Builds SharpnessVM and installs it for the current user, under ~/.local. `--remove` takes it away; the machines stay.
set -e
cd "$(dirname "$0")/../.."
app="$HOME/.local/lib/sharpnessvm"
bin="$HOME/.local/bin/sharpnessvm-gui"
share="$HOME/.local/share"

if [ "$1" = "--remove" ]; then
    rm -f "$bin" "$share/applications/sharpnessvm.desktop" "$share/icons/hicolor/256x256/apps/sharpnessvm.png"
    for f in sharpnessvm-gui sharpnessvm-engine sharpnessvm-mcp sharpnessvm-fw.bin; do rm -f "$app/$f"; done
    rmdir "$app" 2>/dev/null || true
    echo "Removed. Your machines are still in their folder."
    exit 0
fi

# RUSTFLAGS would replace the ones the firmware needs.
(cd crates/firmware && env -u RUSTFLAGS cargo xtask)
cargo build --release -p gui -p engine -p mcp

mkdir -p "$app" "$(dirname "$bin")" "$share/applications" "$share/icons/hicolor/256x256/apps"
for f in target/release/sharpnessvm-gui target/release/sharpnessvm-engine target/release/sharpnessvm-mcp crates/firmware/target/sharpnessvm-fw.bin; do
    # A machine that is on keeps the file it was started from.
    cp "$f" "$app/$(basename "$f").new"
    mv "$app/$(basename "$f").new" "$app/$(basename "$f")"
done
ln -sf "$app/sharpnessvm-gui" "$bin"
sed "s|^Exec=.*|Exec=\"$app/sharpnessvm-gui\"|" packaging/linux/sharpnessvm.desktop > "$share/applications/sharpnessvm.desktop"
cp docs/brand/png/icon-256.png "$share/icons/hicolor/256x256/apps/sharpnessvm.png"

echo "Installed. Look for SharpnessVM among your applications."
if [ ! -r /dev/kvm ] || [ ! -w /dev/kvm ]; then
    echo "Your user cannot use KVM yet. Turn on virtualization in the BIOS of the PC, run"
    echo "    sudo usermod -aG kvm $(id -un)"
    echo "and log in again."
fi

#!/bin/sh
# Fetches the pinned UTM sources used by loopback/ and build-driver.ps1, and checks the commit of each one.
#   fetch.sh <new directory>
# About 28 MB on disk. Only git runs; nothing from the repositories is executed.
set -eu
[ $# -eq 1 ] || { echo "usage: fetch.sh <new directory>" >&2; exit 2; }
[ ! -e "$1" ] || { echo "$1 already exists" >&2; exit 1; }
# Git Bash would rewrite the /patterns as Windows paths.
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
mkdir -p "$1"
cd "$1"

# name, commit, sparse patterns
get() {
    name=$1 commit=$2
    shift 2
    git init -q "$name"
    git -C "$name" remote add origin "https://github.com/utmapp/$name"
    git -C "$name" sparse-checkout set --no-cone "$@"
    git -C "$name" -c core.symlinks=false fetch -q --depth 1 --filter=blob:none origin "$commit"
    git -C "$name" -c core.symlinks=false -c advice.detachedHead=false checkout -q "$commit"
    [ "$(git -C "$name" rev-parse HEAD)" = "$commit" ]
    echo "$name $commit"
}

get viogpu-wddm d25bb08c4a9cfb034f4db9ea9e2982a8be02e86b '/*' &
get virglrenderer dd0652b13e589c4c124ea79123a3adcd85173f4f /src/neptune/ /COPYING &
get mesa 68b837cda82b83e4778f60dc40b471b0545ea9c3 /src/virtio/neptune/ /docs/license.rst &
wait
for f in viogpu-wddm/build.bat virglrenderer/src/neptune/neptune-protocol/npt_protocol_host.h mesa/src/virtio/neptune; do
    [ -e "$f" ] || { echo "missing: $f" >&2; exit 1; }
done

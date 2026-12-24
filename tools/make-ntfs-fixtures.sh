#!/usr/bin/env bash
# Makes the NTFS fixtures F1 to F6 of reqs/disk-layout.md with ntfs-3g, in a throwaway container.
# Needs Docker and network. The container sees one temporary directory, not the repository.
set -euo pipefail

readonly MAX_KIB=5120
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
target=$here/../crates/imgtool-engine/tests/data/ntfs
container=imgtool-ntfs-fixtures-$$
output=$(mktemp -d)

cleanup() {
    docker rm --force "$container" >/dev/null 2>&1 || true
    rm -rf "$output"
}
trap cleanup EXIT

# Mounting with FUSE needs the device and the capability.
docker run --rm --name "$container" \
    --device /dev/fuse --cap-add SYS_ADMIN \
    --volume "$output:/out" \
    debian:bookworm timeout 900 bash -c "$(<"$here/ntfs-fixtures-in-container.sh")"

size=$(du -sk "$output" | cut -f 1)
echo "total: $size KiB"
if ((size > MAX_KIB)); then
    echo "error: the fixtures take more than $MAX_KIB KiB" >&2
    exit 1
fi

# Bitmaps and records belong to one run, so all files are replaced together.
rm -rf "$target"
mkdir -p "$target"
cp "$output"/* "$target"

#!/usr/bin/env bash
# Makes the fixtures F1 to F6 in /out. Run by make-ntfs-fixtures.sh inside its container.
set -euo pipefail

readonly MOUNT=/mnt/ntfs WORK=/work

fail() {
    echo "error: $*" >&2
    exit 1
}

mount_volume() { # options...
    local tries=0
    ntfs-3g -o no_detach "$@" "$image" "$MOUNT" >"$WORK/mount.log" 2>&1 &
    ntfs_pid=$!
    until mountpoint -q "$MOUNT"; do
        if ! kill -0 "$ntfs_pid" 2>/dev/null || ((++tries > 100)); then
            cat "$WORK/mount.log" >&2
            fail "$name: ntfs-3g did not mount the volume"
        fi
        sleep 0.1
    done
}

# ntfs-3g still writes after umount has returned; the image is complete once it has exited.
unmount_volume() {
    umount "$MOUNT"
    wait "$ntfs_pid"
}

# Every sector names its file and position, so that a misplaced cluster is noticed.
sectors() { # label, first sector, count
    perl -e 'my ($l, $f, $n) = @ARGV; print pack("A512", "$l $_ ") for $f .. $f + $n - 1' "$@"
}

# Files from resident to several clusters, some of them deleted again.
ordinary_files() {
    local i
    mkdir "$MOUNT/dir"
    for i in $(seq 1 60); do
        sectors "file-$i" 0 $((i * i / 8 + 1)) >"$MOUNT/dir/file-$i"
    done
    echo resident >"$MOUNT/resident"
    for i in $(seq 3 7 60); do
        rm "$MOUNT/dir/file-$i"
    done
}

# Three files grow in turn, one cluster each; deleting one leaves holes between the others.
interleaved_files() {
    local i file
    for i in $(seq 0 499); do
        for file in a b c; do
            sectors "$file" $((i * 8)) 8 >>"$MOUNT/$file"
        done
    done
    rm "$MOUNT/c"
}

# Leaves 2 % of the volume free.
filling_file() {
    local total free block
    read -r total free block < <(stat -f -c '%b %f %S' "$MOUNT")
    sectors big 0 $(((free - total / 50) * block / 512)) >"$MOUNT/big"
}

compressed_files() {
    mkdir "$MOUNT/packed"
    # FILE_ATTRIBUTE_COMPRESSED; new files inherit it from the directory.
    setfattr -h -n system.ntfs_attrib_be -v 0x00000800 "$MOUNT/packed"
    sectors packed 0 8192 >"$MOUNT/packed/text"
    head -c 300000 /dev/zero >"$MOUNT/packed/zero"
    sectors plain 0 1024 >"$MOUNT/plain"
}

info_field() { # label; reads the output of ntfsinfo
    sed -n "s/^[[:space:]]*$1:[[:space:]]*//p" | head -n 1
}

# The unnamed data attribute as ntfsinfo prints it.
data_attribute() { # path in the volume
    ntfsinfo --verbose --file "$1" "$image" | sed -n '/^Dumping attribute \$DATA/,$p'
}

show_fragments() {
    local runs
    runs=$(data_attribute a | grep -c '^[[:space:]]*0x[0-9a-f]*[[:space:]]*0x[0-9a-f]*[[:space:]]*0x')
    echo "  file 'a' has $runs fragments"
    ((runs >= 100)) || fail "$name: not fragmented"
}

show_fill_level() {
    perl -e 'local $/; open my $f, "<:raw", $ARGV[0] or die;
        my $bits = substr(unpack("b*", <$f>), 0, $ARGV[1]);
        my $percent = 100 * ($bits =~ tr/1//) / $ARGV[1];
        printf "  %.1f %% of the clusters are used\n", $percent;
        exit($percent < 95)' "/out/$name.bitmap" "$clusters" || fail "$name: not full"
}

show_compression() {
    local flags sizes
    flags=$(data_attribute packed/text | info_field 'Attribute flags')
    sizes=$(data_attribute packed/text | grep -E 'Data size|Compressed size' | tr -s '\t\n' ' ')
    echo "  file 'packed/text' has attribute flags $flags,$sizes"
    [[ $flags == 0x0001* ]] || fail "$name: not compressed"
}

show_nothing() { :; }

# Checks the volume and writes its image, `$Bitmap` and record.
export_volume() { # cluster size, serial number
    local info
    ntfsclone --save-image --output - "$image" 2>"$WORK/clone.log" >/dev/null || {
        cat "$WORK/clone.log" >&2
        fail "$name: ntfsclone found \$Bitmap and the clusters of the files to disagree"
    }
    info=$(ntfsinfo --mft "$image")
    clusters=$(info_field 'Volume Size in Clusters' <<<"$info")
    [[ $(info_field 'Cluster Size' <<<"$info") == "$1" ]] || fail "$name: wrong cluster size"
    [[ $(blkid --probe --output value --match-tag UUID "$image") == "$2" ]] ||
        fail "$name: wrong serial number"
    ntfscat --inode 6 "$image" >"/out/$name.bitmap"
    printf 'cluster_size=%s\ncluster_count=%s\nserial_number=%s\n' "$1" "$clusters" "$2" \
        >"/out/$name.txt"
    zstd --quiet -19 "$image" -o "/out/$name.img.zst"
}

make_fixture() { # name, MiB, cluster size, serial number, populate, show, mount options...
    local mib=$2 cluster_size=$3 serial=$4 populate=$5 show=$6
    name=$1
    image=$WORK/$name.img
    shift 6
    truncate -s "${mib}M" "$image"
    mkntfs --quiet --fast --force --sector-size 512 --cluster-size "$cluster_size" "$image" \
        2>"$WORK/mkntfs.log" || fail "$name: $(<"$WORK/mkntfs.log")"
    ntfslabel --new-serial="$serial" "$image" >/dev/null
    mount_volume "$@"
    "$populate"
    unmount_volume
    export_volume "$cluster_size" "$serial"
    echo "$name: $clusters clusters of $cluster_size bytes, serial number $serial"
    "$show"
}

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -qq --no-install-recommends ntfs-3g attr zstd >"/var/log/install.log" 2>&1 ||
    fail "$(</var/log/install.log)"
dpkg-query --show ntfs-3g
mkdir -p "$MOUNT" "$WORK"

make_fixture f1-clusters-512 8 512 F1E1D2C3B4A59681 ordinary_files show_nothing
make_fixture f2-clusters-4k 32 4096 F2E1D2C3B4A59682 ordinary_files show_nothing
make_fixture f3-clusters-64k 128 65536 F3E1D2C3B4A59683 ordinary_files show_nothing
make_fixture f4-fragmented 32 4096 F4E1D2C3B4A59684 interleaved_files show_fragments
make_fixture f5-full 32 4096 F5E1D2C3B4A59685 filling_file show_fill_level
make_fixture f6-compressed 32 4096 F6E1D2C3B4A59686 compressed_files show_compression -o compression

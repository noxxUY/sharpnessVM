#!/bin/sh
set -eu

BENCH_DIR=${BENCH_DIR:-/mnt/bench}
FIO_SIZE=${FIO_SIZE:-1G}
CPU_TIME=${CPU_TIME:-60}
CPU_THREADS=${CPU_THREADS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)}
TEST_FILE="$BENCH_DIR/sharpnessvm-fio.bin"

command -v fio >/dev/null 2>&1 || { echo "fio is required (apk add fio)" >&2; exit 1; }
command -v sysbench >/dev/null 2>&1 || { echo "sysbench is required (apk add sysbench)" >&2; exit 1; }
[ -d "$BENCH_DIR" ] || { echo "BENCH_DIR does not exist: $BENCH_DIR" >&2; exit 1; }
[ "$(df -P "$BENCH_DIR" | awk 'NR == 2 { print $6 }')" != "/" ] || {
    echo "BENCH_DIR must be a dedicated mounted data filesystem, not root" >&2
    exit 1
}

echo "settings: dir=$BENCH_DIR size=$FIO_SIZE cpu_time=$CPU_TIME cpu_threads=$CPU_THREADS"
echo "cpu: single-thread"
sysbench cpu --cpu-max-prime=20000 --threads=1 --time="$CPU_TIME" run
echo "cpu: all guest vCPUs"
sysbench cpu --cpu-max-prime=20000 --threads="$CPU_THREADS" --time="$CPU_TIME" run

echo "disk: sequential write"
fio --name=seqwrite --filename="$TEST_FILE" --size="$FIO_SIZE" --rw=write --bs=1M --direct=1 --ioengine=libaio --iodepth=16 --group_reporting
echo "disk: sequential read"
fio --name=seqread --filename="$TEST_FILE" --size="$FIO_SIZE" --rw=read --bs=1M --direct=1 --ioengine=libaio --iodepth=16 --group_reporting
echo "disk: random write"
fio --name=randwrite --filename="$TEST_FILE" --size="$FIO_SIZE" --rw=randwrite --bs=4k --direct=1 --ioengine=libaio --iodepth=16 --group_reporting
echo "disk: random read"
fio --name=randread --filename="$TEST_FILE" --size="$FIO_SIZE" --rw=randread --bs=4k --direct=1 --ioengine=libaio --iodepth=16 --group_reporting
rm -f "$TEST_FILE"

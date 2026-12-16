#!/bin/sh
set -eu

echo "date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "kernel=$(uname -a)"
echo "cpu_count=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo unknown)"
echo "memory_kib=$(awk '/MemTotal/ { print $2 }' /proc/meminfo 2>/dev/null || echo unknown)"
echo "fio_version=$(fio --version 2>/dev/null || echo missing)"
echo "sysbench_version=$(sysbench --version 2>/dev/null || echo missing)"

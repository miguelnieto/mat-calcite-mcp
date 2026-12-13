#!/usr/bin/env bash
# Indexes a dump with the Java --parse (whose files are MAT's, byte for byte) and with --parse --rust (hprof-indexer
# and the master index written by Java), each in a directory of its own under WORK, and compares the files, with the
# time each took, end to end.
#
#   bench/compare.sh path/to/mat-calcite-mcp.jar path/to/dump.hprof WORK [java options...]
set -euo pipefail
jar=$1 dump=$2 work=$3
shift 3
here=$(cd "$(dirname "$0")/.." && pwd)
indexer=$here/target/release/hprof-indexer
name=$(basename "$dump")
stem=${name%.*}
rm -rf "$work/java" "$work/rust"
mkdir -p "$work/java" "$work/rust"
# hard links where possible: the dump is only read
ln "$dump" "$work/java/$name" 2>/dev/null || cp "$dump" "$work/java/$name"
ln "$dump" "$work/rust/$name" 2>/dev/null || cp "$dump" "$work/rust/$name"

TIMEFORMAT="java --parse: %R s wall"; time java "$@" -jar "$jar" --parse "$work/java/$name" > "$work/java.log" 2>&1 \
  || { tail -20 "$work/java.log"; exit 1; }
tail -1 "$work/java.log"
TIMEFORMAT="java --parse --rust: %R s wall"
time java "$@" -jar "$jar" --parse --rust "$indexer" "$work/rust/$name" > "$work/rust.log" 2>&1 \
  || { tail -20 "$work/rust.log"; exit 1; }
tail -1 "$work/rust.log"
status=0
for f in idx.index o2c.index a2s.index o2hprof.index outbound.index inbound.index domIn.index domOut.index o2ret.index threads i2sv2.index; do
  a=$work/java/$stem.$f b=$work/rust/$stem.$f
  if [ ! -e "$a" ] && [ ! -e "$b" ]; then
    echo "none  $f"
  elif cmp -s "$a" "$b"; then
    echo "same  $f"
  else
    echo "DIFF  $f"
    status=1
  fi
done
exit $status

#!/usr/bin/env bash
# Indexes a dump with --parse --rust in WORK/check and compares the files with those of an earlier run of
# bench/compare.sh in WORK/java (the Java --parse's), printing the Rust indexer's report.
#
#   bench/check.sh path/to/mat-calcite-mcp.jar path/to/dump.hprof WORK
set -euo pipefail
jar=$1 dump=$2 work=$3
here=$(cd "$(dirname "$0")/.." && pwd)
name=$(basename "$dump")
stem=${name%.*}
rm -rf "$work/check"
mkdir -p "$work/check"
ln "$dump" "$work/check/$name" 2>/dev/null || cp "$dump" "$work/check/$name"
java -jar "$jar" --parse --rust "$here/target/release/hprof-indexer" "$work/check/$name" | grep "rust \|Indexed" | sed 's/^ *//'
status=0
for f in idx.index o2c.index a2s.index o2hprof.index outbound.index inbound.index domIn.index domOut.index o2ret.index threads i2sv2.index; do
  a=$work/java/$stem.$f b=$work/check/$stem.$f
  if [ ! -e "$a" ] && [ ! -e "$b" ]; then :; elif cmp -s "$a" "$b"; then :; else echo "DIFF  $f"; status=1; fi
done
[ $status = 0 ] && echo "all files the same"
exit $status

#!/usr/bin/env bash
# Runs hprof-indexer alone on a dump in WORK/quick, prints its report and compares its 10 files with those of an
# earlier run of bench/compare.sh in WORK/java. For timing the indexer's phases.
#
#   bench/quick.sh path/to/dump.hprof WORK
set -euo pipefail
dump=$1 work=$2
here=$(cd "$(dirname "$0")/.." && pwd)
name=$(basename "$dump")
stem=${name%.*}
rm -rf "$work/quick"
mkdir -p "$work/quick"
ln "$dump" "$work/quick/$name" 2>/dev/null || cp "$dump" "$work/quick/$name"
"$here/target/release/hprof-indexer" "$work/quick/$name" | sed 's/^ *//'
status=0
for f in idx.index o2c.index a2s.index o2hprof.index outbound.index inbound.index domIn.index domOut.index o2ret.index threads; do
  a=$work/java/$stem.$f b=$work/quick/$stem.$f
  if [ ! -e "$a" ] && [ ! -e "$b" ]; then :; elif cmp -s "$a" "$b"; then :; else echo "DIFF  $f"; status=1; fi
done
[ $status = 0 ] && echo "all files the same"
exit $status

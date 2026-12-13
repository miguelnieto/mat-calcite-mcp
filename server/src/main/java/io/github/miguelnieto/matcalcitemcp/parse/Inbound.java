package io.github.miguelnieto.matcalcitemcp.parse;

import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.util.stream.IntStream;

/**
 * The inbound references of every object, in the order MAT's {@code IndexWriter.InboundWriter} writes them: first
 * the objects that refer to it as their class (MAT's "pseudo" references, which give a class its instances), then
 * the other referrers, each group in id order.
 */
final class Inbound {
  private static final VarHandle INTS = MethodHandles.arrayElementVarHandle(int[].class);
  private static final int BLOCK = 1 << 16;

  /** Referrers of object i are refs[offsets[i], offsets[i + 1]). */
  final long[] offsets;
  final BigIntArray refs;
  /** Number of instances (pseudo references) by class id. */
  final LongIntMap pseudoByClass;

  private Inbound(long[] offsets, BigIntArray refs, LongIntMap pseudoByClass) {
    this.offsets = offsets;
    this.refs = refs;
    this.pseudoByClass = pseudoByClass;
  }

  /**
   * @param n number of objects
   * @param edges where each object's outbound list is in the store: [length, class, others...]
   * @param classIds ids of all class objects
   */
  static Inbound build(int n, long[] edges, EdgeStore.Reader store, int[] classIds) {
    // Count. The class references go apart: millions of objects share a class, so counting them with atomic adds
    // from many threads would contend on a few counters
    int[] count = new int[n];
    IntStream.range(0, (n + BLOCK - 1) / BLOCK).parallel().forEach(b -> {
      for (int r = b * BLOCK, end = Math.min(n, r + BLOCK); r < end; r++) {
        long e = edges[r];
        int length = store.get(e);
        for (int k = 2; k <= length; k++) {
          INTS.getAndAdd(count, store.get(e + k), 1);
        }
      }
    });
    for (int r = 0; r < n; r++) {
      count[store.get(edges[r] + 1)]++;
    }
    long[] offsets = new long[n + 1];
    for (int i = 0; i < n; i++) {
      offsets[i + 1] = offsets[i] + count[i];
    }
    java.util.Arrays.fill(count, 0);
    BigIntArray refs = new BigIntArray(offsets[n]);

    // Class references first, in referrer order
    for (int r = 0; r < n; r++) {
      int c = store.get(edges[r] + 1);
      refs.set(offsets[c] + count[c]++, r);
    }
    LongIntMap pseudoByClass = new LongIntMap(classIds.length);
    for (int c : classIds) {
      pseudoByClass.put(c, count[c]);
    }

    // The other references, in parallel, then sorted per object
    IntStream.range(0, (n + BLOCK - 1) / BLOCK).parallel().forEach(b -> {
      for (int r = b * BLOCK, end = Math.min(n, r + BLOCK); r < end; r++) {
        long e = edges[r];
        int length = store.get(e);
        for (int k = 2; k <= length; k++) {
          int t = store.get(e + k);
          refs.set(offsets[t] + (int) INTS.getAndAdd(count, t, 1), r);
        }
      }
    });
    IntStream.range(0, (n + BLOCK - 1) / BLOCK).parallel().forEach(b -> {
      for (int t = b * BLOCK, end = Math.min(n, t + BLOCK); t < end; t++) {
        int pseudo = Math.max(0, pseudoByClass.get(t));
        long from = offsets[t] + pseudo;
        long to = offsets[t + 1];
        if (to - from > 1 && !sorted(refs, from, to)) {
          refs.sort(from, to);
        }
      }
    });
    return new Inbound(offsets, refs, pseudoByClass);
  }

  private static boolean sorted(BigIntArray a, long from, long to) {
    int last = a.get(from);
    for (long i = from + 1; i < to; i++) {
      int v = a.get(i);
      if (v < last) {
        return false;
      }
      last = v;
    }
    return true;
  }
}

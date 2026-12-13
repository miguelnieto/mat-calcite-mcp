package io.github.miguelnieto.matcalcitemcp.parse;

/** An int array that may hold more than 2^31 values, in chunks of 2^26. */
final class BigIntArray {
  static final int BITS = 26;
  static final int CHUNK = 1 << BITS;
  static final int MASK = CHUNK - 1;

  final int[][] chunks;
  final long size;

  BigIntArray(long size) {
    this.size = size;
    chunks = new int[(int) ((size + MASK) >>> BITS)][];
    for (int i = 0; i < chunks.length; i++) {
      chunks[i] = new int[(int) Math.min(CHUNK, size - ((long) i << BITS))];
    }
  }

  int get(long i) {
    return chunks[(int) (i >>> BITS)][(int) (i & MASK)];
  }

  void set(long i, int v) {
    chunks[(int) (i >>> BITS)][(int) (i & MASK)] = v;
  }

  /** Copies [from, from + length) to the front of {@code into}. */
  void copyTo(long from, int[] into, int length) {
    int copied = 0;
    while (copied < length) {
      int at = (int) (from & MASK);
      int step = Math.min(length - copied, CHUNK - at);
      System.arraycopy(chunks[(int) (from >>> BITS)], at, into, copied, step);
      copied += step;
      from += step;
    }
  }

  /** Sorts [from, to). */
  void sort(long from, long to) {
    int c = (int) (from >>> BITS);
    if (c == (int) ((to - 1) >>> BITS)) {
      java.util.Arrays.sort(chunks[c], (int) (from & MASK), (int) (from & MASK) + (int) (to - from));
    } else {
      int[] tmp = new int[(int) (to - from)];
      copyTo(from, tmp, tmp.length);
      java.util.Arrays.sort(tmp);
      for (int i = 0; i < tmp.length; i++) {
        set(from + i, tmp[i]);
      }
    }
  }
}

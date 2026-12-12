package io.github.miguelnieto.matcalcitemcp.parse;

import java.util.Arrays;

/**
 * Lists of ints, each stored as its length followed by its values, appended by several threads at once. The storage
 * is a sequence of chunks of 2^24 ints addressed by one long offset, so that it can hold far more than 2^31 values.
 * Each thread appends through its own {@link Appender}, which takes whole chunks; a list longer than a chunk gets
 * consecutive chunks of its own.
 */
final class EdgeStore {
  static final int BITS = 24;
  static final int CHUNK = 1 << BITS;
  static final int MASK = CHUNK - 1;

  private int[][] chunks = new int[64][];
  private int count;

  /** Takes {@code n} consecutive new chunks and returns the index of the first. */
  private synchronized int newChunks(int n) {
    while (count + n > chunks.length) {
      chunks = Arrays.copyOf(chunks, chunks.length * 2);
    }
    int first = count;
    for (int i = 0; i < n; i++) {
      chunks[count++] = new int[CHUNK];
    }
    return first;
  }

  synchronized int[][] chunks() {
    return chunks;
  }

  /** Bytes held. */
  synchronized long bytes() {
    return (long) count * CHUNK * 4;
  }

  final class Appender {
    private int[] chunk;
    private int chunkIndex;
    private int used = CHUNK;

    /** Appends a list; returns its offset (where its length is). */
    long append(int[] values, int length) {
      int need = length + 1;
      if (need <= CHUNK - used) {
        long offset = ((long) chunkIndex << BITS) + used;
        chunk[used++] = length;
        System.arraycopy(values, 0, chunk, used, length);
        used += length;
        return offset;
      }
      if (need <= CHUNK) {
        chunkIndex = newChunks(1);
        chunk = chunks()[chunkIndex];
        used = 0;
        return append(values, length);
      }
      // A list longer than a chunk spans consecutive chunks of its own
      int n = (int) ((need + (long) MASK) >>> BITS);
      int first = newChunks(n);
      int[][] all = chunks();
      all[first][0] = length;
      int copied = 0;
      int at = 1;
      for (int c = first; copied < length; c++, at = 0) {
        int step = Math.min(length - copied, CHUNK - at);
        System.arraycopy(values, copied, all[c], at, step);
        copied += step;
      }
      return (long) first << BITS;
    }
  }

  Appender appender() {
    return new Appender();
  }

  /** Read access, once all appending is over. */
  static final class Reader {
    final int[][] chunks;

    Reader(EdgeStore store) {
      chunks = store.chunks();
    }

    int get(long offset) {
      return chunks[(int) (offset >>> BITS)][(int) (offset & MASK)];
    }

    void set(long offset, int value) {
      chunks[(int) (offset >>> BITS)][(int) (offset & MASK)] = value;
    }

    /** The list at the offset, copied to the front of {@code into} (grown if needed); returns the array used. */
    int[] read(long offset, int[] into) {
      int length = get(offset);
      if (into.length < length) {
        into = new int[Math.max(length, into.length * 2)];
      }
      long from = offset + 1;
      int copied = 0;
      while (copied < length) {
        int[] c = chunks[(int) (from >>> BITS)];
        int at = (int) (from & MASK);
        int step = Math.min(length - copied, CHUNK - at);
        System.arraycopy(c, at, into, copied, step);
        copied += step;
        from += step;
      }
      return into;
    }
  }
}

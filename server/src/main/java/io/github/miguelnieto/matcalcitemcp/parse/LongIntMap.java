package io.github.miguelnieto.matcalcitemcp.parse;

/** A small open-addressing map from long keys to non-negative ints, read by many threads once built. */
final class LongIntMap {
  private final long[] keys;
  private final int[] values;
  private final int mask;

  LongIntMap(int expected) {
    int capacity = Integer.highestOneBit(Math.max(4, expected) * 3) << 1;
    keys = new long[capacity];
    values = new int[capacity];
    java.util.Arrays.fill(values, -1);
    mask = capacity - 1;
  }

  private int slot(long key) {
    long h = key * 0x9E3779B97F4A7C15L;
    return (int) (h ^ (h >>> 32)) & mask;
  }

  void put(long key, int value) {
    int i = slot(key);
    while (values[i] >= 0 && keys[i] != key) {
      i = (i + 1) & mask;
    }
    keys[i] = key;
    values[i] = value;
  }

  /** The value for the key, or -1. */
  int get(long key) {
    int i = slot(key);
    while (values[i] >= 0) {
      if (keys[i] == key) {
        return values[i];
      }
      i = (i + 1) & mask;
    }
    return -1;
  }
}

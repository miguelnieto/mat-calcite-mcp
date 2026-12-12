package io.github.miguelnieto.matcalcitemcp.parse;

import java.util.Arrays;

/**
 * Object address to object id: the position of the address in the sorted address array, as MAT numbers objects. A
 * directory over the address range of the heap narrows each binary search to a few entries. The few addresses outside
 * the heap (MAT's pseudo object at address 0 for the system class loader, classes MAT makes up for missing ones) are
 * searched apart, so that they do not stretch the directory.
 */
final class AddressIndex {
  final long[] addresses;
  private final int heapStart;
  private final int heapEnd;
  private final long base;
  private final long top;
  private final int shift;
  private final int[] directory;

  /**
   * @param addresses all object addresses, sorted as signed numbers
   * @param lowestHeapAddress the lowest address of an object or class record in the heap dump
   * @param highestHeapAddress the highest one
   */
  AddressIndex(long[] addresses, long lowestHeapAddress, long highestHeapAddress) {
    this.addresses = addresses;
    int n = addresses.length;
    heapStart = insertionPoint(addresses, 0, n, lowestHeapAddress);
    int end = insertionPoint(addresses, heapStart, n, highestHeapAddress);
    heapEnd = end < n && addresses[end] == highestHeapAddress ? end + 1 : end;
    int count = heapEnd - heapStart;
    base = count == 0 ? 0 : addresses[heapStart];
    top = count == 0 ? -1 : addresses[heapEnd - 1];
    long span = count == 0 ? 0 : top - base;
    // About four addresses per directory entry
    int s = 0;
    while (s < 62 && (span >>> s) > Math.max(16, count / 4)) {
      s++;
    }
    shift = s;
    directory = new int[(int) (span >>> shift) + 2];
    int i = heapStart;
    for (int k = 0; k < directory.length; k++) {
      long limit = base + ((long) k << shift);
      while (i < heapEnd && addresses[i] < limit) {
        i++;
      }
      directory[k] = i;
    }
  }

  private static int insertionPoint(long[] a, int from, int to, long key) {
    int i = Arrays.binarySearch(a, from, to, key);
    return i >= 0 ? i : -i - 1;
  }

  /** The id of the object at the address, or -1. */
  int find(long address) {
    int i;
    if (address < base) {
      i = Arrays.binarySearch(addresses, 0, heapStart, address);
    } else if (address > top) {
      i = Arrays.binarySearch(addresses, heapEnd, addresses.length, address);
    } else {
      int k = (int) ((address - base) >>> shift);
      i = Arrays.binarySearch(addresses, directory[k], directory[k + 1], address);
    }
    return i >= 0 ? i : -1;
  }
}

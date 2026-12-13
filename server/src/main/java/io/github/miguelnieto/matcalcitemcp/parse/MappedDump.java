package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.IOException;
import java.nio.MappedByteBuffer;
import java.nio.channels.FileChannel;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;

/**
 * A heap dump mapped into memory read-only, in pieces of 1 GiB since one mapping cannot pass 2 GiB. Each piece maps
 * 64 KiB more than its share, so that a value of up to that size starting in a piece can be read from it alone. Reads
 * are big-endian, as HPROF is.
 */
final class MappedDump implements AutoCloseable {
  private static final int BITS = 30;
  private static final long MASK = (1L << BITS) - 1;
  private static final int OVERLAP = 1 << 16;

  private final FileChannel channel;
  private final MappedByteBuffer[] pieces;
  final long size;

  MappedDump(Path file) throws IOException {
    channel = FileChannel.open(file, StandardOpenOption.READ);
    size = channel.size();
    pieces = new MappedByteBuffer[(int) ((size + MASK) >>> BITS)];
    for (int i = 0; i < pieces.length; i++) {
      long from = (long) i << BITS;
      pieces[i] = channel.map(FileChannel.MapMode.READ_ONLY, from, Math.min((1L << BITS) + OVERLAP, size - from));
    }
  }

  byte get(long p) {
    return pieces[(int) (p >>> BITS)].get((int) (p & MASK));
  }

  int getUnsignedByte(long p) {
    return get(p) & 0xff;
  }

  int getUnsignedShort(long p) {
    return pieces[(int) (p >>> BITS)].getShort((int) (p & MASK)) & 0xffff;
  }

  int getInt(long p) {
    return pieces[(int) (p >>> BITS)].getInt((int) (p & MASK));
  }

  long getLong(long p) {
    return pieces[(int) (p >>> BITS)].getLong((int) (p & MASK));
  }

  /** An object address or other identifier, 4 or 8 bytes. A 4-byte one is unsigned, as MAT reads it. */
  long getId(long p, int idSize) {
    return idSize == 8 ? getLong(p) : getInt(p) & 0xffffffffL;
  }

  @Override
  public void close() throws IOException {
    channel.close();
  }
}

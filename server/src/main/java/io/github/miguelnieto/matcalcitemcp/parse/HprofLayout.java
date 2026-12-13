package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * Where the heap dump segments of an HPROF file are, found by walking its top-level records. Also tells whether the
 * file is one this parser handles: an uncompressed HPROF file holding exactly one, complete, heap dump.
 */
final class HprofLayout {
  private static final int HEAP_DUMP = 0x0c;
  private static final int HEAP_DUMP_SEGMENT = 0x1c;
  private static final int HEAP_DUMP_END = 0x2c;

  final int idSize;
  /** Start and end of the body of each heap dump (segment) record, in file order. */
  final long[] segmentStarts;
  final long[] segmentEnds;

  private HprofLayout(int idSize, long[] segmentStarts, long[] segmentEnds) {
    this.idSize = idSize;
    this.segmentStarts = segmentStarts;
    this.segmentEnds = segmentEnds;
  }

  /** A dump this parser does not handle, but MAT's own parser may. */
  static final class Unsupported extends Exception {
    Unsupported(String message) {
      super(message);
    }
  }

  /** Is the file gzip-compressed (MAT reads those, this parser does not)? */
  static boolean isGzip(Path file) throws IOException {
    try (InputStream in = Files.newInputStream(file)) {
      return in.read() == 0x1f && in.read() == 0x8b;
    }
  }

  static HprofLayout scan(MappedDump dump) throws IOException, Unsupported {
    int p = 0;
    while (p < dump.size && p < 64 && dump.get(p) != 0) {
      p++;
    }
    byte[] magic = new byte[p];
    for (int i = 0; i < p; i++) {
      magic[i] = dump.get(i);
    }
    String header = new String(magic, StandardCharsets.US_ASCII);
    if (p >= dump.size || !header.startsWith("JAVA PROFILE 1.0.")) {
      throw new IOException("not an HPROF heap dump (it does not start with \"JAVA PROFILE 1.0.\")");
    }
    long pos = p + 1;
    if (pos + 12 > dump.size) {
      throw new IOException("the HPROF header is truncated");
    }
    int idSize = dump.getInt(pos);
    if (idSize != 4 && idSize != 8) {
      throw new IOException("unsupported HPROF identifier size " + idSize);
    }
    pos += 12;
    List<long[]> segments = new ArrayList<>();
    int dumps = 0;
    while (pos < dump.size) {
      if (pos + 9 > dump.size) {
        throw new IOException("the dump is truncated: a record header at offset " + pos + " is incomplete");
      }
      int tag = dump.getUnsignedByte(pos);
      long length = dump.getInt(pos + 5) & 0xffffffffL;
      long body = pos + 9;
      if (body + length > dump.size) {
        throw new IOException("the dump is truncated: the record at offset " + pos + " (type 0x"
            + Integer.toHexString(tag) + ") needs " + length + " bytes, the file has " + (dump.size - body) + " left");
      }
      if (tag == HEAP_DUMP || tag == HEAP_DUMP_SEGMENT) {
        segments.add(new long[] {body, body + length});
      }
      if (tag == HEAP_DUMP || tag == HEAP_DUMP_END) {
        dumps++;
      }
      pos = body + length;
    }
    if (segments.isEmpty()) {
      throw new IOException("the file holds no heap dump");
    }
    if (dumps > 1) {
      throw new Unsupported("the file holds " + dumps + " heap dumps");
    }
    long[] starts = new long[segments.size()];
    long[] ends = new long[segments.size()];
    for (int i = 0; i < starts.length; i++) {
      starts[i] = segments.get(i)[0];
      ends[i] = segments.get(i)[1];
    }
    return new HprofLayout(idSize, starts, ends);
  }
}

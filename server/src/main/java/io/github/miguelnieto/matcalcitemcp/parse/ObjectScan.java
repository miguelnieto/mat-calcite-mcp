package io.github.miguelnieto.matcalcitemcp.parse;

import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.util.Arrays;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.stream.IntStream;

import org.eclipse.mat.collect.HashMapIntObject;
import org.eclipse.mat.parser.index.IndexWriter.SizeIndexCollectorUncompressed;
import org.eclipse.mat.parser.model.ClassImpl;

/**
 * The second pass: reads every instance and array record, in parallel over pieces of the heap dump segments, and
 * records for each object its class, shallow size, file position and outbound references.
 *
 * <p>The references follow MAT's rules ({@code HprofParserHandlerImpl.prepareHeapObject} and {@code addObject}, then
 * {@code IndexWriter.IntArray1NWriter.log}): the class first, then the other referenced objects in id order, each
 * once and without the class, leaving out null and addresses that are not objects. An object that is a thread also
 * refers to the objects its stack frames hold. Sizes come from MAT's own handler, so they are MAT's.
 */
final class ObjectScan {
  private static final VarHandle BITS = MethodHandles.arrayElementVarHandle(long[].class);

  private static final int ROOT_UNKNOWN = 0xff;
  private static final int ROOT_JNI_GLOBAL = 0x01;
  private static final int ROOT_JNI_LOCAL = 0x02;
  private static final int ROOT_JAVA_FRAME = 0x03;
  private static final int ROOT_NATIVE_STACK = 0x04;
  private static final int ROOT_STICKY_CLASS = 0x05;
  private static final int ROOT_THREAD_BLOCK = 0x06;
  private static final int ROOT_MONITOR_USED = 0x07;
  private static final int ROOT_THREAD_OBJECT = 0x08;
  private static final int CLASS_DUMP = 0x20;
  private static final int INSTANCE_DUMP = 0x21;
  private static final int OBJECT_ARRAY_DUMP = 0x22;
  private static final int PRIMITIVE_ARRAY_DUMP = 0x23;

  /** A class as the scan needs it: where its instances hold references, and their size. */
  static final class Layout {
    final ClassImpl clazz;
    final int classId;
    final long instanceSize;
    final int[] referenceOffsets;
    final int dataBytes;

    Layout(ClassImpl clazz, int classId, long instanceSize, int[] referenceOffsets, int dataBytes) {
      this.clazz = clazz;
      this.classId = classId;
      this.instanceSize = instanceSize;
      this.referenceOffsets = referenceOffsets;
      this.dataBytes = dataBytes;
    }
  }

  // Input
  private final MappedDump dump;
  private final int idSize;
  private final AddressIndex index;
  private final LongIntMap layoutByClassAddress;
  private final Layout[] layouts;
  private final int[] primitiveArrayLayouts;
  private final ArraySizes sizes;
  private final long[] isClass;
  private final long[] isThreadWithLocals;
  private final HashMapIntObject<int[]> localsByThread;

  // Output, by object id
  /** The object id of the object's class. */
  final int[] classOf;
  /** The shallow size, compressed as MAT stores array sizes. */
  final int[] size;
  final long[] isArray;
  /** File position of the object's record; 0 for class objects and MAT's system class loader. */
  final long[] position;
  /** Where the object's outbound references are in {@link #store}; -1 if not seen yet. */
  final long[] edges;
  final EdgeStore store = new EdgeStore();
  /** Objects scanned per layout, and their exact total size (MAT adds these to the classes' instance counts). */
  final long[] countByLayout;
  final long[] bytesByLayout;

  ObjectScan(MappedDump dump, int idSize, AddressIndex index, LongIntMap layoutByClassAddress, Layout[] layouts,
      int[] primitiveArrayLayouts, ArraySizes sizes, long[] isClass, long[] isThreadWithLocals,
      HashMapIntObject<int[]> localsByThread) {
    this.dump = dump;
    this.idSize = idSize;
    this.index = index;
    this.layoutByClassAddress = layoutByClassAddress;
    this.layouts = layouts;
    this.primitiveArrayLayouts = primitiveArrayLayouts;
    this.sizes = sizes;
    this.isClass = isClass;
    this.isThreadWithLocals = isThreadWithLocals;
    this.localsByThread = localsByThread;
    int n = index.addresses.length;
    classOf = new int[n];
    size = new int[n];
    isArray = new long[(n + 63) >>> 6];
    position = new long[n];
    edges = new long[n];
    Arrays.fill(edges, -1);
    countByLayout = new long[layouts.length];
    bytesByLayout = new long[layouts.length];
  }

  static boolean get(long[] bits, int i) {
    return (bits[i >>> 6] & (1L << i)) != 0;
  }

  static void set(long[] bits, int i) {
    BITS.getAndBitwiseOr(bits, i >>> 6, 1L << i);
  }

  /** Scans the pieces [starts[i], ends[i]) in parallel. Each piece must start at a record. */
  void scan(long[] starts, long[] ends) {
    // one worker per thread, in a map of this scan rather than a ThreadLocal: a ThreadLocal's values stay in the
    // threads (the common pool's live on) after the scan, and each worker keeps this whole scan reachable
    Map<Thread, Worker> workers = new ConcurrentHashMap<>();
    IntStream.range(0, starts.length).parallel()
        .forEach(i -> workers.computeIfAbsent(Thread.currentThread(), t -> new Worker()).scan(starts[i], ends[i]));
    for (Worker w : workers.values()) {
      for (int l = 0; l < layouts.length; l++) {
        countByLayout[l] += w.count[l];
        bytesByLayout[l] += w.bytes[l];
      }
    }
  }

  /** Stores an object MAT itself made the outbound references of (a class, or the system class loader). */
  void putPrepared(EdgeStore.Appender appender, int id, int classId, long shallowSize, int[] outbound) {
    if (edges[id] != -1) {
      throw new ParseFailure("the class at 0x" + Long.toHexString(index.addresses[id])
          + " also has an instance or array record");
    }
    classOf[id] = classId;
    size[id] = SizeIndexCollectorUncompressed.compress(shallowSize);
    position[id] = 0;
    edges[id] = appender.append(outbound, outbound.length);
  }

  private int typeSize(int type) {
    switch (type) {
      case 2:
        return idSize;
      case 4:
      case 8:
        return 1;
      case 5:
      case 9:
        return 2;
      case 6:
      case 10:
        return 4;
      case 7:
      case 11:
        return 8;
      default:
        throw new ParseFailure("unknown HPROF basic type " + type);
    }
  }

  private final class Worker {
    private final EdgeStore.Appender appender = store.appender();
    private final long[] count = new long[layouts.length];
    private final long[] bytes = new long[layouts.length];
    private int[] refs = new int[64];
    private int[] out = new int[65];
    private int n;

    void scan(long p, long end) {
      while (p < end) {
        long at = p;
        int tag = dump.getUnsignedByte(p++);
        switch (tag) {
          case ROOT_UNKNOWN:
          case ROOT_STICKY_CLASS:
          case ROOT_MONITOR_USED:
            p += idSize;
            break;
          case ROOT_JNI_GLOBAL:
            p += 2L * idSize;
            break;
          case ROOT_NATIVE_STACK:
          case ROOT_THREAD_BLOCK:
            p += idSize + 4;
            break;
          case ROOT_THREAD_OBJECT:
          case ROOT_JNI_LOCAL:
          case ROOT_JAVA_FRAME:
            p += idSize + 8;
            break;
          case CLASS_DUMP:
            p = skipClass(p);
            break;
          case INSTANCE_DUMP:
            p = instance(at, p);
            break;
          case OBJECT_ARRAY_DUMP:
            p = objectArray(at, p);
            break;
          case PRIMITIVE_ARRAY_DUMP:
            p = primitiveArray(at, p);
            break;
          default:
            throw new ParseFailure("unknown heap dump record type 0x" + Integer.toHexString(tag) + " at offset " + at);
        }
      }
      if (p != end) {
        throw new ParseFailure("a heap dump record runs past the end of its segment, at offset " + end);
      }
    }

    private long skipClass(long p) {
      p += 7L * idSize + 8;
      int constants = dump.getUnsignedShort(p);
      p += 2;
      for (int i = 0; i < constants; i++) {
        p += 2;
        p += 1 + typeSize(dump.getUnsignedByte(p));
      }
      int statics = dump.getUnsignedShort(p);
      p += 2;
      for (int i = 0; i < statics; i++) {
        p += idSize;
        p += 1 + typeSize(dump.getUnsignedByte(p));
      }
      int fields = dump.getUnsignedShort(p);
      p += 2;
      return p + (long) fields * (idSize + 1);
    }

    private int idOf(long address, long at) {
      int id = index.find(address);
      if (id < 0) {
        throw new ParseFailure("the object at 0x" + Long.toHexString(address) + " (record at offset " + at
            + ") is not in MAT's object index");
      }
      if (get(isClass, id)) {
        throw new ParseFailure("the dump has an instance or array record for the class object at 0x"
            + Long.toHexString(address));
      }
      return id;
    }

    private int layout(long classAddress, long at) {
      int l = layoutByClassAddress.get(classAddress);
      if (l < 0) {
        throw new ParseFailure("no class at 0x" + Long.toHexString(classAddress) + " for the record at offset " + at);
      }
      return l;
    }

    private void add(long address) {
      if (address != 0) {
        int t = index.find(address);
        if (t >= 0) {
          if (n == refs.length) {
            refs = Arrays.copyOf(refs, n * 2);
          }
          refs[n++] = t;
        }
      }
    }

    private long instance(long at, long p) {
      long address = dump.getId(p, idSize);
      p += idSize + 4;
      long classAddress = dump.getId(p, idSize);
      p += idSize;
      long length = dump.getInt(p) & 0xffffffffL;
      p += 4;
      int id = idOf(address, at);
      int l = layout(classAddress, at);
      Layout layout = layouts[l];
      if (length < layout.dataBytes) {
        throw new ParseFailure("the instance at 0x" + Long.toHexString(address) + " has " + length
            + " bytes of fields, its class " + layout.clazz.getName() + " needs " + layout.dataBytes);
      }
      n = 0;
      for (int offset : layout.referenceOffsets) {
        add(dump.getId(p + offset, idSize));
      }
      finish(id, l, layout.instanceSize, false, at);
      return p + length;
    }

    private long objectArray(long at, long p) {
      long address = dump.getId(p, idSize);
      p += idSize + 4;
      int length = dump.getInt(p);
      p += 4;
      long classAddress = dump.getId(p, idSize);
      p += idSize;
      int id = idOf(address, at);
      int l = layout(classAddress, at);
      n = 0;
      for (int i = 0; i < length; i++) {
        add(dump.getId(p, idSize));
        p += idSize;
      }
      finish(id, l, sizes.objectArray(layouts[l].clazz, length), true, at);
      return p;
    }

    private long primitiveArray(long at, long p) {
      long address = dump.getId(p, idSize);
      p += idSize + 4;
      int length = dump.getInt(p);
      p += 4;
      int type = dump.getUnsignedByte(p);
      p += 1;
      int id = idOf(address, at);
      int l = type < primitiveArrayLayouts.length ? primitiveArrayLayouts[type] : -1;
      if (l < 0) {
        throw new ParseFailure("unknown primitive array type " + type + " at offset " + at);
      }
      n = 0;
      finish(id, l, sizes.primitiveArray((byte) type, length), true, at);
      return p + (long) length * typeSize(type);
    }

    /** Stores [class, other references in id order, each once]. */
    private void finish(int id, int l, long shallowSize, boolean array, long at) {
      if (ObjectScan.get(isThreadWithLocals, id)) {
        for (int local : localsByThread.get(id)) {
          if (n == refs.length) {
            refs = Arrays.copyOf(refs, n * 2);
          }
          refs[n++] = local;
        }
      }
      int[] r = refs;
      if (n > 1) {
        if (n < 32) {
          for (int i = 1; i < n; i++) {
            int v = r[i];
            int j = i - 1;
            while (j >= 0 && r[j] > v) {
              r[j + 1] = r[j];
              j--;
            }
            r[j + 1] = v;
          }
        } else {
          Arrays.sort(r, 0, n);
        }
      }
      if (out.length < n + 1) {
        out = new int[Math.max(n + 1, out.length * 2)];
      }
      int classId = layouts[l].classId;
      out[0] = classId;
      int m = 1;
      int last = -1;
      for (int i = 0; i < n; i++) {
        int v = r[i];
        if (v != last && v != classId) {
          out[m++] = v;
        }
        last = v;
      }
      if (edges[id] != -1) {
        throw new ParseFailure("the object at 0x" + Long.toHexString(index.addresses[id]) + " is in the dump twice"
            + " (records at offsets " + position[id] + " and " + at + ")");
      }
      classOf[id] = classId;
      size[id] = SizeIndexCollectorUncompressed.compress(shallowSize);
      if (array) {
        ObjectScan.set(isArray, id);
      }
      position[id] = at;
      edges[id] = appender.append(out, m);
      count[l]++;
      bytes[l] += shallowSize;
    }
  }
}

package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.BufferedInputStream;
import java.io.BufferedReader;
import java.io.DataInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.Serializable;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;

import org.eclipse.mat.SnapshotException;
import org.eclipse.mat.collect.BitField;
import org.eclipse.mat.collect.HashMapIntLong;
import org.eclipse.mat.collect.HashMapIntObject;
import org.eclipse.mat.collect.HashMapLongObject;
import org.eclipse.mat.collect.IteratorInt;
import org.eclipse.mat.parser.model.ClassImpl;
import org.eclipse.mat.parser.model.XGCRootInfo;
import org.eclipse.mat.parser.model.XSnapshotInfo;
import org.eclipse.mat.snapshot.UnreachableObjectsHistogram;
import org.eclipse.mat.snapshot.model.Field;
import org.eclipse.mat.snapshot.model.FieldDescriptor;
import org.eclipse.mat.snapshot.model.IObject;
import org.eclipse.mat.snapshot.model.ObjectReference;

/**
 * Indexes a dump with the Rust indexer of {@code indexer-rs} (experimental): the indexer writes every index file but
 * the master index, and a model file of the classes, GC roots and threads; from that model this class builds MAT's
 * class model and writes the master index with MAT's own {@code SnapshotImpl.create}, as {@link FastParser} does.
 *
 * <p>The model file's format is described in {@code indexer-rs/src/model.rs}.
 */
final class RustIndexer {
  /** The indexer's exit status for a dump it does not handle and MAT's parser may. */
  private static final int UNSUPPORTED = 3;
  /** The indexer's exit status when the memory or disk is not enough, found before the work that needs it. */
  private static final int NO_ROOM = 4;
  private static final int MODEL_VERSION = 1;

  /** The indexer does not handle this dump; the Java parser should. */
  static final class Unsupported extends Exception {
    private static final long serialVersionUID = 1L;

    Unsupported(String message) {
      super(message);
    }
  }

  private RustIndexer() {
  }

  /** How the Rust indexer checks the memory: with --low-memory it may use swap, with --no-memory-check not at all. */
  record Memory(boolean low, boolean check) {
  }

  static FastParser.Result run(File indexer, File dump, String prefix, Progress progress, boolean report,
      boolean identical, Memory memory) throws IOException, SnapshotException, Unsupported {
    try (Progress.Phase p = progress.phase("Rust indexer: read the dump, write the index files but the master index")) {
      runIndexer(indexer, dump, prefix, progress, report, identical, memory);
    }
    Path modelFile = Path.of(prefix + "rsmodel");
    Model model;
    try (Progress.Phase p = progress.phase("read the Rust indexer's model of classes, GC roots and threads")) {
      model = Model.read(modelFile, dump, prefix);
    } finally {
      Files.deleteIfExists(modelFile);
    }
    FastParser.writeMasterIndex(prefix, progress, model.info, model.classesById, model.roots, model.rootsPerThread,
        model.arrayObjects, model.minRetained);
    FastParser.Result result = new FastParser.Result();
    result.objects = model.objects;
    result.classes = model.classesById.size();
    result.gcRoots = model.roots.size();
    result.usedHeap = model.info.getUsedHeapSize();
    result.removed = (int) model.removed;
    result.removedBytes = model.removedBytes;
    return result;
  }

  private static void runIndexer(File indexer, File dump, String prefix, Progress progress, boolean report,
      boolean identical, Memory memory) throws IOException, Unsupported {
    List<String> command = new ArrayList<>(List.of(indexer.getPath(), dump.getPath(), "--out", prefix, "--model"));
    if (report) {
      command.add("--report");
    }
    if (identical) {
      command.add("--identical-objects");
    }
    if (memory.low()) {
      command.add("--low-memory");
    }
    if (!memory.check()) {
      command.add("--no-memory-check");
    }
    Process process;
    try {
      process = new ProcessBuilder(command).start();
    } catch (IOException e) {
      throw new IOException("cannot run the Rust indexer " + indexer + ": " + e.getMessage(), e);
    }
    process.getOutputStream().close();
    CompletableFuture<String> errors = CompletableFuture.supplyAsync(() -> readAll(process.getErrorStream()));
    try (BufferedReader out = new BufferedReader(new InputStreamReader(process.getInputStream(),
        StandardCharsets.UTF_8))) {
      for (String line; (line = out.readLine()) != null;) {
        if (!line.isBlank()) {
          progress.info("rust " + line.strip());
        }
      }
    }
    int status;
    try {
      status = process.waitFor();
    } catch (InterruptedException e) {
      process.destroyForcibly();
      Thread.currentThread().interrupt();
      throw new IOException("interrupted", e);
    }
    String message = errors.join().strip();
    if (status == UNSUPPORTED) {
      throw new Unsupported(message.replaceFirst("^unsupported: ", ""));
    }
    if (status == NO_ROOM) {
      // what to do is in the message: --low-memory and --no-memory-check are --parse's options too
      throw new IOException(message.replaceFirst("^not enough room: ", ""));
    }
    if (status != 0) {
      throw new IOException("the Rust indexer failed (exit status " + status + "): " + message);
    }
  }

  private static String readAll(InputStream in) {
    try (in) {
      return new String(in.readAllBytes(), StandardCharsets.UTF_8);
    } catch (IOException e) {
      return e.toString();
    }
  }

  /** MAT's class model, GC roots and snapshot properties, as read from the model file. */
  private static final class Model {
    XSnapshotInfo info;
    int objects;
    HashMapIntObject<ClassImpl> classesById;
    HashMapIntObject<XGCRootInfo[]> roots;
    HashMapIntObject<HashMapIntObject<XGCRootInfo[]>> rootsPerThread;
    BitField arrayObjects;
    HashMapIntLong minRetained;
    long removed;
    long removedBytes;

    static Model read(Path file, File dump, String prefix) throws IOException {
      try (DataInputStream in = new DataInputStream(new BufferedInputStream(Files.newInputStream(file), 1 << 20))) {
        byte[] magic = new byte[10];
        in.readFully(magic);
        if (!Arrays.equals(magic, "MATRSMODEL".getBytes(StandardCharsets.US_ASCII))) {
          throw new IOException("not a model file of the Rust indexer: " + file);
        }
        int version = in.readInt();
        if (version != MODEL_VERSION) {
          throw new IOException("model file version " + version + ", expected " + MODEL_VERSION
              + "; the Rust indexer and this server do not match");
        }
        Model m = new Model();
        m.readInfo(in, dump, prefix);
        m.readClasses(in);
        m.orderClasses(in);
        m.readHistogram(in);
        m.readRoots(in);
        int words = in.readInt();
        m.arrayObjects = new BitField(m.objects);
        for (int w = 0; w < words; w++) {
          long bits = in.readLong();
          while (bits != 0) {
            m.arrayObjects.set(w * 64 + Long.numberOfTrailingZeros(bits));
            bits &= bits - 1;
          }
        }
        if (in.read() != -1) {
          throw new IOException("the model file " + file + " goes on after its end");
        }
        return m;
      }
    }

    /** The properties MAT's HPROF parser sets ({@code Pass1Parser}, {@code HprofParserHandlerImpl}). */
    private void readInfo(DataInputStream in, File dump, String prefix) throws IOException {
      info = new XSnapshotInfo();
      info.setPath(dump.getAbsolutePath());
      info.setPrefix(prefix);
      info.setProperty("$heapFormat", "hprof");
      int idSize = in.readInt();
      info.setIdentifierSize(idSize);
      info.setCreationDate(new java.util.Date(in.readLong()));
      // HprofHeapObjectReader.VERSION_PROPERTY and HPROF_LENGTH_PROPERTY
      info.setProperty("hprof.version", readString(in));
      info.setProperty("hprof.length", in.readLong());
      boolean compressedOops = in.readBoolean();
      if (idSize == 8) {
        info.setProperty("$useCompressedOops", compressedOops);
      }
      objects = in.readInt();
    }

    private long javaLangClass;

    private void readClasses(DataInputStream in) throws IOException {
      javaLangClass = in.readLong();
      int n = in.readInt();
      classesById = new HashMapIntObject<>(n);
      minRetained = new HashMapIntLong(n);
      Map<Long, ClassImpl> byAddress = new HashMap<>(n * 2);
      List<ClassImpl> order = new ArrayList<>(n);
      for (int k = 0; k < n; k++) {
        long address = in.readLong();
        int id = in.readInt();
        String name = readString(in);
        long superAddress = in.readLong();
        int superId = in.readInt();
        long loaderAddress = in.readLong();
        int loaderId = in.readInt();
        long instanceSize = in.readLong();
        long classSize = in.readLong();
        int instances = in.readInt();
        long totalSize = in.readLong();
        long inboundOffset = in.readLong();
        int pseudo = in.readInt();
        minRetained.put(id, in.readLong());
        Field[] statics = new Field[in.readInt()];
        for (int s = 0; s < statics.length; s++) {
          String fieldName = readString(in);
          byte type = in.readByte();
          statics[s] = new Field(fieldName, type, value(type, in.readLong()));
        }
        FieldDescriptor[] fields = new FieldDescriptor[in.readInt()];
        for (int f = 0; f < fields.length; f++) {
          String fieldName = readString(in);
          fields[f] = new FieldDescriptor(fieldName, in.readByte());
        }
        ClassImpl c = new ClassImpl(address, name, superAddress, loaderAddress, statics, fields);
        c.setObjectId(id);
        c.setSuperClassIndex(superId);
        c.setClassLoaderIndex(loaderId);
        c.setHeapSizePerInstance(instanceSize);
        c.setUsedHeapSize(classSize);
        FastParser.addToClass(c, instances, totalSize);
        if (pseudo > 0) {
          // InboundWriter.processObject: where the class's instances start among the inbound references, how many
          long h = inboundOffset + 1;
          Serializable key = h > Integer.MAX_VALUE ? new long[] {h - 1, pseudo} : new int[] {(int) (h - 1), pseudo};
          c.setCacheEntry(key);
        }
        classesById.put(id, c);
        byAddress.put(address, c);
        order.add(c);
      }
      ClassImpl jlc = byAddress.get(javaLangClass);
      if (jlc == null) {
        throw new IOException("the model file has no class java.lang.Class at 0x" + Long.toHexString(javaLangClass));
      }
      for (ClassImpl c : order) {
        c.setClassInstance(jlc);
        if (c.hasSuperClass()) {
          ClassImpl superclass = byAddress.get(c.getSuperClassAddress());
          if (superclass != null) {
            superclass.addSubClass(c);
          }
        }
      }
      info.setNumberOfClasses(classesById.size());
    }

    /**
     * The class map as MAT builds it, since its layout is the order of the classes ({@code getClasses()}, the
     * retained size cache): {@code HprofParserHandlerImpl} puts every class by first-pass id in a map sized for all
     * of them, {@link FastParser}'s {@code removeUnreachable} removes the unreachable ones in id order, and its
     * {@code fixClasses} moves the rest, in that map's order, to a new map by final id.
     */
    private void orderClasses(DataInputStream in) throws IOException {
      int all = in.readInt();
      HashMapIntObject<Integer> byOld = new HashMapIntObject<>(all);
      List<Integer> unreachable = new ArrayList<>();
      for (int k = 0; k < all; k++) {
        int old = in.readInt();
        int id = in.readInt();
        byOld.put(old, id);
        if (id < 0) {
          unreachable.add(old);
        }
      }
      unreachable.sort(null);
      for (int old : unreachable) {
        byOld.remove(old);
      }
      HashMapIntObject<ClassImpl> ordered = new HashMapIntObject<>(byOld.size());
      for (Iterator<Integer> it = byOld.values(); it.hasNext();) {
        int id = it.next();
        ordered.put(id, classesById.get(id));
      }
      if (ordered.size() != classesById.size()) {
        throw new IOException("the model file's class order has " + ordered.size() + " reachable classes, its"
            + " classes " + classesById.size());
      }
      classesById = ordered;
    }

    private void readHistogram(DataInputStream in) throws IOException {
      int n = in.readInt();
      if (n < 0) {
        return;
      }
      List<UnreachableObjectsHistogram.Record> records = new ArrayList<>(n);
      for (int k = 0; k < n; k++) {
        String name = readString(in);
        long address = in.readLong();
        int count = in.readInt();
        long bytes = in.readLong();
        records.add(new UnreachableObjectsHistogram.Record(name, address, count, bytes));
        removed += count;
        removedBytes += bytes;
      }
      info.setProperty(UnreachableObjectsHistogram.class.getName(), new UnreachableObjectsHistogram(records));
    }

    /** Old and new object ids by address, for the roots. */
    private final HashMapLongObject<int[]> rootIds = new HashMapLongObject<>();

    /**
     * The GC roots and the roots of each thread, in maps built as MAT builds them: {@code HprofParserHandlerImpl}
     * collects them by address, its {@code map2ids} moves them to the first pass's ids, and {@link FastParser}'s
     * {@code fix} to the ids of the objects left after the unreachable ones are removed. The iteration order of these
     * maps is the order of {@code ISnapshot.getGCRoots()}, so it is replayed with MAT's own classes.
     */
    private void readRoots(DataInputStream in) throws IOException {
      HashMapLongObject<List<XGCRootInfo>> global = new HashMapLongObject<>(200);
      readRootsByAddress(in, global);
      roots = fix(map2ids(global));
      info.setNumberOfGCRoots(roots.size());

      HashMapLongObject<HashMapLongObject<List<XGCRootInfo>>> threadAddressToLocals = new HashMapLongObject<>();
      int threads = in.readInt();
      for (int t = 0; t < threads; t++) {
        long address = in.readLong();
        rootIds.put(address, new int[] {in.readInt(), in.readInt()});
        HashMapLongObject<List<XGCRootInfo>> locals = new HashMapLongObject<>();
        readRootsByAddress(in, locals);
        threadAddressToLocals.put(address, locals);
      }
      HashMapIntObject<HashMapIntObject<List<XGCRootInfo>>> thread2objects2roots = new HashMapIntObject<>();
      HashMapIntObject<Long> addressOfOld = new HashMapIntObject<>();
      for (Iterator<HashMapLongObject.Entry<HashMapLongObject<List<XGCRootInfo>>>> it =
          threadAddressToLocals.entries(); it.hasNext();) {
        HashMapLongObject.Entry<HashMapLongObject<List<XGCRootInfo>>> e = it.next();
        int old = rootIds.get(e.getKey())[0];
        if (old >= 0) {
          HashMapIntObject<List<XGCRootInfo>> objects2roots = map2ids(e.getValue());
          if (!objects2roots.isEmpty()) {
            thread2objects2roots.put(old, objects2roots);
            addressOfOld.put(old, e.getKey());
          }
        }
      }
      rootsPerThread = new HashMapIntObject<>();
      for (IteratorInt it = thread2objects2roots.keys(); it.hasNext();) {
        int old = it.next();
        int thread = rootIds.get(addressOfOld.get(old))[1];
        if (thread >= 0) {
          rootsPerThread.put(thread, fix(thread2objects2roots.get(old)));
        }
      }
    }

    private void readRootsByAddress(DataInputStream in, HashMapLongObject<List<XGCRootInfo>> sink)
        throws IOException {
      int n = in.readInt();
      for (int k = 0; k < n; k++) {
        long address = in.readLong();
        int old = in.readInt();
        int id = in.readInt();
        rootIds.put(address, new int[] {old, id});
        int count = in.readInt();
        List<XGCRootInfo> infos = new ArrayList<>(count);
        for (int r = 0; r < count; r++) {
          long context = in.readLong();
          int contextId = in.readInt();
          XGCRootInfo root = new XGCRootInfo(address, context, in.readInt());
          root.setObjectId(id);
          if (context != 0) {
            root.setContextId(contextId);
          }
          infos.add(root);
        }
        sink.put(address, infos);
      }
    }

    /** {@code HprofParserHandlerImpl.map2ids}: by first-pass id, addresses that are not objects left out. */
    private HashMapIntObject<List<XGCRootInfo>> map2ids(HashMapLongObject<List<XGCRootInfo>> source) {
      HashMapIntObject<List<XGCRootInfo>> sink = new HashMapIntObject<>();
      for (Iterator<HashMapLongObject.Entry<List<XGCRootInfo>>> it = source.entries(); it.hasNext();) {
        HashMapLongObject.Entry<List<XGCRootInfo>> e = it.next();
        int old = rootIds.get(e.getKey())[0];
        if (old >= 0) {
          sink.put(old, e.getValue());
        }
      }
      return sink;
    }

    /** {@code FastParser.fix}: by the final id (already set in the roots). */
    private static HashMapIntObject<XGCRootInfo[]> fix(HashMapIntObject<List<XGCRootInfo>> roots) {
      HashMapIntObject<XGCRootInfo[]> answer = new HashMapIntObject<>(roots.size());
      for (Iterator<List<XGCRootInfo>> it = roots.values(); it.hasNext();) {
        XGCRootInfo[] a = it.next().toArray(new XGCRootInfo[0]);
        answer.put(a[0].getObjectId(), a);
      }
      return answer;
    }

    /** A static field's value as MAT's {@code AbstractParser.readValue} gives it, from its bits. */
    private static Object value(byte type, long bits) throws IOException {
      switch (type) {
        case IObject.Type.OBJECT:
          return bits == 0 ? null : new ObjectReference(null, bits);
        case IObject.Type.BOOLEAN:
          return (byte) bits != 0;
        case IObject.Type.CHAR:
          return (char) bits;
        case IObject.Type.FLOAT:
          return Float.intBitsToFloat((int) bits);
        case IObject.Type.DOUBLE:
          return Double.longBitsToDouble(bits);
        case IObject.Type.BYTE:
          return (byte) bits;
        case IObject.Type.SHORT:
          return (short) bits;
        case IObject.Type.INT:
          return (int) bits;
        case IObject.Type.LONG:
          return bits;
        default:
          throw new IOException("unknown field type " + type + " in the model file");
      }
    }

    private static String readString(DataInputStream in) throws IOException {
      byte[] bytes = new byte[in.readInt()];
      in.readFully(bytes);
      return new String(bytes, StandardCharsets.UTF_8);
    }
  }
}

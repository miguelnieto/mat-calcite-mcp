package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.File;
import java.io.IOException;
import java.io.Serializable;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.stream.IntStream;

import org.eclipse.mat.SnapshotException;
import org.eclipse.mat.collect.ArrayUtils;
import org.eclipse.mat.collect.BitField;
import org.eclipse.mat.collect.HashMapIntLong;
import org.eclipse.mat.collect.HashMapIntObject;
import org.eclipse.mat.collect.IteratorInt;
import org.eclipse.mat.collect.IteratorLong;
import org.eclipse.mat.hprof.HprofHeapObjectReader;
import org.eclipse.mat.hprof.Pass1Parser;
import org.eclipse.mat.parser.IObjectReader;
import org.eclipse.mat.parser.index.IIndexReader;
import org.eclipse.mat.parser.index.IndexManager;
import org.eclipse.mat.parser.index.IndexManager.Index;
import org.eclipse.mat.parser.index.IndexWriter;
import org.eclipse.mat.parser.index.IndexWriter.SizeIndexCollectorUncompressed;
import org.eclipse.mat.parser.model.ClassImpl;
import org.eclipse.mat.parser.model.XGCRootInfo;
import org.eclipse.mat.parser.model.XSnapshotInfo;
import org.eclipse.mat.snapshot.ISnapshot;
import org.eclipse.mat.snapshot.UnreachableObjectsHistogram;
import org.eclipse.mat.snapshot.model.FieldDescriptor;
import org.eclipse.mat.snapshot.model.IObject;
import org.eclipse.mat.util.SimpleMonitor;

/**
 * Builds MAT's index files for an HPROF heap dump, the files MAT writes the first time it opens a dump, so that MAT
 * then opens the dump from them without parsing it.
 *
 * <p>The class model, GC roots, threads and their stack locals come from MAT's own first pass ({@code Pass1Parser} with
 * {@code HprofParserHandlerImpl}), and the files are written with MAT's own index writers and, for the master
 * {@code .index} file, MAT's own {@code SnapshotImpl.create}. What this class does itself, in parallel and in flat
 * arrays, is what takes MAT long: the second pass over the objects, the removal of unreachable objects, the inbound
 * references and the dominator tree. Each follows MAT's rules exactly, so the files hold what MAT's would.
 */
final class FastParser {
  /** MAT's id of its HPROF parser, which the master index names so that MAT reads the dump with it. */
  private static final String HPROF_PARSER = "org.eclipse.mat.hprof.hprof";
  /** {@code GarbageCleaner.PARALLEL_CHUNK_SIZE}: the unreachable objects histogram is built in chunks of this. */
  private static final int GC_CHUNK = 16 * 1024 * 1024;
  /** Above this, {@code DominatorTree.FlatDominatorTree.sortByTotalSize} sorts without its temporary arrays. */
  private static final int SORT_TEMP_LENGTH = 1000000;

  private final File dump;
  private final String prefix;
  private final Progress progress;

  /**
   * @param dump the heap dump
   * @param prefix where to write the files: a path prefix to which MAT's suffixes (idx.index, threads, ...) are added
   */
  FastParser(File dump, String prefix, Progress progress) {
    this.dump = dump;
    this.prefix = prefix;
    this.progress = progress;
  }

  /** Why MAT's own parser has to do this dump, or null. Checked before anything is read. */
  static String reasonForMat(File dump) throws IOException {
    if (dump.getName().toLowerCase(java.util.Locale.ROOT).endsWith(".gz") || HprofLayout.isGzip(dump.toPath())) {
      return "the dump is gzip-compressed";
    }
    if (System.getProperty("MAT_HPROF_DUMP_NR") != null) {
      return "the system property MAT_HPROF_DUMP_NR selects a dump in a file with several";
    }
    if (!"STRICTNESS_STOP".equals(((Enum<?>) strictness()).name())) {
      return "MAT's HPROF strictness preference is not the default (stop)";
    }
    if ((Boolean) preference("useAdditionalClassReferences")) {
      return "MAT's preference to add class references (hprofAddClassRefs) is on";
    }
    if (!"none".equals(preference("methodsAsClasses"))) {
      return "MAT's preference to show methods as classes (methodsAsClasses) is on";
    }
    for (org.eclipse.mat.hprof.EnhancerRegistry.Enhancer enhancer
        : org.eclipse.mat.hprof.EnhancerRegistry.instance().delegates()) {
      if (enhancer.parser() != null) {
        return "a MAT parsing enhancer is installed";
      }
    }
    return null;
  }

  // MAT's HPROF preferences are in a package its bundle does not export, so they are read through its class loader

  private static Class<?> preferencesClass() throws IOException {
    try {
      return Pass1Parser.class.getClassLoader().loadClass("org.eclipse.mat.hprof.ui.HprofPreferences");
    } catch (ClassNotFoundException e) {
      throw new IOException("MAT's HPROF preferences class is missing", e);
    }
  }

  private static Object preference(String method) throws IOException {
    try {
      return preferencesClass().getMethod(method).invoke(null);
    } catch (ReflectiveOperationException e) {
      throw new IOException("cannot read MAT's HPROF preference " + method + ": " + e, e);
    }
  }

  /** MAT's HPROF strictness preference, a {@code HprofPreferences.HprofStrictness}. */
  private static Object strictness() throws IOException {
    return preference("getCurrentStrictness");
  }

  private static Pass1Parser pass1Parser(RecordingHandler handler, SimpleMonitor.Listener monitor)
      throws IOException {
    try {
      Class<?> strictnessClass = Pass1Parser.class.getClassLoader()
          .loadClass("org.eclipse.mat.hprof.ui.HprofPreferences$HprofStrictness");
      return (Pass1Parser) Pass1Parser.class.getConstructor(org.eclipse.mat.hprof.IHprofParserHandler.class,
          SimpleMonitor.Listener.class, strictnessClass).newInstance(handler, monitor, strictness());
    } catch (ReflectiveOperationException e) {
      throw new IOException("cannot create MAT's Pass1Parser: " + e, e);
    }
  }

  /** Summary of a parse, for the report. */
  static final class Result {
    int objects;
    int classes;
    int gcRoots;
    long usedHeap;
    int removed;
    long removedBytes;
  }

  Result run() throws IOException, SnapshotException, HprofLayout.Unsupported {
    Result result = new Result();
    try (MappedDump mapped = new MappedDump(dump.toPath())) {
      HprofLayout layout;
      try (Progress.Phase p = progress.phase("check the record layout")) {
        layout = HprofLayout.scan(mapped);
      }

      // ---------------------------------------------------------------- MAT's first pass
      XSnapshotInfo info = new XSnapshotInfo();
      info.setPath(dump.getAbsolutePath());
      info.setPrefix(prefix);
      info.setProperty("$heapFormat", "hprof");
      PreliminaryIndex preliminary = new PreliminaryIndex(info);
      int cores = Runtime.getRuntime().availableProcessors();
      long pieceBytes = Math.max(1L << 20, Math.min(64L << 20, mapped.size / (8L * cores)));
      RecordingHandler handler = new RecordingHandler(pieceBytes);
      try (Progress.Phase p = progress.phase("MAT's first pass: classes, GC roots, threads")) {
        handler.beforePass1(info);
        SimpleMonitor.Listener monitor = (SimpleMonitor.Listener) new SimpleMonitor("pass 1", progress,
            new int[] {1000}).nextMonitor();
        monitor.beginTask("MAT's first pass", (int) Math.min(Integer.MAX_VALUE, mapped.size / 1000));
        Pass1Parser pass1 = pass1Parser(handler, monitor);
        pass1.read(dump, prefix, null, mapped.size);
        monitor.done();
        handler.beforePass2(progress);
        IIndexReader.IOne2LongIndex positions = handler.fillIn(preliminary, progress);
        positions.close();
        positions.delete();
      }

      // ---------------------------------------------------------------- what MAT's first pass found
      int n0 = preliminary.identifiers.size();
      long[] addresses = new long[n0];
      for (int i = 0; i < n0; i += 1 << 20) {
        int length = Math.min(1 << 20, n0 - i);
        System.arraycopy(preliminary.identifiers.getNext(i, length), 0, addresses, i, length);
      }
      HashMapIntObject<ClassImpl> classesById = preliminary.classesById;
      long[] isClass = new long[(n0 + 63) >>> 6];
      for (Iterator<ClassImpl> it = classesById.values(); it.hasNext();) {
        ObjectScan.set(isClass, it.next().getObjectId());
      }
      int systemLoader = Arrays.binarySearch(addresses, 0L);
      if (systemLoader < 0) {
        throw new ParseFailure("MAT's system class loader pseudo object is missing");
      }
      // The outbound references and class MAT logged for classes and its system class loader object
      int[] preparedIds = new int[classesById.size() + 1];
      int[][] preparedOutbound = new int[preparedIds.length][];
      int[] preparedClass = new int[preparedIds.length];
      {
        int k = 0;
        for (Iterator<ClassImpl> it = classesById.values(); it.hasNext();) {
          preparedIds[k++] = it.next().getObjectId();
        }
        preparedIds[k] = systemLoader;
        for (k = 0; k < preparedIds.length; k++) {
          preparedOutbound[k] = preliminary.outbound.get(preparedIds[k]);
          preparedClass[k] = preliminary.object2classId.get(preparedIds[k]);
        }
      }
      HashMapIntObject<int[]> localsByThread = new HashMapIntObject<>();
      long[] isThreadWithLocals = new long[(n0 + 63) >>> 6];
      for (IteratorInt it = preliminary.thread2objects2roots.keys(); it.hasNext();) {
        int thread = it.next();
        localsByThread.put(thread, preliminary.thread2objects2roots.get(thread).getAllKeys());
        ObjectScan.set(isThreadWithLocals, thread);
      }
      preliminary.deleteTemporaryIndexes();

      // Instance layouts, from the class hierarchy as MAT's handler resolves it
      List<ObjectScan.Layout> layoutList = new ArrayList<>();
      LongIntMap layoutByClassAddress = new LongIntMap(classesById.size());
      int[] primitiveArrayLayouts = new int[12];
      Arrays.fill(primitiveArrayLayouts, -1);
      for (Iterator<ClassImpl> it = classesById.values(); it.hasNext();) {
        ClassImpl c = it.next();
        List<Integer> offsets = new ArrayList<>();
        int offset = 0;
        for (ClassImpl k = c; k != null;) {
          for (FieldDescriptor field : k.getFieldDescriptors()) {
            int type = field.getType();
            if (type == IObject.Type.OBJECT) {
              offsets.add(offset);
            }
            offset += type == IObject.Type.OBJECT ? layout.idSize : basicSize(type);
          }
          k = k.hasSuperClass() ? handler.mat().lookupClass(k.getSuperClassAddress()) : null;
        }
        layoutByClassAddress.put(c.getObjectAddress(), layoutList.size());
        layoutList.add(new ObjectScan.Layout(c, c.getObjectId(), c.getHeapSizePerInstance(),
            offsets.stream().mapToInt(Integer::intValue).toArray(), offset));
      }
      for (int type = 4; type < primitiveArrayLayouts.length; type++) {
        ClassImpl c = (ClassImpl) handler.mat().lookupPrimitiveArrayClassByType((byte) type);
        if (c != null) {
          primitiveArrayLayouts[type] = layoutByClassAddress.get(c.getObjectAddress());
        }
      }
      ObjectScan.Layout[] layouts = layoutList.toArray(new ObjectScan.Layout[0]);
      ArraySizes arraySizes = new ArraySizes(handler.mat(), layoutList.stream().map(l -> l.clazz)
          .filter(ClassImpl::isArrayType).limit(20).toArray(ClassImpl[]::new));
      long lowestAddress = handler.lowestAddress();
      long highestAddress = handler.highestAddress();
      long[] splits = handler.splits();
      // Drop MAT's handler and the indexes it still holds
      handler = null;

      // ---------------------------------------------------------------- second pass
      ObjectScan scan;
      try (Progress.Phase p = progress.phase("read " + String.format("%,d", n0) + " objects and their references")) {
        AddressIndex index = new AddressIndex(addresses, lowestAddress, highestAddress);
        scan = new ObjectScan(mapped, layout.idSize, index, layoutByClassAddress, layouts, primitiveArrayLayouts,
            arraySizes, isClass, isThreadWithLocals, localsByThread);
        long[][] pieces = pieces(layout, splits);
        scan.scan(pieces[0], pieces[1]);
        EdgeStore.Appender appender = scan.store.appender();
        for (int k = 0; k < preparedIds.length; k++) {
          int id = preparedIds[k];
          ClassImpl c = classesById.get(id);
          long shallow = c != null ? c.getUsedHeapSize() : classesById.get(preparedClass[k]).getHeapSizePerInstance();
          scan.putPrepared(appender, id, preparedClass[k], shallow, preparedOutbound[k]);
        }
        EdgeStore.Reader lists = new EdgeStore.Reader(scan.store);
        long references = 0;
        for (int id = 0; id < n0; id++) {
          if (scan.edges[id] == -1) {
            throw new ParseFailure("MAT's first pass found an object at 0x" + Long.toHexString(addresses[id])
                + " that has no record in the heap dump segments (or has two records)");
          }
          references += lists.get(scan.edges[id]);
        }
        progress.info(String.format("%,d references, class references included", references));
      }
      EdgeStore.Reader store = new EdgeStore.Reader(scan.store);
      int[] classOf = scan.classOf;
      int[] size = scan.size;
      long[] position = scan.position;
      long[] edges = scan.edges;
      long[] isArray = scan.isArray;

      // ---------------------------------------------------------------- reachability, as MAT's GarbageCleaner
      int[] rootIds = preliminary.gcRoots.getAllKeys();
      Arrays.sort(rootIds);
      int[] pre = new int[n0];
      int[] vertex = new int[n0 + 1];
      int[] parent = new int[n0 + 1];
      int n;
      try (Progress.Phase p = progress.phase("find the objects reachable from the GC roots")) {
        n = depthFirst(rootIds, edges, store, pre, vertex, parent) - 1;
      }
      long[] reachable = new long[(n0 + 63) >>> 6];
      for (int i = 0; i < n0; i++) {
        if (pre[i] >= 0) {
          reachable[i >>> 6] |= 1L << i;
        }
      }
      int[] rank = new int[reachable.length];
      for (int w = 0, r = 0; w < reachable.length; w++) {
        rank[w] = r;
        r += Long.bitCount(reachable[w]);
      }
      Rank map = new Rank(reachable, rank);

      if (n < n0) {
        try (Progress.Phase p = progress.phase("remove " + String.format("%,d", n0 - n) + " unreachable objects")) {
          removeUnreachable(info, classesById, layouts, scan, map, result);
        }
      } else {
        addInstances(layouts, scan);
      }
      scan = null;
      classesById = fixClasses(info, classesById, map);

      // ---------------------------------------------------------------- renumber to the reachable objects
      long[] newIsArray = new long[(n + 63) >>> 6];
      long[] isRoot = new long[(n + 63) >>> 6];
      try (Progress.Phase p = progress.phase("renumber the reachable objects")) {
        for (int i = 0, j = 0; i < n0; i++) {
          if (map.reachable(i)) {
            addresses[j] = addresses[i];
            classOf[j] = map.get(classOf[i]);
            size[j] = size[i];
            position[j] = position[i];
            edges[j] = edges[i];
            pre[j] = pre[i];
            if (ObjectScan.get(isArray, i)) {
              newIsArray[j >>> 6] |= 1L << j;
            }
            j++;
          }
        }
        for (int root : rootIds) {
          int j = map.get(root);
          isRoot[j >>> 6] |= 1L << j;
        }
        final int[] vertexes = vertex;
        IntStream.range(1, n + 1).parallel().forEach(k -> vertexes[k] = map.get(vertexes[k]));
        final long[] lists = edges;
        final EdgeStore.Reader values = store;
        IntStream.range(0, (n + 65535) / 65536).parallel().forEach(b -> {
          for (int j = b * 65536, end = Math.min(n, j + 65536); j < end; j++) {
            long e = lists[j];
            int length = values.get(e);
            for (int k = 1; k <= length; k++) {
              values.set(e + k, map.get(values.get(e + k)));
            }
          }
        });
      }
      isArray = newIsArray;
      int[] classIds = classesById.getAllKeys();
      Arrays.sort(classIds);

      // ---------------------------------------------------------------- index files
      ExecutorService writers = Executors.newFixedThreadPool(4, r -> {
        Thread t = new Thread(r, "index writer");
        t.setDaemon(true);
        return t;
      });
      BitField arrayObjects = new BitField(n);
      try {
        // Each step in a method of its own, so that what it no longer needs can be collected
        writeObjectIndexes(n, addresses, classOf, size, position, isArray, writers);
        for (int i = 0; i < n; i++) {
          if (ObjectScan.get(isArray, i) && size[i] != 0) {
            arrayObjects.set(i);
          }
        }
        addresses = null;
        classOf = null;
        position = null;
        Inbound inbound = writeOutboundAndBuildInbound(n, edges, store, classIds, writers);
        edges = null;
        store = null;
        int[] idom = dominatorsAndWriteInbound(n, parent, vertex, pre, isRoot, inbound, classesById, writers);
        parent = null;
        inbound = null;
        writeDominatorIndexes(n, idom, vertex, pre, size, writers);
      } finally {
        writers.shutdownNow();
      }
      vertex = null;
      pre = null;
      size = null;
      parent = null;

      // ---------------------------------------------------------------- the master index, as MAT writes it
      HashMapIntObject<XGCRootInfo[]> roots = fix(preliminary.gcRoots, map);
      info.setNumberOfGCRoots(roots.size());
      HashMapIntObject<HashMapIntObject<XGCRootInfo[]>> rootsPerThread = new HashMapIntObject<>();
      for (IteratorInt it = preliminary.thread2objects2roots.keys(); it.hasNext();) {
        int thread = it.next();
        if (map.reachable(thread)) {
          rootsPerThread.put(map.get(thread), fix(preliminary.thread2objects2roots.get(thread), map));
        }
      }
      writeMasterIndex(prefix, progress, info, classesById, roots, rootsPerThread, arrayObjects, null);
      result.objects = n;
      result.classes = classesById.size();
      result.gcRoots = roots.size();
      result.usedHeap = info.getUsedHeapSize();
      return result;
    }
  }

  private void writeObjectIndexes(int n, long[] addresses, int[] classOf, int[] size, long[] position,
      long[] isArray, ExecutorService writers) throws IOException {
    try (Progress.Phase p = progress.phase("write the object, class, size and position indexes")) {
      List<Future<?>> tasks = new ArrayList<>();
      tasks.add(writers.submit(() -> close(new IndexWriter.LongIndexStreamer().writeTo(
          Index.IDENTIFIER.getFile(prefix), longs(n, i -> addresses[i])))));
      tasks.add(writers.submit(() -> close(new IndexWriter.IntIndexStreamer().writeTo(
          Index.O2CLASS.getFile(prefix), ints(n, i -> classOf[i])))));
      tasks.add(writers.submit(() -> close(new IndexWriter.IntIndexStreamer().writeTo(
          Index.A2SIZE.getFile(prefix), ints(n, i -> ObjectScan.get(isArray, i) ? size[i] : 0)))));
      tasks.add(writers.submit(() -> close(new IndexWriter.LongIndexStreamer().writeTo(
          new File(prefix + "o2hprof.index"), longs(n, i -> position[i])))));
      await(tasks);
    }
  }

  private Inbound writeOutboundAndBuildInbound(int n, long[] edges, EdgeStore.Reader store, int[] classIds,
      ExecutorService writers) throws IOException {
    try (Progress.Phase p = progress.phase("write the outbound index, build the inbound references")) {
      Future<?> outbound = writers.submit(() -> writeOutbound(n, edges, store));
      Inbound inbound = Inbound.build(n, edges, store, classIds);
      await(List.of(outbound));
      return inbound;
    }
  }

  private int[] dominatorsAndWriteInbound(int n, int[] parent, int[] vertex, int[] pre, long[] isRoot,
      Inbound inbound, HashMapIntObject<ClassImpl> classesById, ExecutorService writers) throws IOException {
    try (Progress.Phase p = progress.phase("dominator tree (and write the inbound index)")) {
      Future<?> inboundFile = writers.submit(() -> writeInbound(n, inbound, classesById));
      int[] idom = Dominators.compute(parent, n + 1, vertex, pre, isRoot, inbound);
      await(List.of(inboundFile));
      return idom;
    }
  }

  // ------------------------------------------------------------------ second pass helpers

  private static int basicSize(int type) {
    switch (type) {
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
        throw new ParseFailure("unknown field type " + type);
    }
  }

  /** The heap dump segments cut at the recorded object positions: {starts, ends}. */
  private static long[][] pieces(HprofLayout layout, long[] splits) {
    List<long[]> pieces = new ArrayList<>();
    int s = 0;
    for (int k = 0; k < layout.segmentStarts.length; k++) {
      long start = layout.segmentStarts[k];
      long end = layout.segmentEnds[k];
      while (s < splits.length && splits[s] <= start) {
        s++;
      }
      while (s < splits.length && splits[s] < end) {
        pieces.add(new long[] {start, splits[s]});
        start = splits[s++];
      }
      pieces.add(new long[] {start, end});
    }
    long[][] result = new long[2][pieces.size()];
    for (int i = 0; i < pieces.size(); i++) {
      result[0][i] = pieces.get(i)[0];
      result[1][i] = pieces.get(i)[1];
    }
    return result;
  }

  // ------------------------------------------------------------------ reachability

  /**
   * Depth-first search from the GC roots in id order. Numbers the reachable objects in preorder from 1 (0 is the
   * virtual root above the GC roots) into {@code pre} (-1 for the unreachable), and fills {@code vertex} (object of
   * each number) and {@code parent} (number of the tree parent). Returns the count of numbers, the root included.
   */
  private static int depthFirst(int[] roots, long[] edges, EdgeStore.Reader store, int[] pre, int[] vertex,
      int[] parent) {
    Arrays.fill(pre, -1);
    vertex[0] = -1;
    int count = 1;
    int[] stack = new int[1024];
    long[] next = new long[1024];
    long[] last = new long[1024];
    for (int root : roots) {
      if (pre[root] >= 0) {
        continue;
      }
      pre[root] = count;
      vertex[count] = root;
      parent[count++] = 0;
      int depth = 0;
      stack[0] = root;
      next[0] = edges[root] + 1;
      last[0] = edges[root] + store.get(edges[root]);
      while (depth >= 0) {
        long e = next[depth];
        if (e > last[depth]) {
          depth--;
          continue;
        }
        next[depth] = e + 1;
        int t = store.get(e);
        if (pre[t] < 0) {
          pre[t] = count;
          vertex[count] = t;
          parent[count++] = pre[stack[depth]];
          if (++depth == stack.length) {
            stack = Arrays.copyOf(stack, depth * 2);
            next = Arrays.copyOf(next, depth * 2);
            last = Arrays.copyOf(last, depth * 2);
          }
          stack[depth] = t;
          next[depth] = edges[t] + 1;
          last[depth] = edges[t] + store.get(edges[t]);
        }
      }
    }
    return count;
  }

  /** Old object id to new, the rank among the reachable objects. */
  private static final class Rank {
    private final long[] reachable;
    private final int[] rank;

    Rank(long[] reachable, int[] rank) {
      this.reachable = reachable;
      this.rank = rank;
    }

    boolean reachable(int i) {
      return (reachable[i >>> 6] & (1L << i)) != 0;
    }

    /** The new id, or -1 if unreachable. */
    int get(int i) {
      long word = reachable[i >>> 6];
      if ((word & (1L << i)) == 0) {
        return -1;
      }
      return rank[i >>> 6] + Long.bitCount(word & ((1L << i) - 1));
    }
  }

  // ------------------------------------------------------------------ MAT's garbage cleaning

  /** Shallow size as MAT's {@code SnapshotImpl.getHeapSize} gives it. */
  private static long shallow(int[] size, int i) {
    return SizeIndexCollectorUncompressed.expand(size[i]);
  }

  /** Adds the scanned objects to their classes' instance counts, as MAT's handler does in its second pass. */
  private static void addInstances(ObjectScan.Layout[] layouts, ObjectScan scan) {
    for (int l = 0; l < layouts.length; l++) {
      addToClass(layouts[l].clazz, scan.countByLayout[l], scan.bytesByLayout[l]);
    }
  }

  private static Field instanceCountField;
  private static Field totalSizeField;

  /**
   * Adds to a class's instance count and total size. MAT does this one object at a time with atomic adds
   * ({@code ClassImpl.addInstance}), which for a billion objects takes long; there is no public bulk method, so
   * this sets the two fields directly.
   */
  static synchronized void addToClass(ClassImpl c, long count, long bytes) {
    if (count == 0 && bytes == 0) {
      return;
    }
    try {
      if (instanceCountField == null) {
        Field f = ClassImpl.class.getDeclaredField("instanceCount");
        Field g = ClassImpl.class.getDeclaredField("totalSize");
        f.setAccessible(true);
        g.setAccessible(true);
        instanceCountField = f;
        totalSizeField = g;
      }
      long newCount = c.getNumberOfObjects() + count;
      if (newCount > Integer.MAX_VALUE || newCount < 0) {
        throw new ParseFailure.TooLarge("class " + c.getName() + " has more than 2^31 instances, more than MAT counts");
      }
      instanceCountField.setInt(c, (int) newCount);
      totalSizeField.setLong(c, c.getTotalSize() + bytes);
    } catch (ReflectiveOperationException | RuntimeException e) {
      if (e instanceof ParseFailure.TooLarge) {
        throw (ParseFailure.TooLarge) e;
      }
      // Fall back to MAT's own methods, one instance at a time
      if (count >= 0) {
        for (long k = 0; k < count; k++) {
          c.addInstance(0);
        }
        c.addInstance(bytes);
        c.removeInstance(0);
      } else {
        for (long k = 0; k < -count; k++) {
          c.removeInstance(0);
        }
        c.removeInstance(-bytes);
        c.addInstance(0);
      }
    }
  }

  /**
   * MAT's {@code GarbageCleaner.clean}, the part about unreachable objects: their histogram, their removal from the
   * class instance counts, and the removal of unreachable classes.
   */
  private void removeUnreachable(XSnapshotInfo info, HashMapIntObject<ClassImpl> classesById,
      ObjectScan.Layout[] layouts, ObjectScan scan, Rank map, Result result) {
    int n0 = scan.classOf.length;
    int[] classOf = scan.classOf;
    int[] size = scan.size;
    // Per chunk, the classes in the order their first unreachable object comes, as GarbageCleaner's per-chunk maps
    Map<Integer, long[]> totals = new LinkedHashMap<>();
    List<int[]> chunkKeys = new ArrayList<>();
    List<Integer> chunkLengths = new ArrayList<>();
    List<ClassImpl> classesToRemove = new ArrayList<>();
    for (int start = 0; start < n0; start += GC_CHUNK) {
      int end = (int) Math.min(n0, (long) start + GC_CHUNK);
      LinkedHashMap<Integer, Boolean> seen = new LinkedHashMap<>();
      for (int i = start; i < end; i++) {
        if (!map.reachable(i)) {
          int c = classOf[i];
          seen.putIfAbsent(c, Boolean.TRUE);
          long[] t = totals.computeIfAbsent(c, k -> new long[2]);
          t[0]++;
          t[1] += shallow(size, i);
          ClassImpl unreachableClass = classesById.get(i);
          if (unreachableClass != null) {
            classesToRemove.add(unreachableClass);
          }
        }
      }
      chunkKeys.add(seen.keySet().stream().mapToInt(Integer::intValue).toArray());
      chunkLengths.add(end - start);
    }

    // The histogram's records, in the order MAT's HashMap gives them
    List<Integer> order = histogramOrder(chunkKeys, chunkLengths, n0);
    List<UnreachableObjectsHistogram.Record> records = new ArrayList<>();
    long removed = 0;
    long removedBytes = 0;
    for (int c : order) {
      long[] t = totals.get(c);
      ClassImpl clazz = classesById.get(c);
      records.add(new UnreachableObjectsHistogram.Record(clazz.getName(), clazz.getObjectAddress(), (int) t[0],
          t[1]));
      removed += t[0];
      removedBytes += t[1];
    }
    info.setProperty(UnreachableObjectsHistogram.class.getName(), new UnreachableObjectsHistogram(records));
    progress.info(String.format("Removed %,d unreachable objects using %,d bytes", removed, removedBytes));
    result.removed = (int) removed;
    result.removedBytes = removedBytes;

    // Instance counts: what the second pass added, less the unreachable
    for (int l = 0; l < layouts.length; l++) {
      ClassImpl c = layouts[l].clazz;
      long[] t = totals.get(c.getObjectId());
      addToClass(c, scan.countByLayout[l] - (t == null ? 0 : t[0]), scan.bytesByLayout[l] - (t == null ? 0 : t[1]));
    }

    // Classes cannot be removed before their instances are
    for (ClassImpl c : classesToRemove) {
      classesById.remove(c.getObjectId());
      ClassImpl superclass = classesById.get(c.getSuperClassId());
      if (superclass != null) {
        superclass.removeSubClass(c);
      }
    }
  }

  /**
   * The order {@code GarbageCleaner.createHistogramOfUnreachableObjects} lists classes in: the iteration order of a
   * {@code HashMap<Integer, Record>} sized for all objects, filled from per-chunk maps in chunk order. A HashMap
   * iterates by bucket, then within a bucket by insertion.
   */
  static List<Integer> histogramOrder(List<int[]> chunkKeys, List<Integer> chunkLengths, int n0) {
    Map<Integer, Integer> insertion = new LinkedHashMap<>();
    for (int k = 0; k < chunkKeys.size(); k++) {
      int[] keys = chunkKeys.get(k);
      for (int key : hashMapOrder(keys, chunkLengths.get(k))) {
        insertion.putIfAbsent(key, insertion.size());
      }
    }
    int[] all = new int[insertion.size()];
    int i = 0;
    for (int key : insertion.keySet()) {
      all[i++] = key;
    }
    List<Integer> result = new ArrayList<>();
    for (int key : hashMapOrder(all, n0)) {
      result.add(key);
    }
    return result;
  }

  /** The iteration order of {@code new HashMap<Integer, ?>(initialCapacity)} after putting the keys in order. */
  static int[] hashMapOrder(int[] keys, int initialCapacity) {
    // HashMap.tableSizeFor, then the resizes as entries pass three quarters of the table
    int capacity = initialCapacity <= 1 ? 1 : Integer.highestOneBit(initialCapacity - 1) << 1;
    if (capacity <= 0 || capacity > (1 << 30)) {
      capacity = 1 << 30;
    }
    while (capacity < (1 << 30) && keys.length > (int) (capacity * 0.75f)) {
      capacity <<= 1;
    }
    int mask = capacity - 1;
    Integer[] order = new Integer[keys.length];
    for (int k = 0; k < keys.length; k++) {
      order[k] = k;
    }
    Arrays.sort(order, Comparator.<Integer>comparingInt(k -> (keys[k] ^ (keys[k] >>> 16)) & mask)
        .thenComparingInt(k -> k));
    int[] result = new int[keys.length];
    for (int k = 0; k < keys.length; k++) {
      result[k] = keys[order[k]];
    }
    return result;
  }

  /** {@code GarbageCleaner}'s re-indexing of the classes. */
  private static HashMapIntObject<ClassImpl> fixClasses(XSnapshotInfo info, HashMapIntObject<ClassImpl> classesById,
      Rank map) {
    HashMapIntObject<ClassImpl> classesByNewId = new HashMapIntObject<>(classesById.size());
    for (Iterator<ClassImpl> it = classesById.values(); it.hasNext();) {
      ClassImpl c = it.next();
      int index = map.get(c.getObjectId());
      c.setObjectId(index);
      if (c.getSuperClassId() >= 0) {
        c.setSuperClassIndex(map.get(c.getSuperClassId()));
      }
      c.setClassLoaderIndex(map.get(c.getClassLoaderId()));
      classesByNewId.put(index, c);
    }
    info.setNumberOfClasses(classesByNewId.size());
    return classesByNewId;
  }

  /** {@code GarbageCleaner.fix}: GC roots in the new ids. */
  private static HashMapIntObject<XGCRootInfo[]> fix(HashMapIntObject<List<XGCRootInfo>> roots, Rank map) {
    HashMapIntObject<XGCRootInfo[]> answer = new HashMapIntObject<>(roots.size());
    for (Iterator<List<XGCRootInfo>> it = roots.values(); it.hasNext();) {
      List<XGCRootInfo> r = it.next();
      XGCRootInfo[] a = new XGCRootInfo[r.size()];
      for (int i = 0; i < a.length; i++) {
        a[i] = r.get(i);
        a[i].setObjectId(map.get(a[i].getObjectId()));
        if (a[i].getContextAddress() != 0) {
          a[i].setContextId(map.get(a[i].getContextId()));
        }
      }
      answer.put(a[0].getObjectId(), a);
    }
    return answer;
  }

  // ------------------------------------------------------------------ index files

  private interface IntAt {
    int at(int i);
  }

  private interface LongAt {
    long at(int i);
  }

  private static IteratorInt ints(int n, IntAt f) {
    return new IteratorInt() {
      int i;

      @Override
      public boolean hasNext() {
        return i < n;
      }

      @Override
      public int next() {
        return f.at(i++);
      }
    };
  }

  private static IteratorLong longs(int n, LongAt f) {
    return new IteratorLong() {
      int i;

      @Override
      public boolean hasNext() {
        return i < n;
      }

      @Override
      public long next() {
        return f.at(i++);
      }
    };
  }

  private static Void close(IIndexReader reader) throws IOException {
    reader.close();
    return null;
  }

  private static void await(List<Future<?>> tasks) throws IOException {
    for (Future<?> f : tasks) {
      try {
        f.get();
      } catch (InterruptedException e) {
        Thread.currentThread().interrupt();
        throw new IOException("interrupted", e);
      } catch (java.util.concurrent.ExecutionException e) {
        Throwable cause = e.getCause();
        if (cause instanceof IOException) {
          throw (IOException) cause;
        }
        if (cause instanceof RuntimeException) {
          throw (RuntimeException) cause;
        }
        if (cause instanceof Error) {
          throw (Error) cause;
        }
        throw new IOException(cause);
      }
    }
  }

  /** MAT's sorted 1:N writer, with access to its method that takes part of an array. */
  private static final class SortedWriter extends IndexWriter.IntArray1NSortedWriter {
    SortedWriter(int size, File indexFile) throws IOException {
      super(size, indexFile);
    }

    void put(int index, int[] values, int offset, int length) throws IOException {
      set(index, values, offset, length);
    }
  }

  private Void writeOutbound(int n, long[] edges, EdgeStore.Reader store) throws IOException {
    SortedWriter writer = new SortedWriter(n, Index.OUTBOUND.getFile(prefix));
    boolean done = false;
    try {
      int[] buffer = new int[1024];
      for (int i = 0; i < n; i++) {
        long e = edges[i];
        int length = store.get(e);
        int chunk = (int) ((e + 1) >>> EdgeStore.BITS);
        int at = (int) ((e + 1) & EdgeStore.MASK);
        if (at + length <= EdgeStore.CHUNK && (int) (e >>> EdgeStore.BITS) == chunk) {
          writer.put(i, store.chunks[chunk], at, length);
        } else {
          buffer = store.read(e, buffer);
          writer.put(i, buffer, 0, length);
        }
      }
      writer.flush().close();
      done = true;
    } finally {
      if (!done) {
        writer.cancel();
      }
    }
    return null;
  }

  private Void writeInbound(int n, Inbound inbound, HashMapIntObject<ClassImpl> classesById) throws IOException {
    SortedWriter writer = new SortedWriter(n, Index.INBOUND.getFile(prefix));
    boolean done = false;
    try {
      int[] buffer = new int[1024];
      long body = 0;
      for (int t = 0; t < n; t++) {
        long from = inbound.offsets[t];
        int length = (int) (inbound.offsets[t + 1] - from);
        if (length == 0) {
          continue;
        }
        int pseudo = inbound.pseudoByClass.get(t);
        if (pseudo > 0) {
          // InboundWriter.processObject: where the class's instances start in the body, and how many
          long h = body + 1;
          Serializable key = h > Integer.MAX_VALUE ? new long[] {h - 1, pseudo} : new int[] {(int) (h - 1), pseudo};
          classesById.get(t).setCacheEntry(key);
        }
        int chunk = (int) (from >>> BigIntArray.BITS);
        int at = (int) (from & BigIntArray.MASK);
        if (at + length <= inbound.refs.chunks[chunk].length) {
          writer.put(t, inbound.refs.chunks[chunk], at, length);
        } else {
          if (buffer.length < length) {
            buffer = new int[Math.max(length, buffer.length * 2)];
          }
          inbound.refs.copyTo(from, buffer, length);
          writer.put(t, buffer, 0, length);
        }
        body += length;
      }
      writer.flush().close();
      done = true;
    } finally {
      if (!done) {
        writer.cancel();
      }
    }
    return null;
  }

  /** domIn, o2ret and domOut, as {@code DominatorTree.Calculator} writes them. */
  private void writeDominatorIndexes(int n, int[] idom, int[] vertex, int[] pre, int[] size,
      ExecutorService writers) throws IOException {
    // MAT numbers the dominator tree's nodes as object id + 2; 1 is the virtual root
    int[] dom = new int[n + 2];
    int[] objectIds = new int[n + 2];
    long[] retained = new long[n + 2];
    try (Progress.Phase p = progress.phase("retained sizes")) {
      long[] ts = new long[n + 1];
      IntStream.range(1, n + 1).parallel().forEach(w -> ts[w] = shallow(size, vertex[w]));
      for (int w = n; w >= 1; w--) {
        ts[idom[w]] += ts[w];
      }
      IntStream.range(0, n).parallel().forEach(id -> {
        int w = pre[id];
        int d = idom[w];
        dom[id + 2] = d == 0 ? 1 : vertex[d] + 2;
        objectIds[id + 2] = id;
        retained[id + 2] = ts[w];
      });
    }
    objectIds[0] = -2;
    objectIds[1] = -1;
    try (Progress.Phase p = progress.phase("write the dominator indexes")) {
      // domIn and o2ret are written while dom is sorted for domOut, so domIn is taken from the tree itself
      List<Future<?>> tasks = new ArrayList<>();
      tasks.add(writers.submit(() -> close(new IndexWriter.IntIndexStreamer().writeTo(
          Index.DOMINATOR.getFile(prefix), ints(n, id -> {
            int d = idom[pre[id]];
            return d == 0 ? 1 : vertex[d] + 2;
          })))));
      tasks.add(writers.submit(() -> close(new IndexWriter.LongIndexStreamer().writeTo(
          Index.O2RETAINED.getFile(prefix), longs(n, i -> retained[i + 2])))));

      ArrayUtils.sort(dom, objectIds, 2, n);
      IndexWriter.IntArray1NWriter writer = new IndexWriter.IntArray1NWriter(n + 1, Index.DOMINATED.getFile(prefix));
      boolean done = false;
      try {
        long[] tempLong = new long[SORT_TEMP_LENGTH];
        int[] tempInt = new int[SORT_TEMP_LENGTH];
        int[] none = new int[0];
        int p0 = 2;
        for (int i = -1; i < n; i++) {
          int key = i + 2;
          int q = p0;
          while (q < dom.length && dom[q] == key) {
            q++;
          }
          int length = q - p0;
          if (length == 0) {
            writer.log(i + 1, none);
            continue;
          }
          int[] children = Arrays.copyOfRange(objectIds, p0, q);
          if (length > 1) {
            long[] totals = new long[length];
            for (int k = 0; k < length; k++) {
              totals[k] = retained[children[k] + 2];
            }
            if (length > SORT_TEMP_LENGTH) {
              ArrayUtils.sortDesc(totals, children);
            } else {
              ArrayUtils.sortDesc(totals, children, tempLong, tempInt);
            }
          }
          writer.log(i + 1, children);
          p0 = q;
        }
        writer.flush().close();
        done = true;
      } finally {
        if (!done) {
          writer.cancel();
        }
      }
      await(tasks);
    }
  }

  /**
   * Writes the master index with MAT's own {@code SnapshotImpl.create}, which also computes the class loader labels
   * and the snapshot's totals, then the minimum retained size of each class's instances, as after a parse: computed
   * by MAT, or, given {@code minRetained} by class id, put in MAT's cache in the order MAT would put them. Closing
   * the snapshot writes those to the i2sv2 index.
   */
  static void writeMasterIndex(String prefix, Progress progress, XSnapshotInfo info,
      HashMapIntObject<ClassImpl> classesById,
      HashMapIntObject<XGCRootInfo[]> roots, HashMapIntObject<HashMapIntObject<XGCRootInfo[]>> rootsPerThread,
      BitField arrayObjects, HashMapIntLong minRetained) throws IOException, SnapshotException {
    IndexManager indexManager = new IndexManager();
    indexManager.init(prefix);
    ISnapshot snapshot = null;
    try {
      // SnapshotImpl is in a package MAT does not export; its bundle's class loader still loads it
      Class<?> impl = ClassImpl.class.getClassLoader().loadClass("org.eclipse.mat.parser.internal.SnapshotImpl");
      Method create = impl.getMethod("create", XSnapshotInfo.class, String.class, IObjectReader.class,
          HashMapIntObject.class, HashMapIntObject.class, HashMapIntObject.class, BitField.class, IndexManager.class,
          org.eclipse.mat.util.IProgressListener.class);
      try (Progress.Phase p = progress.phase("write the master index")) {
        snapshot = (ISnapshot) create.invoke(null, info, HPROF_PARSER, new HprofHeapObjectReader(), classesById,
            roots, rootsPerThread, arrayObjects, indexManager, progress);
      }
      if (minRetained == null) {
        try (Progress.Phase p = progress.phase("retained size of each class's instances")) {
          impl.getMethod("calculateMinRetainedHeapSizeForClasses", org.eclipse.mat.util.IProgressListener.class)
              .invoke(snapshot, progress);
        }
      } else {
        // As calculateMinRetainedHeapSizeForClasses: by class in the order of the class cache, negated for "at least"
        Object cache = impl.getMethod("getRetainedSizeCache").invoke(snapshot);
        Method put = cache.getClass().getMethod("put", int.class, long.class);
        for (Iterator<ClassImpl> it = classesById.values(); it.hasNext();) {
          int id = it.next().getObjectId();
          put.invoke(cache, id, -minRetained.get(id));
        }
      }
    } catch (InvocationTargetException e) {
      Throwable cause = e.getCause();
      if (snapshot == null) {
        indexManager.close();
      }
      if (cause instanceof SnapshotException) {
        throw (SnapshotException) cause;
      }
      if (cause instanceof IOException) {
        throw (IOException) cause;
      }
      throw new SnapshotException(cause);
    } catch (ReflectiveOperationException e) {
      indexManager.close();
      throw new SnapshotException("MAT's SnapshotImpl is not as expected: " + e, e);
    } finally {
      if (snapshot != null) {
        snapshot.dispose();
      }
    }
  }
}

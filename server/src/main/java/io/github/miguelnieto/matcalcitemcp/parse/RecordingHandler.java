package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.IOException;
import java.util.List;

import org.eclipse.mat.SnapshotException;
import org.eclipse.mat.collect.ArrayLong;
import org.eclipse.mat.hprof.HprofParserHandlerImpl;
import org.eclipse.mat.hprof.IHprofParserHandler;
import org.eclipse.mat.parser.IPreliminaryIndex;
import org.eclipse.mat.parser.index.IIndexReader.IOne2LongIndex;
import org.eclipse.mat.parser.model.ClassImpl;
import org.eclipse.mat.parser.model.XSnapshotInfo;
import org.eclipse.mat.snapshot.model.IClass;
import org.eclipse.mat.util.IProgressListener;

/**
 * MAT's own handler for its first pass over the dump, which builds the class model, the GC roots and the per-thread
 * locals exactly as a MAT parse does. On the way it notes where object records start, every few megabytes, so that
 * the second pass can split long heap dump segments into pieces parsed in parallel, and the lowest address of an
 * object in the heap.
 */
final class RecordingHandler implements IHprofParserHandler {
  /** Java arrays, which MAT and this parser index objects with, hold a little less than 2^31 entries. */
  static final long MAX_OBJECTS = Integer.MAX_VALUE - 1024;
  private final HprofParserHandlerImpl mat = new HprofParserHandlerImpl();
  private final long pieceBytes;
  private final ArrayLong splits = new ArrayLong();
  private long lastSplit = Long.MIN_VALUE;
  private long objects;
  private long lowestAddress = Long.MAX_VALUE;
  private long highestAddress = Long.MIN_VALUE;

  RecordingHandler(long pieceBytes) {
    this.pieceBytes = pieceBytes;
  }

  HprofParserHandlerImpl mat() {
    return mat;
  }

  /** File positions of object records, increasing, at least {@code pieceBytes} apart. */
  long[] splits() {
    return splits.toArray();
  }

  /** Object records seen (instances and arrays; class records not included). */
  long objects() {
    return objects;
  }

  /** The lowest address of an object or class record (as a signed number, the order MAT sorts addresses in). */
  long lowestAddress() {
    return lowestAddress;
  }

  /** The highest address of an object or class record. */
  long highestAddress() {
    return highestAddress;
  }

  private void report(long address, long filePosition) {
    if (++objects > MAX_OBJECTS) {
      throw new ParseFailure.TooLarge("the dump has more than " + MAX_OBJECTS
          + " objects, more than MAT's object ids (Java ints) can number");
    }
    lowestAddress = Math.min(lowestAddress, address);
    highestAddress = Math.max(highestAddress, address);
    if (filePosition - lastSplit >= pieceBytes) {
      splits.add(filePosition);
      lastSplit = filePosition;
    }
  }

  @Override
  public void reportInstanceWithClass(long id, long filePosition, long classID, int size) {
    report(id, filePosition);
    mat.reportInstanceWithClass(id, filePosition, classID, size);
  }

  @Override
  public void reportInstanceOfObjectArray(long id, long filePosition, long arrayClassID) {
    report(id, filePosition);
    mat.reportInstanceOfObjectArray(id, filePosition, arrayClassID);
  }

  @Override
  public void reportInstanceOfPrimitiveArray(long id, long filePosition, int arrayType) {
    report(id, filePosition);
    mat.reportInstanceOfPrimitiveArray(id, filePosition, arrayType);
  }

  @Override
  public void addClass(ClassImpl clazz, long filePosition, int idSize, int instsize) throws IOException {
    lowestAddress = Math.min(lowestAddress, clazz.getObjectAddress());
    highestAddress = Math.max(highestAddress, clazz.getObjectAddress());
    mat.addClass(clazz, filePosition, idSize, instsize);
  }

  // Everything else is MAT's

  @Override
  public void beforePass1(XSnapshotInfo snapshotInfo) throws IOException {
    mat.beforePass1(snapshotInfo);
  }

  @Override
  public void beforePass2(IProgressListener monitor) throws IOException, SnapshotException {
    mat.beforePass2(monitor);
  }

  @Override
  public IOne2LongIndex fillIn(IPreliminaryIndex index, IProgressListener listener) throws IOException {
    return mat.fillIn(index, listener);
  }

  @Override
  public void cancel() {
    mat.cancel();
  }

  @Override
  public void addProperty(String name, String value) throws IOException {
    mat.addProperty(name, value);
  }

  @Override
  public void addGCRoot(long id, long referrer, int rootType) throws IOException {
    mat.addGCRoot(id, referrer, rootType);
  }

  @Override
  public void addObject(HeapObject object) throws IOException {
    mat.addObject(object);
  }

  @Override
  public int getIdentifierSize() {
    return mat.getIdentifierSize();
  }

  @Override
  public IClass lookupClass(long classId) {
    return mat.lookupClass(classId);
  }

  @Override
  public IClass lookupClassByName(String name, boolean failOnMultipleInstances) {
    return mat.lookupClassByName(name, failOnMultipleInstances);
  }

  @Override
  public IClass lookupClassByIndex(int objIndex) {
    return mat.lookupClassByIndex(objIndex);
  }

  @Override
  public IClass lookupPrimitiveArrayClassByType(byte elementType) {
    return mat.lookupPrimitiveArrayClassByType(elementType);
  }

  @Override
  public List<IClass> resolveClassHierarchy(long classId) {
    return mat.resolveClassHierarchy(classId);
  }

  @Override
  public int mapAddressToId(long address) {
    return mat.mapAddressToId(address);
  }

  @Override
  public XSnapshotInfo getSnapshotInfo() {
    return mat.getSnapshotInfo();
  }

  @Override
  public long getObjectArrayHeapSize(ClassImpl arrayType, int size) {
    return mat.getObjectArrayHeapSize(arrayType, size);
  }

  @Override
  public long getPrimitiveArrayHeapSize(byte elementType, int size) {
    return mat.getPrimitiveArrayHeapSize(elementType, size);
  }
}

package io.github.miguelnieto.matcalcitemcp.parse;

import java.util.List;

import org.eclipse.mat.collect.HashMapIntObject;
import org.eclipse.mat.parser.IPreliminaryIndex;
import org.eclipse.mat.parser.index.IIndexReader;
import org.eclipse.mat.parser.model.ClassImpl;
import org.eclipse.mat.parser.model.XGCRootInfo;
import org.eclipse.mat.parser.model.XSnapshotInfo;

/** What MAT's handler hands over after its first pass: the class model, GC roots, thread locals, temporary indexes. */
final class PreliminaryIndex implements IPreliminaryIndex {
  final XSnapshotInfo snapshotInfo;
  HashMapIntObject<ClassImpl> classesById;
  HashMapIntObject<List<XGCRootInfo>> gcRoots;
  HashMapIntObject<HashMapIntObject<List<XGCRootInfo>>> thread2objects2roots;
  IIndexReader.IOne2ManyIndex outbound;
  IIndexReader.IOne2LongIndex identifiers;
  IIndexReader.IOne2OneIndex object2classId;
  IIndexReader.IOne2SizeIndex array2size;

  PreliminaryIndex(XSnapshotInfo snapshotInfo) {
    this.snapshotInfo = snapshotInfo;
  }

  @Override
  public XSnapshotInfo getSnapshotInfo() {
    return snapshotInfo;
  }

  @Override
  public void setClassesById(HashMapIntObject<ClassImpl> classesById) {
    this.classesById = classesById;
  }

  @Override
  public void setGcRoots(HashMapIntObject<List<XGCRootInfo>> gcRoots) {
    this.gcRoots = gcRoots;
  }

  @Override
  public void setThread2objects2roots(HashMapIntObject<HashMapIntObject<List<XGCRootInfo>>> thread2objects2roots) {
    this.thread2objects2roots = thread2objects2roots;
  }

  @Override
  public void setOutbound(IIndexReader.IOne2ManyIndex outbound) {
    this.outbound = outbound;
  }

  @Override
  public void setIdentifiers(IIndexReader.IOne2LongIndex identifiers) {
    this.identifiers = identifiers;
  }

  @Override
  public void setObject2classId(IIndexReader.IOne2OneIndex object2classId) {
    this.object2classId = object2classId;
  }

  @Override
  public void setArray2size(IIndexReader.IOne2SizeIndex array2size) {
    this.array2size = array2size;
  }

  /** Closes and deletes MAT's temporary index files. */
  void deleteTemporaryIndexes() {
    for (IIndexReader reader : new IIndexReader[] {outbound, identifiers, object2classId, array2size}) {
      if (reader != null) {
        try {
          reader.close();
        } catch (java.io.IOException | RuntimeException ignored) {
          // deleted below, or with the whole work directory
        }
        reader.delete();
      }
    }
    outbound = null;
    identifiers = null;
    object2classId = null;
    array2size = null;
  }
}

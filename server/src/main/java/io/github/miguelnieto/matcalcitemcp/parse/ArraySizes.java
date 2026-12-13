package io.github.miguelnieto.matcalcitemcp.parse;

import java.lang.reflect.Field;

import org.eclipse.mat.hprof.HprofParserHandlerImpl;
import org.eclipse.mat.parser.model.ClassImpl;

/**
 * Array sizes as MAT's handler computes them ({@code HprofParserHandlerImpl.getObjectArrayHeapSize} and
 * {@code getPrimitiveArrayHeapSize}), from the reference size, pointer size and object alignment it found in the
 * dump. Asking the handler itself for each array would keep it, and the indexes it holds after its first pass
 * (several bytes per object), in memory for the whole second pass. The three values are read from the handler, and
 * the results checked against its methods before it is dropped.
 */
final class ArraySizes {
  private static final int[] ELEMENT_SIZE = {-1, -1, -1, -1, 1, 2, 4, 8, 1, 2, 4, 8};

  private final int header;
  private final int refSize;
  private final int objectAlign;

  ArraySizes(HprofParserHandlerImpl handler, ClassImpl[] arrayClasses) {
    int pointerSize;
    try {
      refSize = intField(handler, "refSize");
      pointerSize = intField(handler, "pointerSize");
      objectAlign = intField(handler, "objectAlign");
    } catch (ReflectiveOperationException | RuntimeException e) {
      throw new ParseFailure("cannot read the reference size and object alignment MAT found: " + e);
    }
    if (refSize <= 0 || pointerSize <= 0 || objectAlign <= 0) {
      throw new ParseFailure("unexpected reference size " + refSize + ", pointer size " + pointerSize
          + " or object alignment " + objectAlign);
    }
    header = pointerSize + refSize + 4;
    int[] lengths = {0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 1000, 65537, Integer.MAX_VALUE};
    for (int length : lengths) {
      for (int type = 4; type < ELEMENT_SIZE.length; type++) {
        if (primitiveArray((byte) type, length) != handler.getPrimitiveArrayHeapSize((byte) type, length)) {
          throw new ParseFailure("array sizes differ from MAT's for primitive arrays of type " + type);
        }
      }
      for (ClassImpl c : arrayClasses) {
        if (objectArray(c, length) != handler.getObjectArrayHeapSize(c, length)) {
          throw new ParseFailure("array sizes differ from MAT's for " + c.getName());
        }
      }
    }
  }

  private static int intField(Object o, String name) throws ReflectiveOperationException {
    Field f = HprofParserHandlerImpl.class.getDeclaredField(name);
    f.setAccessible(true);
    return f.getInt(o);
  }

  private static long alignUp(long n, int x) {
    long r = n % x;
    return r == 0 ? n : n + x - r;
  }

  long objectArray(ClassImpl arrayType, int length) {
    return alignUp(header + length * arrayType.getHeapSizePerInstance(), objectAlign);
  }

  long primitiveArray(byte type, int length) {
    return alignUp(alignUp(header, refSize) + length * (long) ELEMENT_SIZE[type], objectAlign);
  }
}

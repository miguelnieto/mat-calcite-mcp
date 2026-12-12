package io.github.miguelnieto.matcalcitemcp.parse;

import java.util.Arrays;

/**
 * Immediate dominators by Semi-NCA (Georgiadis): the semidominators of Lengauer and Tarjan, then for each vertex in
 * preorder a walk up the part of the dominator tree already built. Vertices are numbered in depth-first preorder;
 * vertex 0 is a virtual root whose successors are the GC roots, as in MAT's {@code DominatorTree}.
 *
 * <p>MAT gives a GC root no predecessor but the virtual root, and so does this: a GC root is dominated by the virtual
 * root only. References into GC roots change no other dominator, since any path through such a reference can start
 * at the root instead.
 */
final class Dominators {
  private Dominators() {
  }

  /**
   * @param parent depth-first tree parent of each vertex (preorder numbers, entry 0 unused); replaced by the
   *     immediate dominators
   * @param n number of vertices, the virtual root included
   * @param vertex object id of each vertex
   * @param pre preorder number of each object id
   * @param isRoot GC roots, by object id
   * @param inbound referrers by object id
   * @return the immediate dominator of each vertex, in {@code parent}'s array
   */
  static int[] compute(int[] parent, int n, int[] vertex, int[] pre, long[] isRoot, Inbound inbound) {
    int[] idom = parent;
    int[] ancestor = Arrays.copyOf(parent, n);
    int[] semi = new int[n];
    int[] label = new int[n];
    for (int i = 0; i < n; i++) {
      semi[i] = i;
      label[i] = i;
    }
    int[] path = new int[64];
    long[] offsets = inbound.offsets;
    BigIntArray refs = inbound.refs;
    for (int w = n - 1; w >= 1; w--) {
      int id = vertex[w];
      if (ObjectScan.get(isRoot, id)) {
        semi[w] = 0;
        continue;
      }
      int linked = w + 1;
      int best = idom[w];
      for (long e = offsets[id], end = offsets[id + 1]; e < end; e++) {
        int v = pre[refs.get(e)];
        int x = v;
        if (ancestor[x] >= linked) {
          int depth = 0;
          while (ancestor[x] >= linked) {
            if (depth == path.length) {
              path = Arrays.copyOf(path, depth * 2);
            }
            path[depth++] = x;
            x = ancestor[x];
          }
          int top = x;
          int topLabel = label[x];
          while (depth > 0) {
            int y = path[--depth];
            ancestor[y] = ancestor[top];
            if (semi[topLabel] < semi[label[y]]) {
              label[y] = topLabel;
            } else {
              topLabel = label[y];
            }
            top = y;
          }
        }
        best = Math.min(best, semi[label[v]]);
      }
      semi[w] = best;
    }
    ancestor = null;
    label = null;
    for (int w = 1; w < n; w++) {
      int d = idom[w];
      while (d > semi[w]) {
        d = idom[d];
      }
      idom[w] = d;
    }
    return idom;
  }
}

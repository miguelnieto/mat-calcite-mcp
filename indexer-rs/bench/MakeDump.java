import com.sun.management.HotSpotDiagnosticMXBean;
import java.lang.management.ManagementFactory;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.SplittableRandom;

/**
 * Writes a heap dump of a heap shaped for benchmarks, with some garbage left in it (the dump is not of live objects
 * only, so the indexer has unreachable objects to remove).
 *
 * <pre>
 * java -Xmx6g bench/MakeDump.java orderly|random MILLIONS_OF_OBJECTS out.hprof
 * </pre>
 *
 * <ul>
 * <li>orderly: lists, maps and strings built one after the other, so that objects mostly refer to their neighbours
 * in memory, as in a long-running application's caches.</li>
 * <li>random: nodes linked to random other nodes, so that references jump all over the heap.</li>
 * </ul>
 */
public class MakeDump {
  static final class Node {
    Node a;
    Node b;
    Object payload;
    int value;
    long stamp;
  }

  static Object keep;

  public static void main(String[] args) throws Exception {
    if (args.length != 3) {
      System.err.println("usage: java -Xmx6g MakeDump.java orderly|random MILLIONS out.hprof");
      System.exit(2);
    }
    String shape = args[0];
    long target = (long) (Double.parseDouble(args[1]) * 1_000_000);
    String out = args[2];
    SplittableRandom random = new SplittableRandom(42);
    List<Object> garbage = new ArrayList<>();
    if (shape.equals("orderly")) {
      keep = orderly(target, random, garbage);
    } else if (shape.equals("random")) {
      keep = random(target, random, garbage);
    } else {
      throw new IllegalArgumentException(shape);
    }
    // Garbage: dropped, but still in a dump that is not of live objects only
    garbage = null;
    HotSpotDiagnosticMXBean bean = ManagementFactory.getPlatformMXBean(HotSpotDiagnosticMXBean.class);
    bean.dumpHeap(out, false);
    System.out.println("wrote " + out);
  }

  /** About 7 objects per entry: a map entry, a String and its byte[], a list, a Node and a boxed Long. */
  static Object orderly(long target, SplittableRandom random, List<Object> garbage) {
    List<Map<String, List<Object>>> caches = new ArrayList<>();
    long made = 0;
    while (made < target) {
      Map<String, List<Object>> cache = new HashMap<>();
      for (int i = 0; i < 10_000 && made < target; i++) {
        List<Object> values = new ArrayList<>(2);
        Node node = new Node();
        node.value = i;
        node.payload = (long) random.nextInt();
        values.add(node);
        values.add(new int[random.nextInt(8)]);
        cache.put("key-" + made + "-" + i, values);
        made += 8;
        if (i % 50 == 0) {
          garbage.add(new byte[64]);
        }
      }
      caches.add(cache);
    }
    return caches;
  }

  /** Nodes with two links each to random nodes, and a payload of a String or an array now and then. */
  static Object random(long target, SplittableRandom random, List<Object> garbage) {
    int n = (int) Math.min(Integer.MAX_VALUE - 16, target * 2 / 3);
    Node[] nodes = new Node[n];
    for (int i = 0; i < n; i++) {
      nodes[i] = new Node();
      nodes[i].value = i;
    }
    for (int i = 0; i < n; i++) {
      Node node = nodes[random.nextInt(n)];
      node.a = nodes[random.nextInt(n)];
      node.b = nodes[random.nextInt(n)];
      if (i % 4 == 0) {
        node.payload = i % 8 == 0 ? "s" + i : new long[random.nextInt(4)];
      }
      if (i % 100 == 0) {
        garbage.add(new Object[] {node});
      }
    }
    // Keep the nodes reachable only through the links, from a few roots, so the dominator tree has depth
    Node[] roots = new Node[1000];
    for (int i = 0; i < roots.length; i++) {
      roots[i] = nodes[random.nextInt(n)];
    }
    List<Node> all = new ArrayList<>(n / 2);
    for (int i = 0; i < n; i += 2) {
      all.add(nodes[i]);
    }
    return new Object[] {roots, all};
  }
}

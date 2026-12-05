// How the HL7 validator orders two versions of a resource when it picks one of
// several copies: its own CanonicalResourceManager.compareByResourceVersion,
// called on the pinned jar (ci/validator_pins.py version-order).
//
//   java -cp validator_cli.jar ci/VersionOrder.java < pairs.tsv
//
// Reads "<version>\t<version>" lines (UTF-8, ended by "\n" alone: a version may
// hold "\r" or U+2028) and writes each with the sign (-1, 0, 1) appended, or "x"
// where the validator itself fails on the pair (an exception: it couldn't pick
// between such copies either).
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.lang.reflect.Method;
import org.hl7.fhir.r5.context.CanonicalResourceManager;

public class VersionOrder {
  public static void main(String[] args) throws Exception {
    CanonicalResourceManager<?> manager = new CanonicalResourceManager<>(false, false);
    Method compare = CanonicalResourceManager.class.getDeclaredMethod("compareByResourceVersion", String.class, String.class);
    compare.setAccessible(true);
    String input = new String(System.in.readAllBytes(), StandardCharsets.UTF_8);
    PrintStream out = new PrintStream(System.out, true, "UTF-8");
    for (String line : input.split("\n")) {
      if (line.isEmpty()) {
        continue; // "".split gives [""]: no input, or a blank line
      }
      String[] p = line.split("\t", -1);
      String sign;
      try {
        sign = Integer.toString(Integer.signum((Integer) compare.invoke(manager, p[0], p[1])));
      } catch (java.lang.reflect.InvocationTargetException e) {
        sign = "x";
      }
      out.print(p[0] + "\t" + p[1] + "\t" + sign + "\n");
    }
  }
}

// How the HL7 validator orders two versions of a resource when it picks one of
// several copies: its own CanonicalResourceManager.compareByResourceVersion,
// called on the pinned jar (ci/validator_pins.py version-order).
//
//   java -cp validator_cli.jar ci/VersionOrder.java < pairs.tsv
//
// Reads "<version>\t<version>" lines (UTF-8) and writes each with the sign (-1, 0, 1)
// appended, or "x" where the validator itself fails on the pair (an exception:
// it couldn't pick between such copies either).
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.PrintStream;
import java.lang.reflect.Method;
import org.hl7.fhir.r5.context.CanonicalResourceManager;

public class VersionOrder {
  public static void main(String[] args) throws Exception {
    CanonicalResourceManager<?> manager = new CanonicalResourceManager<>(false, false);
    Method compare = CanonicalResourceManager.class.getDeclaredMethod("compareByResourceVersion", String.class, String.class);
    compare.setAccessible(true);
    BufferedReader in = new BufferedReader(new InputStreamReader(System.in, "UTF-8"));
    PrintStream out = new PrintStream(System.out, true, "UTF-8");
    for (String line; (line = in.readLine()) != null; ) {
      String[] p = line.split("\t", -1);
      String sign;
      try {
        sign = Integer.toString(Integer.signum((Integer) compare.invoke(manager, p[0], p[1])));
      } catch (java.lang.reflect.InvocationTargetException e) {
        sign = "x";
      }
      out.println(p[0] + "\t" + p[1] + "\t" + sign);
    }
  }
}

// Writes crates/pdfc-ua/tests/verapdf-expected.txt from the documents that
// the pdfc-ua test puts into a directory (docs/ACCESSIBILITY.md):
//
//   java -cp 'lib/*' Verdicts.java DIRECTORY > verapdf-expected.txt
import java.io.ByteArrayInputStream;
import java.nio.file.*;
import java.util.TreeSet;
import org.verapdf.gf.foundry.VeraGreenfieldFoundryProvider;
import org.verapdf.pdfa.*;
import org.verapdf.pdfa.flavours.PDFAFlavour;

public class Verdicts {
    public static void main(String[] args) throws Exception {
        java.util.logging.LogManager.getLogManager().reset();
        VeraGreenfieldFoundryProvider.initialise();
        Path directory = Paths.get(args[0]);
        System.out.println("# What veraPDF 1.30.4 finds in each document of `cases`: the clause and the");
        System.out.println("# number of each failed test. All failures of the PDF/UA-2 containment table");
        System.out.println("# (ISO/TS 32005) are written as `Table 5`.");
        for (String name : Files.readAllLines(directory.resolve("names.txt"))) {
            PDFAFlavour flavour = PDFAFlavour.byFlavourId(name.substring(0, 3));
            byte[] pdf = Files.readAllBytes(directory.resolve(name + ".pdf"));
            TreeSet<String> codes = new TreeSet<>();
            try (PDFAParser parser = Foundries.defaultInstance().createParser(new ByteArrayInputStream(pdf), flavour);
                 PDFAValidator validator = Foundries.defaultInstance().createValidator(flavour, false)) {
                for (var rule : validator.validate(parser).getFailedChecks().keySet())
                    codes.add(rule.getClause().startsWith("Table 5") ? "Table 5" : rule.getClause() + "-" + rule.getTestNumber());
            }
            System.out.println((name + ": " + String.join(", ", codes)).strip());
        }
    }
}

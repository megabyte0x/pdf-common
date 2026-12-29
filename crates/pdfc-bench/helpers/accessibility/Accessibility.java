// Times one job of a Java reference inside a warm JVM, for the accessibility
// benchmark:
//
//   java -cp 'lib/*' Accessibility.java MODE OUTPUT WARM_SECONDS SAMPLES INPUT...
//
// Runs the job for WARM_SECONDS so that the JIT compiles it, then SAMPLES
// more times, writes the last result to OUTPUT and prints the median
// seconds per call. A check prints its verdict into OUTPUT.
import com.itextpdf.io.font.PdfEncodings;
import com.itextpdf.kernel.font.PdfFont;
import com.itextpdf.kernel.font.PdfFontFactory;
import com.itextpdf.kernel.geom.PageSize;
import com.itextpdf.kernel.pdf.*;
import com.itextpdf.kernel.pdf.tagging.*;
import com.itextpdf.kernel.utils.PdfMerger;
import com.itextpdf.layout.Document;
import com.itextpdf.layout.element.AreaBreak;
import com.itextpdf.layout.element.Cell;
import com.itextpdf.layout.element.Div;
import com.itextpdf.layout.element.Paragraph;
import com.itextpdf.layout.element.Table;
import com.itextpdf.layout.element.Text;
import com.itextpdf.pdfua.PdfUAConfig;
import com.itextpdf.pdfua.PdfUADocument;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.Callable;
import org.apache.pdfbox.Loader;
import org.apache.pdfbox.io.RandomAccessReadBuffer;
import org.apache.pdfbox.multipdf.PDFMergerUtility;
import org.apache.pdfbox.multipdf.Splitter;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.pdmodel.documentinterchange.logicalstructure.*;
import org.verapdf.gf.foundry.VeraGreenfieldFoundryProvider;
import org.verapdf.pdfa.*;
import org.verapdf.pdfa.flavours.PDFAFlavour;
import org.verapdf.pdfa.results.ValidationResult;

public class Accessibility {
    public static void main(String[] args) throws Exception {
        java.util.logging.LogManager.getLogManager().reset();
        double warm = Double.parseDouble(args[2]);
        int samples = Integer.parseInt(args[3]);
        List<byte[]> in = new ArrayList<>();
        for (int i = 4; i < args.length; i++) in.add(Files.readAllBytes(Paths.get(args[i])));
        Callable<byte[]> job = switch (args[0]) {
            case "check-ua1" -> check(PDFAFlavour.PDFUA_1, in.get(0));
            case "check-ua2" -> check(PDFAFlavour.byFlavourId("ua2"), in.get(0));
            case "merge-pdfbox" -> () -> mergePdfBox(in);
            case "merge-itext" -> () -> mergeIText(in);
            case "extract-pdfbox" -> () -> extractPdfBox(in.get(0));
            case "extract-itext" -> () -> extractIText(in.get(0));
            case "split-pdfbox" -> () -> splitPdfBox(in.get(0));
            case "split-itext" -> () -> splitIText(in.get(0));
            case "walk-pdfbox" -> () -> walkPdfBox(in.get(0));
            case "create-itext" -> () -> createIText(in.get(0), Integer.parseInt(new String(in.get(1)).trim()));
            default -> throw new IllegalArgumentException(args[0]);
        };
        long end = System.nanoTime() + (long) (warm * 1e9);
        do job.call(); while (System.nanoTime() < end);
        long[] times = new long[samples];
        byte[] last = null;
        for (int i = 0; i < samples; i++) {
            long start = System.nanoTime();
            last = job.call();
            times[i] = System.nanoTime() - start;
        }
        Arrays.sort(times);
        Files.write(Paths.get(args[1]), last);
        System.out.println(times[samples / 2] / 1e9);
    }

    static Callable<byte[]> check(PDFAFlavour flavour, byte[] pdf) {
        VeraGreenfieldFoundryProvider.initialise();
        return () -> {
            try (PDFAParser parser = Foundries.defaultInstance().createParser(new ByteArrayInputStream(pdf), flavour);
                 PDFAValidator validator = Foundries.defaultInstance().createValidator(flavour, false)) {
                ValidationResult result = validator.validate(parser);
                return (result.isCompliant() ? "pass" : "fail " + result.getFailedChecks().keySet()).getBytes();
            }
        };
    }

    static byte[] mergePdfBox(List<byte[]> in) throws Exception {
        PDFMergerUtility merger = new PDFMergerUtility();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        for (byte[] pdf : in) merger.addSource(new RandomAccessReadBuffer(pdf));
        merger.setDestinationStream(out);
        merger.mergeDocuments(null);
        return out.toByteArray();
    }

    static byte[] mergeIText(List<byte[]> in) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        PdfDocument target = new PdfDocument(new PdfWriter(out));
        target.setTagged();
        PdfMerger merger = new PdfMerger(target);
        for (byte[] pdf : in) {
            PdfDocument source = new PdfDocument(new PdfReader(new ByteArrayInputStream(pdf)));
            merger.merge(source, 1, source.getNumberOfPages());
            source.close();
        }
        target.close();
        return out.toByteArray();
    }

    // The first half of the pages.
    static byte[] extractPdfBox(byte[] in) throws Exception {
        try (PDDocument source = Loader.loadPDF(in)) {
            Splitter splitter = new Splitter();
            int pages = source.getNumberOfPages() / 2;
            splitter.setStartPage(1);
            splitter.setEndPage(pages);
            splitter.setSplitAtPage(pages);
            try (PDDocument part = splitter.split(source).get(0)) {
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                part.save(out);
                return out.toByteArray();
            }
        }
    }

    static byte[] extractIText(byte[] in) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        PdfDocument source = new PdfDocument(new PdfReader(new ByteArrayInputStream(in)));
        PdfDocument target = new PdfDocument(new PdfWriter(out));
        target.setTagged();
        source.copyPagesTo(1, source.getNumberOfPages() / 2, target);
        target.close();
        source.close();
        return out.toByteArray();
    }

    // Writes one file per page and returns the last.
    static byte[] splitPdfBox(byte[] in) throws Exception {
        byte[] last = null;
        try (PDDocument source = Loader.loadPDF(in)) {
            for (PDDocument part : new Splitter().split(source)) {
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                part.save(out);
                part.close();
                last = out.toByteArray();
            }
        }
        return last;
    }

    static byte[] splitIText(byte[] in) throws Exception {
        byte[] last = null;
        PdfDocument source = new PdfDocument(new PdfReader(new ByteArrayInputStream(in)));
        for (int page = 1; page <= source.getNumberOfPages(); page++) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            PdfDocument target = new PdfDocument(new PdfWriter(out));
            target.setTagged();
            source.copyPagesTo(page, page, target);
            target.close();
            last = out.toByteArray();
        }
        source.close();
        return last;
    }

    // Opens the file and counts its structure elements.
    static byte[] walkPdfBox(byte[] in) throws Exception {
        try (PDDocument document = Loader.loadPDF(in)) {
            PDStructureTreeRoot root = document.getDocumentCatalog().getStructureTreeRoot();
            Deque<PDStructureNode> open = new ArrayDeque<>(List.of(root));
            int count = -1;
            while (!open.isEmpty()) {
                count++;
                for (Object kid : open.pop().getKids()) if (kid instanceof PDStructureNode node) open.push(node);
            }
            return Integer.toString(count).getBytes();
        }
    }

    // The report of src/tagged.rs. iText lays the text out itself.
    static byte[] createIText(byte[] fontFile, int pages) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        PdfUADocument pdf = new PdfUADocument(new PdfWriter(out), new PdfUAConfig(PdfUAConformance.PDF_UA_1, "Report", "en"));
        PdfFont font = PdfFontFactory.createFont(fontFile, PdfEncodings.IDENTITY_H, PdfFontFactory.EmbeddingStrategy.PREFER_EMBEDDED);
        Document document = new Document(pdf, PageSize.A4);
        document.setFont(font).setFontSize(10);
        for (int number = 0; number < pages; number++) {
            if (number > 0) document.add(new AreaBreak());
            Paragraph title = paragraph("Section " + (number + 1)).setFontSize(18).setMargin(0);
            title.getAccessibilityProperties().setRole(number == 0 ? StandardRoles.H1 : StandardRoles.H2);
            document.add(title);
            for (int line = 0; line < 30; line++)
                document.add(paragraph("Paragraph " + line + " of section " + (number + 1)
                        + ": offline tools keep every byte on the device.").setMargin(0));
            Table table = new Table(3);
            for (String name : new String[] {"Region", "Orders", "Returns"}) {
                Cell cell = new Cell().add(bare(name)).setBorder(null).setPadding(0);
                cell.getAccessibilityProperties().addAttributes(scope());
                table.addHeaderCell(cell);
            }
            for (int row = 1; row <= 6; row++)
                for (int column = 0; column < 3; column++) {
                    String text = column == 0 ? "Area " + row : "" + (number * 31 + row * 7 + column * 13) % 997;
                    table.addCell(new Cell().add(bare(text)).setBorder(null).setPadding(0));
                }
            document.add(table);
            Div bar = new Div().setWidth(200).setHeight(30).setBackgroundColor(com.itextpdf.kernel.colors.ColorConstants.BLACK);
            bar.getAccessibilityProperties().setRole(StandardRoles.FIGURE).setAlternateDescription("A bar");
            document.add(bar);
        }
        document.close();
        return out.toByteArray();
    }

    // One element per paragraph and none for its text, as in the report.
    static Paragraph paragraph(String text) {
        Text run = new Text(text);
        run.getAccessibilityProperties().setRole(null);
        return new Paragraph().add(run);
    }

    // Text of a table cell, without an element of its own.
    static Paragraph bare(String text) {
        Paragraph paragraph = paragraph(text).setMargin(0);
        paragraph.getAccessibilityProperties().setRole(null);
        return paragraph;
    }

    static PdfStructureAttributes scope() {
        PdfStructureAttributes attributes = new PdfStructureAttributes("Table");
        attributes.addEnumAttribute("Scope", "Column");
        return attributes;
    }
}

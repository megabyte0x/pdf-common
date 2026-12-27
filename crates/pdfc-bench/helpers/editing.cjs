// Reference pdf-lib 1.17.1 implementations for stamp-text and 4-up imposition.
// Usage: node helpers/editing.cjs <stamp|nup> <input.pdf> <output.pdf> <samples>

const fs = require("node:fs");
const { PDFDocument, StandardFonts } = require("pdf-lib");

const [, , mode, inputPath, outputPath, samplesArg] = process.argv;
const samples = Number(samplesArg) || 5;
const inputBytes = fs.readFileSync(inputPath);

async function runStamp() {
  const doc = await PDFDocument.load(inputBytes);
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (const page of doc.getPages()) {
    page.drawText("CONFIDENTIAL", { x: 72, y: 72, size: 24, font });
  }
  return await doc.save();
}

async function runNup() {
  const src = await PDFDocument.load(inputBytes);
  const dst = await PDFDocument.create();
  const srcPages = src.getPages();
  const embedded = await dst.embedPages(srcPages);
  const sheetW = 595;
  const sheetH = 842;
  const cellW = sheetW / 2;
  const cellH = sheetH / 2;
  for (let i = 0; i < embedded.length; i += 4) {
    const sheet = dst.addPage([sheetW, sheetH]);
    for (let slot = 0; slot < 4 && i + slot < embedded.length; slot++) {
      const col = slot % 2;
      const row = Math.floor(slot / 2);
      const x = col * cellW;
      const y = sheetH - (row + 1) * cellH;
      sheet.drawPage(embedded[i + slot], { x, y, width: cellW, height: cellH });
    }
  }
  return await dst.save();
}

async function main() {
  const fn = mode === "stamp" ? runStamp : mode === "nup" ? runNup : null;
  if (!fn) {
    throw new Error(`unknown mode: ${mode}`);
  }
  // Warm up once.
  let out = await fn();
  const times = [];
  for (let i = 0; i < samples; i++) {
    const start = performance.now();
    out = await fn();
    times.push((performance.now() - start) / 1000);
  }
  fs.writeFileSync(outputPath, out);
  times.sort((a, b) => a - b);
  console.log(times[Math.floor(times.length / 2)]);
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});

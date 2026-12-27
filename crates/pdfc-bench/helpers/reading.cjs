// Load optional Node packages relative to NODE_PATH as well as the helper.
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

async function main() {
  const [, , , mode, count] = process.argv;
  const n = Number(count);
  if (!Number.isInteger(n) || n < 1 || n > 100) throw Error("repeat count");
  const entry = require.resolve("pdfjs-dist/legacy/build/pdf.mjs");
  const pdf = await import(pathToFileURL(entry));
  const loading = pdf.getDocument({
    data: new Uint8Array(fs.readFileSync(0)),
    standardFontDataUrl: path.resolve(path.dirname(entry), "../../standard_fonts") + path.sep,
    useSystemFonts: false, verbosity: 0,
  });
  const doc = await loading.promise;
  const page = await doc.getPage(1);
  const viewport = page.getViewport({scale: 1});
  const factory = doc.canvasFactory;
  const op = mode === "text" ? () => page.getTextContent() : async () => {
    const surface = factory.create(viewport.width, viewport.height);
    await page.render({ canvasContext: surface.context, viewport,
      annotationMode: pdf.AnnotationMode.DISABLE }).promise;
    return surface;
  };
  for (let i = 0; i < 3; ++i) await op();
  const samples = [];
  let result;
  for (let i = 0; i < 5; ++i) {
    const start = performance.now();
    for (let j = 0; j < n; ++j) result = await op();
    samples.push((performance.now() - start) / (1000 * n));
  }
  let payload, x = 0, y = 0;
  if (mode === "text") {
    [x, y] = result.items[0].transform.slice(4);
    payload = Buffer.from(result.items.map(item => item.str + (item.hasEOL ? "\n" : "")).join(""));
  } else {
    const {width, height} = result.canvas;
    if (width !== 595 || height !== 842) throw Error("viewport");
    const rgba = result.context.getImageData(0, 0, width, height).data;
    payload = Buffer.alloc(width * height * 3);
    for (let i = 0, j = 0; i < rgba.length; i += 4)
      for (let k = 0; k < 3; ++k) payload[j++] = rgba[i+k];
  }
  process.stdout.write(samples.sort((a,b) => a-b)[2] + " " + x + " " + y + "\n");
  process.stdout.write(payload);
  await loading.destroy();
}
main().catch(error => { console.error(error); process.exitCode = 1; });

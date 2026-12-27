// Builds the benchmark decks with pptxgenjs (the library pdfc-pptx
// replaces) and reports the time per deck, measured inside Node so that
// interpreter start-up is excluded.
//
// usage: node pptxgenjs_bench.js <pptxgenjs module dir> <assets dir> <deck> <iterations> [out.pptx]
//   deck: text | media | table
//   assets dir holds image.png and image.jpg (written by the Rust side).
// prints: ms_per_deck <milliseconds>
'use strict';
const fs = require('fs');
const path = require('path');

const [moduleDir, assetsDir, deck, iterationsArg, outFile] = process.argv.slice(2);
const PptxGenJS = require(moduleDir);
const iterations = Math.max(1, parseInt(iterationsArg, 10) || 1);
const b64 = (file, mime) => `${mime};base64,` + fs.readFileSync(path.join(assetsDir, file)).toString('base64');
const PNG = b64('image.png', 'image/png');
const JPEG = b64('image.jpg', 'image/jpeg');

function textDeck(pptx) {
  for (let i = 0; i < 50; i++) {
    const s = pptx.addSlide();
    s.addText(`Slide ${i + 1}: Quarterly update`, {
      x: 0.5, y: 0.3, w: 9, h: 0.8, fontSize: 32, bold: true, color: '203864', fontFace: 'Arial',
    });
    const runs = [];
    for (let k = 0; k < 5; k++) {
      runs.push({ text: `Point ${k + 1}: `, options: { bold: true, bullet: true } });
      runs.push({ text: `revenue grew ${(i * 7 + k * 3) % 40}% in region ${k}`, options: { color: '404040' } });
      runs.push({ text: ' (note)', options: { italic: true, breakLine: true } });
    }
    s.addText(runs, { x: 0.5, y: 1.3, w: 9, h: 3.5, fontSize: 18, valign: 'top' });
    s.addText('Confidential — internal use', { x: 0.5, y: 5.0, w: 6, h: 0.4, fontSize: 10, color: '808080' });
    s.addNotes(`Speaker notes for slide ${i + 1}`);
    s.slideNumber = { x: 9.0, y: 5.1, fontSize: 10 };
  }
}

const SHAPES = ['rect', 'ellipse', 'roundRect', 'triangle', 'rightArrow', 'star5'];
const FILLS = ['4472C4', 'ED7D31', 'A5A5A5', 'FFC000', '5B9BD5', '70AD47'];

function mediaDeck(pptx) {
  for (let i = 0; i < 20; i++) {
    const s = pptx.addSlide();
    s.addImage({ data: PNG, x: 0.4, y: 0.4, w: 3, h: 3 });
    s.addImage({ data: JPEG, x: 3.6, y: 0.4, w: 3, h: 2.25 });
    for (let j = 0; j < 6; j++) {
      s.addText(`S${j + 1}`, {
        shape: SHAPES[j], x: 0.4 + j * 1.55, y: 3.8, w: 1.4, h: 1.2,
        fill: { color: FILLS[j] }, line: { color: '333333', width: 1 },
        fontSize: 12, color: 'FFFFFF', align: 'center', valign: 'middle', rotate: j * 10,
      });
    }
    s.addShape('line', { x: 6.8, y: 0.5, w: 2.8, h: 0, line: { color: 'FF0000', width: 2, endArrowType: 'triangle' } });
    s.addText(`Figure ${i + 1}`, { x: 6.8, y: 1.0, w: 2.8, h: 2, fontSize: 14 });
  }
}

function tableDeck(pptx) {
  const s = pptx.addSlide();
  s.addText('Inventory', { x: 0.5, y: 0.2, w: 9, h: 0.5, fontSize: 24, bold: true });
  const head = { bold: true, fill: { color: '203864' }, color: 'FFFFFF' };
  const rows = [[
    { text: '#', options: head }, { text: 'Product', options: head }, { text: 'Category', options: head },
    { text: 'Stock', options: head }, { text: 'Margin', options: head },
  ]];
  for (let r = 0; r < 500; r++) {
    rows.push([`${r}`, `Product ${r}`, `Category ${r % 7}`, `${(r * 37) % 1000}`, `${(r * 13) % 100}%`]);
  }
  s.addTable(rows, {
    x: 0.5, y: 0.9, w: 9, colW: [1, 3, 2, 1.5, 1.5], rowH: 0.25, fontSize: 10,
    border: { type: 'solid', pt: 1, color: '999999' },
    autoPage: true, autoPageRepeatHeader: true, autoPageHeaderRows: 1,
    autoPageSlideStartY: 0.9, margin: 0.05,
  });
}

const DECKS = { text: textDeck, media: mediaDeck, table: tableDeck };

async function build() {
  const pptx = new PptxGenJS();
  pptx.layout = 'LAYOUT_16x9';
  pptx.title = 'Benchmark deck';
  pptx.author = 'pdf-common';
  DECKS[deck](pptx);
  // DEFLATE, like pdfc-pptx's default. (`write` ignores `compression` when
  // an `outputType` is given; `stream` returns a Node buffer and honours it.)
  return pptx.stream({ compression: true });
}

(async () => {
  if (!DECKS[deck]) throw new Error(`unknown deck ${deck}`);
  const first = await build(); // warm-up, and the file for parity checks
  if (outFile) fs.writeFileSync(outFile, first);
  const start = process.hrtime.bigint();
  for (let k = 0; k < iterations; k++) await build();
  const ns = Number(process.hrtime.bigint() - start);
  console.log(`ms_per_deck ${ns / iterations / 1e6}`);
})().catch((e) => { console.error(e); process.exit(1); });

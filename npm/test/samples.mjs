// The PDFs that the tests use: one written here object by object, and files
// of the repository that other programs made.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const root = dirname(dirname(dirname(fileURLToPath(import.meta.url))));

const signed = join(root, 'crates', 'pdfc-sign', 'tests', 'data');
export const certified = () => readFileSync(join(signed, 'certified.pdf'));
/** One page with pictures and a drawing, 700 KB. */
export const picture = () => readFileSync(join(root, 'site', 'media', 'page', 'sample.pdf'));

/** Puts objects, numbered from 1, into a PDF file. The first is the catalog. */
function pdfOf(objects) {
  let file = '%PDF-1.7\n';
  const offsets = objects.map((object, i) => {
    const at = file.length;
    file += `${i + 1} 0 obj\n${object}\nendobj\n`;
    return at;
  });
  const table = file.length;
  const lines = offsets.map((at) => `${String(at).padStart(10, '0')} 00000 n \n`);
  file += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${lines.join('')}`;
  file += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${table}\n%%EOF\n`;
  return new TextEncoder().encode(file);
}

const stream = (content, dict = '') =>
  `<< ${dict} /Length ${content.length} >>\nstream\n${content}\nendstream`;

/** Pages of 300 by 400 points. Each says "Page n of <title>", and has a red square at its top left. */
export function pages(count, title = 'this file') {
  const kids = Array.from({ length: count }, (_, i) => `${4 + 2 * i} 0 R`).join(' ');
  return pdfOf([
    '<< /Type /Catalog /Pages 2 0 R >>',
    `<< /Type /Pages /Count ${count} /Kids [${kids}] >>`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
    ...Array.from({ length: count }, (_, i) => [
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents ${5 + 2 * i} 0 R /Resources << /Font << /F 3 0 R >> >> >>`,
      stream(`1 0 0 rg 0 350 50 50 re f 0 g BT /F 18 Tf 40 200 Td (Page ${i + 1} of ${title}) Tj ET`),
    ]).flat(),
  ]);
}

/** A page whose content holds the next one, 3,000 times over: forms, groups, patterns or soft masks. */
export function deep(kind) {
  const group = '/Group << /S /Transparency /I true >>';
  const drawing = '/Type /XObject /Subtype /Form /BBox [0 0 100 100]';
  const [dict, entry, show] = {
    forms: [drawing, (next) => `/XObject << /X ${next} 0 R >>`, '1 0 0 rg 0 0 100 100 re f /X Do'],
    groups: [`${drawing} ${group}`, (next) => `/XObject << /X ${next} 0 R >>`, '1 0 0 rg 0 0 100 100 re f /X Do'],
    patterns: [
      '/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 /YStep 100',
      (next) => `/Pattern << /X ${next} 0 R >>`,
      '/Pattern cs /X scn 0 0 100 100 re f',
    ],
    masks: [
      `${drawing} ${group}`,
      (next) => `/ExtGState << /X << /SMask << /S /Luminosity /G ${next} 0 R >> >> >>`,
      '/X gs 1 0 0 rg 0 0 100 100 re f',
    ],
  }[kind];
  return pdfOf([
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Count 1 /Kids [3 0 R] >>',
    `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << ${entry(5)} >> >>`,
    stream(show),
    ...Array.from({ length: 3000 }, (_, i) =>
      i === 2999 ? stream('1 0 0 rg 0 0 100 100 re f', dict) : stream(show, `${dict} /Resources << ${entry(i + 6)} >>`),
    ),
  ]);
}

/** A page with a text field, a check box, two radio buttons and a list. */
export function form() {
  const widget = (rect, rest) =>
    `<< /Type /Annot /Subtype /Widget /P 4 0 R /Rect [${rect}] /F 4 ${rest} >>`;
  const box = '/Type /XObject /Subtype /Form /BBox [0 0 20 20]';
  return pdfOf([
    '<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R 7 0 R 10 0 R] /DR << /Font << /Helv 3 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>',
    '<< /Type /Pages /Count 1 /Kids [4 0 R] >>',
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> /Annots [5 0 R 6 0 R 8 0 R 9 0 R 10 0 R] >>',
    widget('20 340 280 360', '/FT /Tx /T (name) /MaxLen 20 /Ff 2 /DA (/Helv 12 Tf 0 g)'),
    widget('20 300 40 320', '/FT /Btn /T (agree) /V /Off /AS /Off /AP << /N << /Ja 11 0 R /Off 12 0 R >> >>'),
    '<< /FT /Btn /Ff 32768 /T (size) /Kids [8 0 R 9 0 R] >>',
    widget('20 260 40 280', '/Parent 7 0 R /AS /Off /AP << /N << /small 11 0 R /Off 12 0 R >> >>'),
    widget('60 260 80 280', '/Parent 7 0 R /AS /Off /AP << /N << /large 11 0 R /Off 12 0 R >> >>'),
    widget('20 220 120 240', '/FT /Ch /Ff 131072 /T (city) /Opt [[(hn) (Hanoi)] [(sg) (Saigon)]] /DA (/Helv 12 Tf 0 g)'),
    stream('0 0 20 20 re f', box),
    stream('0 0 20 20 re S', box),
  ]);
}

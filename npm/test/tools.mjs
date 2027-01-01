// Other PDF programs, which look at what this package wrote.
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const folder = mkdtempSync(join(tmpdir(), 'pdf-common-out-'));
let files = 0;

export function save(pdf, kind = 'pdf') {
  const file = join(folder, `${files++}.${kind}`);
  writeFileSync(file, pdf);
  return file;
}

const run = (program, ...args) => execFileSync(program, args, { encoding: 'utf8' });

/** qpdf finds no fault with the file. Returns how many pages it counts. */
export function qpdfPages(pdf, password = '') {
  const file = save(pdf);
  const check = spawnSync('qpdf', [`--password=${password}`, '--check', file], { encoding: 'utf8' });
  assert.equal(check.status, 0, check.stdout + check.stderr + check.error);
  return Number(run('qpdf', `--password=${password}`, '--show-npages', file));
}

/** The text that Poppler reads on each page. */
export function popplerText(pdf) {
  const pages = run('pdftotext', '-layout', save(pdf), '-').split('\f');
  return pages.slice(0, -1).map((text) => text.trim());
}

/** The size and rotation that Poppler sees on a page, and the crop box. */
export function popplerPage(pdf, page = 1) {
  const text = run('pdfinfo', '-box', '-f', String(page), '-l', String(page), save(pdf));
  const numbers = (name) =>
    (new RegExp(`${name}:\\s+(.*)`).exec(text)?.[1] ?? '').match(/-?[\d.]+/g)?.map(Number);
  return { size: numbers('size')?.slice(0, 2), rotation: numbers('rot')?.[0], crop: numbers('CropBox') };
}

/** A page as MuPDF draws it: red, green and blue of each pixel at 72 dpi. */
export function mupdfPixels(pdf, page = 1) {
  const out = join(folder, `${files++}.ppm`);
  run('mutool', 'draw', '-q', '-r', '72', '-o', out, save(pdf), String(page));
  const file = readFileSync(out);
  const [header, width, height] = /^P6\s+(\d+)\s+(\d+)\s+255\s/.exec(file.toString('latin1', 0, 40));
  return { width: Number(width), height: Number(height), rgb: file.subarray(header.length) };
}

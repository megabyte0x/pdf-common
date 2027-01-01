// Fails when a part of the built package is larger than `size-budget.json`
// allows. The budget is about 5% above what the parts came to when it was
// last set: raise it on purpose, in the pull request that needs it.
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { PARTS } from './build.mjs';

const npm = dirname(dirname(fileURLToPath(import.meta.url)));
const dist = join(npm, 'build', 'package', 'dist');
const budget = JSON.parse(readFileSync(join(npm, 'size-budget.json'), 'utf8'));

const files = Object.fromEntries(PARTS.map((part) => [part, [`${part}.wasm`]]));
files.scripts = readdirSync(dist).filter((name) => name.endsWith('.js'));

let over = false;
console.log('part       bytes       budget      gzip        budget');
for (const [part, names] of Object.entries(files)) {
  const parts = names.map((name) => readFileSync(join(dist, name)));
  const size = {
    bytes: parts.reduce((sum, file) => sum + file.length, 0),
    gzip: parts.reduce((sum, file) => sum + gzipSync(file, { level: 9 }).length, 0),
  };
  const cells = ['bytes', 'gzip'].flatMap((kind) => [size[kind], budget[part][kind]]);
  const tooLarge = size.bytes > budget[part].bytes || size.gzip > budget[part].gzip;
  over ||= tooLarge;
  const row = [part.padEnd(9), ...cells.map((cell) => String(cell).padEnd(10))].join('  ');
  console.log(`${row}${tooLarge ? '  OVER' : ''}`);
}
if (over) {
  console.error('\nA part is over its budget in npm/size-budget.json.');
  process.exit(1);
}

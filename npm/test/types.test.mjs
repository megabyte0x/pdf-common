import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { install } from './package.mjs';
import { root } from './samples.mjs';

const modules = join(root, 'npm', 'node_modules');
const tsc = join(modules, 'typescript', 'bin', 'tsc');

const program = `
import { type FormField, PdfcError, type PdfInfo, getInfo, openViewer, sign, split } from 'pdf-common';
import { merge } from 'pdf-common/pages';
import { extractText } from 'pdf-common/text';

export async function all(pdf: Uint8Array, buffer: ArrayBuffer): Promise<PdfInfo> {
  const merged: Uint8Array = await merge([pdf, buffer], { removeSignatures: true });
  const parts: Uint8Array[] = await split(merged, { ranges: ['1-2', [3]] });
  // @ts-expect-error: it says how to split, or nothing happens.
  await split(merged, {});
  // @ts-expect-error: a signer alone doesn't say how it signs.
  await sign(pdf, { certificate: '', signer: () => pdf });
  const viewer = await openViewer(pdf);
  const { data } = await viewer.render(1, { scale: 2 });
  const pages: string[] = (await extractText(pdf)).map((page) => page.text);
  const type: FormField['type'] = 'checkbox';
  try {
    return await getInfo(parts[0] ?? merged);
  } catch (error) {
    if (error instanceof PdfcError && error.code === 'password') return getInfo(pdf);
    throw new Error(type + data.length + pages.length);
  }
}
`;
const browser = `${program}
export async function here(file: File, key: CryptoKey, certificate: string) {
  const signed = await sign(await file.arrayBuffer(), { certificate, key });
  const { width, height, data } = await (await openViewer(signed)).render(1);
  const canvas = new OffscreenCanvas(width, height);
  canvas.getContext('2d')?.putImageData(new ImageData(data, width), 0, 0);
  return new Blob([signed], { type: 'application/pdf' });
}
`;

const setups = {
  'a bundler for browsers': { file: 'app.ts', program: browser, module: 'ESNext', moduleResolution: 'bundler', lib: ['ES2022', 'DOM'] },
  'ES modules in Node.js': { file: 'app.mts', program, module: 'Node16', lib: ['ES2022'], types: ['node'] },
  'CommonJS in Node.js': { file: 'app.cts', program, module: 'Node16', lib: ['ES2022'], types: ['node'] },
};

for (const [name, { file, program, ...options }] of Object.entries(setups)) {
  test(`the types fit ${name}`, () => {
    const folder = install();
    mkdirSync(join(folder, 'node_modules', '@types'), { recursive: true });
    for (const needed of ['@types/node', 'undici-types']) {
      cpSync(join(modules, needed), join(folder, 'node_modules', needed), { recursive: true });
    }
    writeFileSync(join(folder, file), program);
    const compilerOptions = { target: 'ES2022', strict: true, noEmit: true, skipLibCheck: false, types: [], ...options };
    writeFileSync(join(folder, 'tsconfig.json'), JSON.stringify({ compilerOptions, files: [file] }));
    try {
      execFileSync(process.execPath, [tsc, '-p', folder], { encoding: 'utf8' });
    } catch (error) {
      throw new Error(error.stdout);
    }
  });
}

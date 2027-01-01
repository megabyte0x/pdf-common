import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createSign, webcrypto } from 'node:crypto';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { describe, test } from 'node:test';
import { digest, runJobs } from './jobs.js';
import { install } from './package.mjs';
import { certified, deep, form, pages, picture } from './samples.mjs';
import { mupdfPixels, popplerPage, popplerText, qpdfPages, save } from './tools.mjs';

const folder = install();
writeFileSync(join(folder, 'esm.mjs'), "export * from 'pdf-common';\n");
writeFileSync(join(folder, 'cjs.cjs'), "module.exports = require('pdf-common');\n");
const esm = await import(pathToFileURL(join(folder, 'esm.mjs')));
const cjs = createRequire(import.meta.url)(join(folder, 'cjs.cjs'));

const red = (rgb, i) => rgb[i] > 200 && rgb[i + 1] < 60 && rgb[i + 2] < 60;
const fails = (code, message = /./) => (error) =>
  error.name === 'PdfcError' && error.code === code && message.test(error.message);

test('the package says what it is', () => {
  const about = createRequire(join(folder, 'x.js'))('pdf-common/package.json');
  assert.equal(about.name, 'pdf-common');
  assert.match(about.version, /^\d+\.\d+\.\d+/);
  assert.equal(about.dependencies, undefined);
  assert.equal(about.scripts, undefined);
});

test('require and import give the same results', async () => {
  const samples = { pages: pages(3), form: form(), picture: picture(), patterns: deep('patterns'), masks: deep('masks') };
  assert.equal(await digest(await runJobs(esm, samples)), await digest(await runJobs(cjs, samples)));
});

test('each group also comes alone', async () => {
  const groups = {
    pages: ['merge', 'decrypt', 'fillForm'],
    text: ['extractText'],
    compress: ['compress'],
    render: ['openViewer', 'renderPage'],
    sign: ['sign'],
  };
  for (const [group, names] of Object.entries(groups)) {
    const file = join(folder, `${group}.mjs`);
    writeFileSync(file, `export * from 'pdf-common/${group}';\n`);
    const alone = await import(pathToFileURL(file));
    const required = createRequire(file)(`pdf-common/${group}`);
    for (const name of [...names, 'PdfcError', 'useWasm']) {
      assert.equal(alone[name], esm[name]);
      assert.equal(required[name], cjs[name]);
    }
  }
});

for (const [kind, api] of Object.entries({ esm, cjs })) {
  describe(`with ${kind}`, () => {
    test('reads what a PDF is', async () => {
      const info = await api.getInfo(pages(3));
      assert.equal(info.pageCount, 3);
      assert.deepEqual(info.pages[2], { width: 300, height: 400, rotation: 0 });
      assert.deepEqual([info.encrypted, info.signed], [false, false]);
      assert.equal((await api.getInfo(certified())).signed, true);
      // An ArrayBuffer, and a view of a part of a larger one.
      const bytes = pages(2);
      assert.equal((await api.getInfo(bytes.buffer.slice(0))).pageCount, 2);
      const larger = new Uint8Array(bytes.length + 20);
      larger.set(bytes, 7);
      assert.equal((await api.getInfo(larger.subarray(7, 7 + bytes.length))).pageCount, 2);
    });

    test('tells what takes up the space', async () => {
      const size = await api.analyzeSize(picture());
      assert.equal(size.pageCount, 1);
      assert.ok(size.images + size.fonts + size.pageContent + size.other > 600_000);
    });

    test('merges', async () => {
      const merged = await api.merge([pages(2, 'the first'), pages(1, 'the second'), picture()]);
      assert.equal(qpdfPages(merged), 4);
      const text = popplerText(merged);
      assert.deepEqual(text.slice(0, 3), ['Page 1 of the first', 'Page 2 of the first', 'Page 1 of the second']);
    });

    test('splits', async () => {
      const every = await api.split(pages(5), { every: 2 });
      assert.deepEqual(every.map((part) => qpdfPages(part)), [2, 2, 1]);
      const ranges = await api.split(pages(5), { ranges: ['4-end', [2], 'odd'] });
      assert.deepEqual(ranges.map(popplerText), [
        ['Page 4 of this file', 'Page 5 of this file'],
        ['Page 2 of this file'],
        ['Page 1 of this file', 'Page 3 of this file', 'Page 5 of this file'],
      ]);
    });

    test('takes pages out in any order', async () => {
      const some = await api.extractPages(pages(5), [5, 1, 2, 3, 1]);
      assert.equal(qpdfPages(some), 5);
      assert.deepEqual(popplerText(some).map((text) => text[5]), ['5', '1', '2', '3', '1']);
    });

    test('rotates', async () => {
      const turned = await api.rotate(pages(2), { by: -90, pages: [2] });
      assert.equal(qpdfPages(turned), 2);
      assert.equal(popplerPage(turned, 1).rotation, 0);
      assert.equal(popplerPage(turned, 2).rotation, 270);
      const upright = await api.rotate(turned, { to: 0 });
      assert.equal(popplerPage(upright, 2).rotation, 0);
    });

    test('crops and scales', async () => {
      const cropped = await api.crop(pages(1), { box: [0, 300, 100, 400] });
      qpdfPages(cropped);
      assert.deepEqual(popplerPage(cropped).crop, [0, 300, 100, 400]);
      const double = await api.scale(pages(1), { by: 2 });
      qpdfPages(double);
      assert.deepEqual(popplerPage(double).size, [600, 800]);
      const fitted = await api.scale(pages(1), { toFit: [200, 200] });
      assert.deepEqual(popplerPage(fitted).size, [200, 200]);
      // 300 by 400 is now 150 by 200 in the middle, so the red square
      // starts at 25.
      const { rgb } = mupdfPixels(fitted);
      assert.ok(red(rgb, (5 * 200 + 30) * 3) && !red(rgb, (5 * 200 + 20) * 3));
    });

    test('fills in forms', async () => {
      const fields = await api.getFormFields(form());
      assert.deepEqual(fields.map(({ name, type }) => [name, type]), [
        ['name', 'text'],
        ['agree', 'checkbox'],
        ['size', 'radio'],
        ['city', 'choice'],
      ]);
      assert.deepEqual(
        [fields[0].required, fields[0].maxLength, fields[0].places],
        [true, 20, [{ page: 1, box: [20, 340, 280, 360] }]],
      );
      assert.deepEqual(fields[3].options, [
        { value: 'hn', label: 'Hanoi' },
        { value: 'sg', label: 'Saigon' },
      ]);
      const values = { name: 'Maya Stone', agree: true, size: 'large', city: 'hn' };
      const filled = await api.fillForm(form(), values);
      assert.equal(qpdfPages(filled.pdf), 1);
      assert.equal(filled.missingCharacters, 0);
      assert.deepEqual(popplerText(filled.pdf)[0].split(/\s{2,}/), ['Maya Stone', 'Hanoi']);
      const read = await api.getFormFields(filled.pdf);
      assert.deepEqual(read.map((field) => field.value), ['Maya Stone', 'Ja', 'large', ['hn']]);
      // The check box and the second radio button are drawn in black.
      const { rgb, width } = mupdfPixels(filled.pdf);
      const dark = (x, y) => rgb[(y * width + x) * 3] < 50;
      assert.deepEqual([dark(30, 90), dark(30, 130), dark(70, 130)], [true, false, true]);
      const emptied = await api.fillForm(filled.pdf, { name: null, agree: false });
      const again = await api.getFormFields(emptied.pdf);
      assert.deepEqual([again[0].value, again[1].value], [null, 'Off']);
      const foreign = await api.fillForm(form(), { name: 'Мая' });
      assert.equal(foreign.missingCharacters, 3);
      assert.equal((await api.getFormFields(foreign.pdf))[0].value, 'Мая');
    });

    test('refuses what a form does not take', async () => {
      await assert.rejects(api.fillForm(form(), { nobody: 'x' }), fails('invalid', /nobody/));
      await assert.rejects(api.fillForm(form(), { city: 'hue' }), fails('invalid', /city/));
      await assert.rejects(api.fillForm(form(), { name: true }), fails('invalid', /check box/));
      await assert.rejects(api.fillForm(form(), { name: 'x'.repeat(21) }), fails('invalid', /longer/));
      await assert.rejects(api.fillForm(form(), { name: 7 }), fails('invalid', /string/));
    });

    test('encrypts and decrypts', async () => {
      const options = { userPassword: 'mở ra', ownerPassword: 'chủ', permissions: { print: false } };
      const locked = await api.encrypt(pages(2), options);
      assert.equal(qpdfPages(locked, 'mở ra'), 2);
      assert.equal(qpdfPages(locked, 'chủ'), 2);
      const about = execFileSync('pdfinfo', ['-upw', 'mở ra', save(locked)], { encoding: 'utf8' });
      assert.match(about, /Encrypted:\s+yes \(print:no copy:yes change:yes addNotes:yes algorithm:AES-256\)/);
      // Never the same key or salt twice.
      assert.notDeepEqual(await api.encrypt(pages(2), options), locked);
      await assert.rejects(api.getInfo(locked), fails('password'));
      await assert.rejects(api.merge([pages(1), locked]), fails('password', /^PDF 2: /));
      await assert.rejects(api.decrypt(locked, 'else'), fails('password', /wrong/));
      await assert.rejects(api.encrypt(pages(1), {}), fails('invalid', /no password/));
      const opened = await api.decrypt(locked, 'mở ra');
      assert.equal(qpdfPages(opened), 2);
      assert.equal(popplerText(opened)[1], 'Page 2 of this file');
      // What qpdf locks opens here too.
      const theirs = save(new Uint8Array());
      execFileSync('qpdf', ['--encrypt', 'a', 'b', '256', '--', save(pages(1)), theirs]);
      assert.equal(qpdfPages(await api.decrypt(readFileSync(theirs), 'b')), 1);
    });

    test('reads text', async () => {
      const text = await api.extractText(pages(3), { pages: 'reverse' });
      assert.deepEqual(text.map(({ page, error }) => [page, error]), [[3, null], [2, null], [1, null]]);
      assert.deepEqual(text.map((page) => page.text.trim()), popplerText(pages(3)).reverse());
    });

    test('compresses', async () => {
      const original = picture();
      const lossless = await api.compress(original);
      assert.ok(lossless.length <= original.length);
      assert.equal(qpdfPages(lossless), 1);
      assert.deepEqual(mupdfPixels(lossless).rgb, mupdfPixels(original).rgb);
      const small = await api.compress(original, { images: { dpi: 72, quality: 50 } });
      assert.equal(qpdfPages(small), 1);
      assert.ok(small.length < original.length / 2, `${small.length} of ${original.length}`);
    });

    test('draws pages', async () => {
      const viewer = await api.openViewer(pages(3));
      assert.equal(viewer.pageCount, 3);
      const { width, height, data } = await viewer.render(3, { scale: 2 });
      assert.deepEqual([width, height, data.length], [600, 800, 600 * 800 * 4]);
      assert.deepEqual([...data.subarray(0, 4)], [255, 0, 0, 255]);
      assert.deepEqual([...data.subarray(-4)], [255, 255, 255, 255]);
      await assert.rejects(viewer.render(4), fails('invalid', /page/));
      await assert.rejects(viewer.render(1, { scale: 1e6 }), fails('limit'));
      await assert.rejects(viewer.render(1, { scale: 0 }), fails('invalid'));
      viewer.close();
      await assert.rejects(viewer.render(1), fails('invalid', /closed/));
      // About the picture that MuPDF draws.
      const theirs = mupdfPixels(picture());
      const ours = await api.renderPage(picture(), 1);
      assert.deepEqual([ours.width, ours.height], [theirs.width, theirs.height]);
      let off = 0;
      for (let i = 0; i < theirs.rgb.length; i++) {
        off += Math.abs(theirs.rgb[i] - ours.data[Math.floor(i / 3) * 4 + (i % 3)]);
      }
      assert.ok(off / theirs.rgb.length < 4, `${off / theirs.rgb.length} levels off`);
      const png = await api.renderPagePng(pages(1), 1);
      assert.match(execFileSync('file', [save(png, 'png')], { encoding: 'utf8' }), /PNG image data, 300 x 400/);
    });

    test('keeps signatures whole', async () => {
      for (const change of [
        (pdf, options) => api.rotate(pdf, { by: 90, ...options }),
        (pdf, options) => api.merge([pdf, pages(1)], options),
        (pdf, options) => api.extractPages(pdf, [1], options),
        (pdf, options) => api.encrypt(pdf, { userPassword: 'a', ...options }),
      ]) {
        await assert.rejects(change(certified()), fails('unsupported', /signed/));
        await change(certified(), { removeSignatures: true });
      }
    });

    test('goes on after damaged and hostile files', async () => {
      await assert.rejects(api.getInfo(new Uint8Array()), fails('invalid'));
      await assert.rejects(api.openViewer(new Uint8Array(100)), fails('invalid'));
      await assert.rejects(api.getInfo('file.pdf'), fails('invalid', /Uint8Array/));
      await assert.rejects(api.extractPages(pages(1), []), fails('invalid', /no pages/));
      await assert.rejects(api.extractPages(pages(1), [0]), fails('invalid', /from 1/));
      await assert.rejects(api.extractPages(pages(1), '2'), fails('invalid'));
      // Errors are fine, and so are results. A crash is neither.
      let seed = 1;
      const random = (below) => (seed = (seed * 48271) % 2147483647) % below;
      for (const sample of [pages(2), form(), certified()]) {
        for (let round = 0; round < 150; round++) {
          const broken = Uint8Array.from(sample);
          for (let i = 0; i <= round % 8; i++) broken[random(broken.length)] = random(256);
          const cut = round % 5 === 0 ? broken.subarray(0, random(broken.length)) : broken;
          for (const job of [
            () => api.getInfo(cut),
            () => api.merge([cut, cut]),
            () => api.split(cut, { every: 1 }),
            () => api.scale(cut, { by: 2, removeSignatures: true }),
            () => api.getFormFields(cut),
            () => api.extractText(cut),
            () => api.compress(cut, { images: { dpi: 100 } }),
            () => api.renderPage(cut, 1),
          ]) {
            await job().catch((error) => {
              if (error.name !== 'PdfcError' || error.code === 'crashed') throw error;
            });
          }
        }
      }
      assert.equal((await api.getInfo(pages(1))).pageCount, 1);
    });

    test('leaves out what is nested too deep', async () => {
      for (const kind of ['forms', 'groups', 'patterns', 'masks']) {
        const { data } = await api.renderPage(deep(kind), 1);
        if (kind === 'forms' || kind === 'groups') assert.deepEqual([...data.subarray(0, 4)], [255, 0, 0, 255]);
        assert.equal((await api.extractText(deep(kind))).length, 1);
        await api.compress(deep(kind));
        assert.equal((await api.getInfo(await api.merge([deep(kind), deep(kind)]))).pageCount, 2);
      }
    });
  });
}

describe('signing', () => {
  const keys = mkdtempSync(join(tmpdir(), 'pdf-common-keys-'));
  const openssl = (...args) => execFileSync('openssl', args, { cwd: keys, stdio: 'pipe' });
  const subject = ['-subj', '/CN=Maya Stone', '-days', '30', '-nodes'];

  /** What Poppler says about the signatures of a file. */
  const pdfsig = (pdf) => execFileSync('pdfsig', ['-nocert', save(pdf)], { encoding: 'utf8' });

  async function importKey(name, algorithm) {
    openssl('pkcs8', '-topk8', '-nocrypt', '-in', `${name}.pem`, '-outform', 'DER', '-out', `${name}.der`);
    return webcrypto.subtle.importKey('pkcs8', readFileSync(join(keys, `${name}.der`)), algorithm, false, ['sign']);
  }

  test('with keys of the Web Crypto API', async () => {
    const kinds = {
      rsa: [['-newkey', 'rsa:2048'], { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' }],
      p256: [['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256'], { name: 'ECDSA', namedCurve: 'P-256' }],
      p384: [['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-384'], { name: 'ECDSA', namedCurve: 'P-384' }],
      // Its numbers are long enough for a length of two bytes in DER.
      p521: [['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-521'], { name: 'ECDSA', namedCurve: 'P-521' }],
    };
    for (const [name, [newkey, algorithm]] of Object.entries(kinds)) {
      openssl('req', '-x509', ...newkey, '-keyout', `${name}.pem`, '-out', `${name}.crt`, ...subject);
      const certificate = readFileSync(join(keys, `${name}.crt`), 'utf8');
      const key = await importKey(name, algorithm);
      const time = new Date('2027-01-01T06:00:00Z');
      const visible = { page: 2, box: [40, 40, 240, 100] };
      const signed = await esm.sign(pages(2), { certificate, key, name: 'Maya Stone', reason: 'Approved', time, visible });
      assert.equal(qpdfPages(signed), 2);
      assert.match(pdfsig(signed), /Signature is Valid/, name);
      assert.match(pdfsig(signed), /Total document signed/, name);
      assert.match(popplerText(signed)[1], /Digitally signed by Maya Stone/);
      assert.equal((await esm.getInfo(signed)).signed, true);
      // A second signature leaves the first one whole.
      const twice = await cjs.sign(signed, { certificate, key, field: 'Second' });
      assert.equal(pdfsig(twice).match(/Signature is Valid/g)?.length, 2, name);
    }
  });

  test('with a signer somewhere else', async () => {
    openssl('req', '-x509', '-newkey', 'rsa:2048', '-keyout', 'far.pem', '-out', 'far.crt', '-outform', 'DER', ...subject);
    const certificate = readFileSync(join(keys, 'far.crt'));
    const pem = readFileSync(join(keys, 'far.pem'));
    const algorithm = { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-512' };
    const signer = async (bytes) => createSign('sha512').update(bytes).sign(pem);
    const signed = await esm.sign(pages(1), { certificate, signer, algorithm });
    assert.match(pdfsig(signed), /Signature is Valid/);
    const wrong = async () => new Uint8Array(256);
    await assert.rejects(esm.sign(pages(1), { certificate, signer: wrong, algorithm }), fails('invalid', /certificate/));
    const other = await webcrypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
    await assert.rejects(esm.sign(pages(1), { certificate, key: other.privateKey }), fails('invalid', /certificate/));
    await assert.rejects(esm.sign(pages(1), { certificate: 'x', signer, algorithm }), fails('invalid', /PEM/));
  });
});

describe('loading', () => {
  test('from where useWasm says', async () => {
    const script = (source) => `
      import { readFileSync } from 'node:fs';
      import { createRequire } from 'node:module';
      import { getInfo, useWasm } from 'pdf-common/pages';
      const file = createRequire(import.meta.url).resolve('pdf-common/pages.wasm');
      useWasm('pages', ${source});
      const pdf = Uint8Array.from(Buffer.from(process.argv[2], 'base64'));
      await getInfo(pdf).then((info) => console.log(info.pageCount), (e) => console.log(e.code, e.message));`;
    const run = (source) => {
      writeFileSync(join(folder, 'load.mjs'), script(source));
      const pdf = Buffer.from(pages(4)).toString('base64');
      return execFileSync(process.execPath, ['load.mjs', pdf], { cwd: folder, encoding: 'utf8' }).trim();
    };
    assert.equal(run('readFileSync(file)'), '4');
    assert.equal(run('new WebAssembly.Module(readFileSync(file))'), '4');
    assert.equal(run("new Response(readFileSync(file), { headers: { 'content-type': 'application/wasm' } })"), '4');
    assert.equal(run('Promise.resolve(new Response(readFileSync(file)))'), '4');
    assert.match(run("new Response('<html>')"), /^load pages\.wasm could not be loaded: .*useWasm/);
    assert.match(run("new Response('', { status: 404 })"), /^load .*404/);
    assert.match(run("new URL('file:///nowhere.wasm')"), /^load .*ENOENT/);
  });
});

// The package in real browsers: as it is, in a worker, and through bundlers.
// Needs `npx playwright install chromium firefox webkit`.
import assert from 'node:assert/strict';
import { cpSync, createReadStream, existsSync, mkdirSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { extname, join, normalize } from 'node:path';
import { after, before, describe, test } from 'node:test';
import playwright from 'playwright';
import * as vite from 'vite';
import webpack from 'webpack';
import { digest, runJobs } from './jobs.js';
import { install } from './package.mjs';
import { deep, form, pages, picture, root } from './samples.mjs';

const folder = install();
const samples = { pages: pages(3), form: form(), picture: picture(), patterns: deep('patterns'), masks: deep('masks') };
const api = createRequire(join(folder, 'x.js'))('pdf-common');
const expected = await digest(await runJobs(api, samples));

const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };

/** Serves a folder. Under /plain/ it knows no WebAssembly, as some servers. */
function serve(from) {
  const loads = [];
  const server = createServer((request, response) => {
    const { pathname } = new URL(request.url, 'http://localhost');
    const plain = pathname.startsWith('/plain/');
    const file = join(from, normalize(plain ? pathname.slice(6) : pathname));
    loads.push(pathname);
    if (!existsSync(file) || !statSync(file).isFile()) return response.writeHead(404).end();
    const type = TYPES[extname(file)];
    const known = type && !(plain && type === TYPES['.wasm']);
    response.writeHead(200, { 'content-type': known ? type : 'application/octet-stream' });
    return createReadStream(file).pipe(response);
  });
  return new Promise((done) => {
    server.listen(0, 'localhost', () => {
      done({ loads, url: `http://localhost:${server.address().port}`, close: () => server.close() });
    });
  });
}

// What a developer would write, and the samples for it.
const source = (jobs) => `
import * as api from 'pdf-common';
import { digest, runJobs } from '${jobs}';
const load = async (name) => new Uint8Array(await (await fetch('/samples/' + name)).arrayBuffer());
export async function run() {
  const samples = {};
  for (const name of ['pages', 'form', 'picture', 'patterns', 'masks']) samples[name] = await load(name);
  return digest(await runJobs(api, samples));
}
`;
const report = `run().then((text) => { globalThis.result = text; }, (error) => { globalThis.result = String(error?.stack ?? error); });`;
const html = (head) => `<!doctype html><meta charset="utf-8"><title>test</title>${head}`;

function prepare(into) {
  mkdirSync(join(into, 'samples'), { recursive: true });
  for (const [name, bytes] of Object.entries(samples)) writeFileSync(join(into, 'samples', name), bytes);
}

prepare(folder);
cpSync(join(root, 'npm', 'test', 'jobs.js'), join(folder, 'jobs.js'));
const map = (base) => `<script type="importmap">{ "imports": { "pdf-common": "${base}/node_modules/pdf-common/dist/index.js" } }</script>`;
writeFileSync(join(folder, 'run.js'), source('./jobs.js'));
for (const [name, base] of [['index', ''], ['plain', '/plain']]) {
  writeFileSync(join(folder, `${name}.html`), html(`${map(base)}<script type="module">import { run } from './run.js'; ${report}</script>`));
}
// An import map doesn't reach into workers.
writeFileSync(
  join(folder, 'worker.js'),
  `${source('./jobs.js').replace("'pdf-common'", "'./node_modules/pdf-common/dist/index.js'")} run().then(postMessage, (error) => postMessage(String(error.stack)));`,
);
writeFileSync(
  join(folder, 'worker.html'),
  html(`<script type="module">new Worker('./worker.js', { type: 'module' }).onmessage = (event) => { globalThis.result = event.data; };</script>`),
);
writeFileSync(
  join(folder, 'lazy.html'),
  html(`${map('')}<script type="module">import { getInfo } from 'pdf-common';
    fetch('/samples/pages').then((r) => r.arrayBuffer()).then(getInfo).then((info) => { globalThis.result = String(info.pageCount); });</script>`),
);

async function visit(browser, url) {
  const page = await browser.newPage();
  const said = [];
  page.on('pageerror', (error) => said.push(String(error)));
  page.on('console', (message) => said.push(message.text()));
  try {
    await page.goto(url);
    await page.waitForFunction(() => globalThis.result !== undefined, undefined, { timeout: 60_000 });
    return await page.evaluate(() => globalThis.result);
  } catch (error) {
    throw new Error(`${error.message}\n${said.join('\n')}`);
  } finally {
    await page.close();
  }
}

for (const name of ['chromium', 'firefox', 'webkit']) {
  describe(name, () => {
    let browser;
    let server;
    before(async () => {
      browser = await playwright[name].launch();
      server = await serve(folder);
    });
    after(async () => {
      await browser?.close();
      server?.close();
    });
    test('gives the same bytes as Node.js', async () => {
      assert.equal(await visit(browser, `${server.url}/index.html`), expected);
    });
    test('in a worker', async () => {
      assert.equal(await visit(browser, `${server.url}/worker.html`), expected);
    });
    test('from a server that knows no WebAssembly', async () => {
      assert.equal(await visit(browser, `${server.url}/plain.html`), expected);
    });
    test('downloads only the group that is called', async () => {
      server.loads.length = 0;
      assert.equal(await visit(browser, `${server.url}/lazy.html`), '3');
      assert.deepEqual(server.loads.filter((path) => path.endsWith('.wasm')), ['/node_modules/pdf-common/dist/pages.wasm']);
    });
  });
}

describe('bundled', () => {
  let browser;
  before(async () => {
    browser = await playwright.chromium.launch();
    writeFileSync(join(folder, 'main.js'), `import { run } from './run.js'; ${report}`);
  });
  after(() => browser?.close());

  async function check(out) {
    prepare(out);
    const server = await serve(out);
    try {
      assert.equal(await visit(browser, `${server.url}/index.html`), expected);
    } finally {
      server.close();
    }
  }

  test('with webpack', async () => {
    const out = join(folder, 'out-webpack');
    const config = { context: folder, mode: 'production', entry: './main.js', output: { path: out, publicPath: 'auto' } };
    const stats = await new Promise((done, fail) => {
      webpack(config, (error, result) => (error ? fail(error) : done(result)));
    });
    assert.ok(!stats.hasErrors(), stats.toString());
    writeFileSync(join(out, 'index.html'), html('<script defer src="main.js"></script>'));
    await check(out);
  });

  const app = join(folder, 'app');
  const config = { root: app, logLevel: 'warn', configFile: false };
  before(() => {
    mkdirSync(app);
    for (const name of ['main.js', 'run.js', 'jobs.js']) cpSync(join(folder, name), join(app, name));
    writeFileSync(join(app, 'index.html'), html('<script type="module" src="/main.js"></script>'));
    prepare(join(app, 'public'));
  });

  test('with Vite, built', async () => {
    const out = join(folder, 'out-vite');
    await vite.build({ ...config, build: { outDir: out } });
    await check(out);
  });

  test('with Vite, while developing', async () => {
    // The package is in the folder above, which Vite keeps to itself.
    const options = { port: 0, host: 'localhost', fs: { allow: [folder] } };
    const server = await vite.createServer({ ...config, server: options });
    await server.listen();
    try {
      assert.equal(await visit(browser, server.resolvedUrls.local[0]), expected);
    } finally {
      await server.close();
    }
  });
});

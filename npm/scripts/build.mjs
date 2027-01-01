// Builds the npm package into `build/package`, and with `--pack` into the
// .tgz file that npm publishes, in `build`.
//
//   node scripts/build.mjs [--pack]
//
// It needs Rust with the target wasm32-unknown-unknown, and `npm ci` first.
import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const PARTS = ['pages', 'text', 'compress', 'render', 'sign'];
/** Files nest forms and page trees deeply, and the default is 1 MiB. */
const STACK_BYTES = 8 * 1024 * 1024;

const npm = dirname(dirname(fileURLToPath(import.meta.url)));
const root = dirname(npm);
const out = join(npm, 'build', 'package');
const dist = join(out, 'dist');

function run(program, args, env = {}) {
  execFileSync(program, args, { cwd: root, stdio: 'inherit', env: { ...process.env, ...env } });
}

function typescript(project, options = []) {
  const tsc = join(npm, 'node_modules', 'typescript', 'bin', 'tsc');
  run(process.execPath, [tsc, '-p', project, ...options]);
}

/** One module for each group, with the code of that group only. */
function buildModules() {
  const target = join(root, 'target');
  const flags = `${process.env.RUSTFLAGS ?? ''} -C link-arg=-zstack-size=${STACK_BYTES}`.trim();
  for (const part of PARTS) {
    run(
      'cargo',
      ['build', '--locked', '-p', 'pdfc-wasm', '--no-default-features', '--features', part,
        '--target', 'wasm32-unknown-unknown', '--profile', 'wasm'],
      { RUSTFLAGS: flags, CARGO_TARGET_DIR: target },
    );
    const built = join(target, 'wasm32-unknown-unknown', 'wasm', 'pdfc_wasm.wasm');
    cpSync(built, join(dist, `${part}.wasm`));
  }
}

/** The ES modules, and the same again for `require`. */
function buildScripts() {
  typescript(join(npm, 'tsconfig.json'), ['--outDir', dist]);
  // CommonJS has no `import.meta.url`, and its files are one folder down.
  const source = join(npm, 'build', 'cjs-source');
  cpSync(join(npm, 'src'), source, { recursive: true });
  for (const name of readdirSync(source)) {
    const file = join(source, name);
    const text = readFileSync(file, 'utf8');
    const here = "(require('node:url') as Url).pathToFileURL(__filename)";
    const changed = text.replace(
      /new URL\('\.\/(\w+\.wasm)', import\.meta\.url\)/,
      `new URL('../$1', ${here})`,
    );
    if (changed.includes('import.meta')) throw new Error(`${name} uses import.meta elsewhere`);
    if (changed === text) continue;
    const declared = [
      'declare const __filename: string;',
      'declare const require: (name: string) => unknown;',
      'type Url = { pathToFileURL(path: string): URL };',
    ];
    writeFileSync(file, `${changed}\n${declared.join('\n')}\n`);
  }
  const cjs = join(npm, 'build', 'tsconfig.cjs.json');
  const compilerOptions = {
    rootDir: source,
    outDir: join(dist, 'cjs'),
    module: 'CommonJS',
    verbatimModuleSyntax: false,
    noUnusedLocals: false,
  };
  writeFileSync(
    cjs,
    JSON.stringify({ extends: '../tsconfig.json', compilerOptions, include: ['cjs-source'] }),
  );
  typescript(cjs);
  writeFileSync(join(dist, 'cjs', 'package.json'), '{ "type": "commonjs" }\n');
}

/** What npm reads, with the one version that the whole repository has. */
function writeManifest() {
  const cargo = readFileSync(join(root, 'Cargo.toml'), 'utf8');
  const version = /^\[workspace\.package\]\s*\nversion = "([^"]+)"/m.exec(cargo)?.[1];
  if (!version) throw new Error('Cargo.toml names no version under [workspace.package]');
  const { scripts, devDependencies, ...manifest } = JSON.parse(
    readFileSync(join(npm, 'package.json'), 'utf8'),
  );
  writeFileSync(
    join(out, 'package.json'),
    `${JSON.stringify({ ...manifest, version }, null, 2)}\n`,
  );
  for (const name of ['LICENSE', 'NOTICE']) cpSync(join(root, name), join(out, name));
  cpSync(join(npm, 'README.md'), join(out, 'README.md'));
  // The fonts and tables inside of the modules have licences of their own.
  const view = join(root, 'crates', 'pdfc-view', 'data');
  const licenses = join(out, 'licenses');
  mkdirSync(licenses);
  cpSync(join(npm, 'licenses.md'), join(licenses, 'README.md'));
  for (const [folder, name] of [
    ['fonts', 'LICENSE-Liberation-OFL.txt'],
    ['fonts', 'LICENSE-Foxit-PDFium-BSD.txt'],
    ['cmaps', 'LICENSE-cmap-resources.txt'],
  ]) {
    cpSync(join(view, folder, name), join(licenses, name));
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  rmSync(join(npm, 'build'), { recursive: true, force: true });
  mkdirSync(dist, { recursive: true });
  writeManifest();
  buildScripts();
  buildModules();
  if (process.argv.includes('--pack')) {
    run('npm', ['pack', out, '--pack-destination', join(npm, 'build')]);
  }
}

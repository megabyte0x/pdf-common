// Installs the packed package in an empty folder, as somebody who never saw
// this repository would.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { root } from './samples.mjs';

const build = join(root, 'npm', 'build');

export function install() {
  const file = readdirSync(build).find((name) => name.endsWith('.tgz'));
  if (!file) throw new Error('there is no package: run `node scripts/build.mjs --pack` first');
  const folder = mkdtempSync(join(tmpdir(), 'pdf-common-'));
  writeFileSync(join(folder, 'package.json'), '{ "private": true }');
  // prettier-ignore
  execFileSync('npm', ['install', '--offline', '--no-audit', '--no-fund', '--loglevel=error', join(build, file)],
    { cwd: folder, stdio: 'inherit' });
  return folder;
}

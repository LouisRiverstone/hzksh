// Puts the built versions of the docs together into one site.
//
//   bun scripts/versions.ts SITE_DIR SITE_ROOT
//
// SITE_DIR holds one folder per version, each built with DOCS_SITE_ROOT and
// DOCS_VERSION: `main` and `vX.Y.Z`. This writes at its root:
//   - versions.json, newest release first, then main;
//   - an index.html that opens the latest release (main while there is
//     none), and a page at every address of that version that forwards to
//     it, so links without a version keep working.
import { copyFileSync, mkdirSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const [dir, siteRoot = ''] = process.argv.slice(2);
if (!dir) {
  console.error('usage: bun scripts/versions.ts SITE_DIR SITE_ROOT');
  process.exit(2);
}

const number = (name: string) => name.slice(1).split('.').map(Number);
const newer = (a: string, b: string) => {
  const [x, y] = [number(a), number(b)];
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return y[i] - x[i];
  return 0;
};
const folders = readdirSync(dir).filter((name) => statSync(join(dir, name)).isDirectory());
const releases = folders.filter((name) => /^v\d+\.\d+\.\d+$/.test(name)).sort(newer);
const latest = releases[0] ?? 'main';
const versions = [
  ...releases.map((name) => ({ name: name.slice(1), path: name, latest: name === latest })),
  ...(folders.includes('main') ? [{ name: 'main', path: 'main', latest: latest === 'main' }] : []),
];
writeFileSync(join(dir, 'versions.json'), `${JSON.stringify(versions, null, 2)}\n`);

const forward = (target: string) => `<!doctype html>
<meta charset="utf-8">
<meta name="robots" content="noindex">
<meta http-equiv="refresh" content="0; url=${target}">
<link rel="canonical" href="${target}">
<script>location.replace(${JSON.stringify(target)} + location.hash)</script>
<a href="${target}">${target}</a>
`;

// Every page of the latest version, by its address inside that version.
const pages = (root: string): string[] =>
  readdirSync(root, { recursive: true, encoding: 'utf8' })
    .filter((file) => file.endsWith('.html') && !file.startsWith('_next'))
    .map((file) => relative(root, join(root, file)));

let count = 0;
for (const file of pages(join(dir, latest))) {
  const path = join(dir, file);
  if ([...releases, 'main'].some((folder) => file.startsWith(`${folder}/`))) continue;
  const address = file.replace(/(^|\/)index\.html$/, '$1');
  mkdirSync(join(path, '..'), { recursive: true });
  // GitHub Pages answers a missing address with the root 404.html: the
  // latest one as it is (its links already carry the version).
  if (file === '404.html') copyFileSync(join(dir, latest, file), path);
  else writeFileSync(path, forward(`${siteRoot}/${latest}/${address}`));
  count++;
}
console.log(`versions: ${versions.map((v) => v.path).join(', ')}; latest ${latest}; ${count} forwarding pages`);

// Check every internal link, image and anchor of the built documentation.
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { base } from './pages.mjs';

const site = resolve(dirname(fileURLToPath(import.meta.url)), '../../dist/landing');
const decode = text => text.replace(/&#x([0-9a-f]+);/gi, (_, code) => String.fromCodePoint(parseInt(code, 16)))
  .replace(/&#(\d+);/g, (_, code) => String.fromCodePoint(code)).replaceAll('&quot;', '"').replaceAll('&amp;', '&');
const pages = new Map();
for (const name of readdirSync(join(site, 'docs'), { recursive: true })) {
  if (!name.endsWith('.html')) continue;
  const html = readFileSync(join(site, 'docs', name), 'utf8').replace(/<(script|style)\b[\s\S]*?<\/\1>/g, '');
  pages.set(join(site, 'docs', name), {
    ids: new Set([...html.matchAll(/\sid="([^"]*)"/g)].map(m => decode(m[1]))),
    links: [...html.matchAll(/\s(?:href|src)="([^"]*)"/g)].map(m => decode(m[1])),
  });
}

const broken = new Set();
let count = 0;
for (const [file, { links }] of pages) {
  const address = new URL(`https://kirchik95.github.io/fleet/${file.slice(site.length + 1).replace(/index\.html$/, '')}`);
  for (const link of links) {
    const url = new URL(link, address);
    if (url.origin !== address.origin) continue;
    count += 1;
    const path = decodeURIComponent(url.pathname);
    let target = join(site, path.replace(/^\/fleet(?=\/|$)/, ''));
    if (existsSync(target) && statSync(target).isDirectory()) target = join(target, 'index.html');
    const anchor = decodeURIComponent(url.hash.slice(1));
    // The home page and the changelog come from landing/build.sh.
    const known = path.startsWith(`${base}/`) ? existsSync(target) : /^\/fleet\/(changelog\/)?$/.test(path);
    if (!known || (anchor && pages.has(target) && !pages.get(target).ids.has(anchor))) broken.add(`${address.pathname} -> ${link}`);
  }
}
if (!pages.size || broken.size) {
  console.error(`Broken links: ${broken.size}\n${[...broken].join('\n')}`);
  process.exit(1);
}
console.log(`Checked ${count} links on ${pages.size} pages`);

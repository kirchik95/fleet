// Turn the Markdown files of the repository into pages of the site.
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import sharp from 'sharp';
import { base, groups, repository } from './pages.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '../..');
const output = join(here, 'src/content/docs');
const slugs = new Map();
for (const page of groups.flatMap(group => group.pages)) for (const file of page.files) slugs.set(file, page.slug);
const images = new Map();
const translated = file => groups.some(group => group.pages.some(page => page.files.includes(file) && page.files[1]));

/// The path in the repository that a relative link of `file` names.
function resolve(file, link) {
  const path = posix.join(posix.dirname(file), link);
  if (!existsSync(join(root, path))) throw new Error(`${file} links to ${link}, which does not exist`);
  return path;
}

/// Screenshots are PNG files of up to 0.9 MB. WebP keeps the resolution in a fraction of the size.
async function screenshot(file, link) {
  const source = resolve(file, link);
  if (!images.has(source)) {
    const name = source.replace(/^docs\//, '').replace(/\.png$/, '.webp');
    const target = join(here, 'public', name);
    if (!existsSync(target) || statSync(target).mtimeMs < statSync(join(root, source)).mtimeMs) {
      mkdirSync(dirname(target), { recursive: true });
      await sharp(join(root, source)).webp({ quality: 86 }).toFile(target);
    }
    const { width, height } = await sharp(target).metadata();
    images.set(source, { url: `${base}/${name}`, width, height });
  }
  return images.get(source);
}

async function image(file, link, alt, shown, theme) {
  const { url, width, height } = await screenshot(file, link);
  const size = Number(shown) || width;
  const hidden = theme ? ` class="${theme === 'dark' ? 'light' : 'dark'}:sl-hidden"` : '';
  const text = alt.replaceAll('"', '&quot;');
  return `<img${hidden} src="${url}" alt="${text}" width="${size}" height="${Math.round((height * size) / width)}" loading="lazy">`;
}

async function link(file, target) {
  if (/^([a-z]+:|#)/.test(target)) return target;
  const [path, anchor] = target.split('#');
  if (path.endsWith('.png')) return (await screenshot(file, path)).url;
  const source = resolve(file, path);
  const tail = anchor ? `#${anchor}` : '';
  // A relative link keeps the language of the reader, also on a page without a translation.
  if (slugs.has(source)) {
    // An English section has another anchor in the Russian text, so lead to the English page.
    if (anchor && !translated(file) && translated(source)) return `${base}/${slugs.get(source)}/${tail}`;
    const up = slugs.get(file) === 'index' ? './' : '../';
    return up + (slugs.get(source) === 'index' ? '' : `${slugs.get(source)}/`) + tail;
  }
  const changelog = /^CHANGELOG(\.ru)?\.md$/.exec(source);
  if (changelog && !anchor) return `${dirname(base)}/changelog/?lang=${changelog[1] ? 'ru' : 'en'}`;
  return `${repository}/blob/main/${source}${tail}`;
}

/// `replace` with an asynchronous callback. Code keeps its text.
async function rewrite(text, pattern, change) {
  const code = /^(`{3,}|~{3,})[^\n]*\n[\s\S]*?^\1[^\n]*$|(`+)(?:(?!\2)[\s\S])+?\2/gm;
  const combined = new RegExp(`(?<code>${code.source})|${pattern.source}`, 'gm');
  const parts = [];
  let end = 0;
  for (const match of text.matchAll(combined)) {
    parts.push(text.slice(end, match.index), match.groups.code ?? (await change(match.groups)));
    end = match.index + match[0].length;
  }
  return parts.join('') + text.slice(end);
}

/// Keep a short option such as `--fast-single` on one line in the first column of a table.
function whole(text) {
  const escape = code => code.replaceAll('&', '&amp;').replaceAll('<', '&lt;');
  return text.replace(/^\| [^|\n]*`[^|\n]* \|/gm, cell =>
    cell.replace(/`(-[^`]{1,24})`/g, (_, code) => `<code class="whole">${escape(code)}</code>`));
}

/// The first sentences describe the page in search results and in link previews.
function summary(text) {
  const paragraph = text.split(/\n{2,}/).find(part => /^[\p{L}*]/u.test(part));
  const plain = paragraph.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/[*`]/g, '').replace(/\s+/g, ' ');
  return /^.{1,200}(?<=[.!?])(?= |$)/.exec(plain)?.[0] ?? plain;
}

async function convert(file, source, title) {
  let text = source.replace(/^---\n[\s\S]*?\n---\n/, '');
  const heading = /^# (.+)\n/m.exec(text);
  text = text.replace(heading[0], '').trimStart();
  // The sidebar, the header and the language menu replace the row of links under the title.
  // The README has a paragraph between its title and that row.
  text = text.replace(/^((?!\[)[^\n]+\n+)?\[[^\n]*\](?:\([^)\n]*\))(?: · \[[^\]\n]*\]\([^)\n]*\))*\n+/, '$1');
  text = text.replace(/(?: · )?\[(?:English|Русский)\]\([^)\n]*\)/g, '');
  const description = summary(text);
  text = await rewrite(
    text,
    /<picture>\s*<source [^>]*srcset="(?<dark>[^"]+)"[^>]*>\s*<img alt="(?<alt>[^"]*)" src="(?<light>[^"]+)" width="(?<width>[^"]*)">\s*<\/picture>/,
    async m => (await image(file, m.dark, m.alt, m.width, 'dark')) + (await image(file, m.light, m.alt, m.width, 'light')),
  );
  text = await rewrite(text, /!\[(?<alt>[^\]]*)\]\((?<path>[^)\s]+)\)/, m => image(file, m.path, m.alt));
  text = await rewrite(text, /\]\((?<target>[^)\s]+)\)/, async m => `](${await link(file, m.target)})`);
  text = whole(text);
  // A page that starts with a screenshot loads it at once. The others wait until they are close.
  text = text.replace(/^((?:(?!\n## )[\s\S])*?<img[^>]*) loading="lazy">(<img[^>]*) loading="lazy">/, '$1>$2>');
  const data = { title: title ?? heading[1], description, editUrl: `${repository}/edit/main/${file}` };
  return `---\n${Object.entries(data).map(([key, value]) => `${key}: ${JSON.stringify(value)}`).join('\n')}\n---\n\n${text}`;
}

rmSync(output, { recursive: true, force: true });
mkdirSync(join(here, 'public'), { recursive: true });
writeFileSync(join(here, 'public/favicon.svg'), readFileSync(join(here, '../fleet.svg')));
for (const page of groups.flatMap(group => group.pages)) {
  for (const [index, file] of page.files.entries()) {
    const target = join(output, index ? 'ru' : '', `${page.slug}.md`);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, await convert(file, readFileSync(join(root, file), 'utf8'), page.title?.[index]));
  }
}
// The gallery also shows settings screens that have no dark link in the guides.
for (const dir of ['', 'ru/']) {
  for (const section of ['workers', 'statistics', 'statistics-analytics', 'statistics-savings', 'statistics-workers', 'statistics-submission', 'worker-performance', 'launch-delay', 'why-worker', 'worker-forecast', 'map-forecast', 'forecast-result', 'measured-pick', 'task-template-edit', 'history-filters', 'queue-drafts', 'appearance', 'notifications', 'integrations', 'updates', 'command-palette', 'parallel-tests', 'task-templates', 'priority', 'queue', 'history', 'forecast', 'onboarding']) {
    for (const theme of ['', '-dark']) await screenshot('docs/fleet-settings.md', `screenshots/${dir}${section}${theme}.png`);
  }
}
console.log(`Imported ${slugs.size} files and ${images.size} screenshots`);

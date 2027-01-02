// Turns the pages `hzksh-docs` writes (HTML, one folder per language) into
// the MDX pages, menus and home texts of this site. The HTML stays the single
// source: the manual page and the tables filled from the code come from it.
//
//   bun scripts/content.ts [SITE_DIR]   (default: ../../target/site)
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import type { Element, ElementContent, Root as HastRoot } from 'hast';
import rehypeParse from 'rehype-parse';
import rehypeRemark from 'rehype-remark';
import remarkGfm from 'remark-gfm';
import remarkMdx from 'remark-mdx';
import remarkStringify from 'remark-stringify';
import { unified } from 'unified';

const here = import.meta.dirname;
const site = resolve(process.argv[2] ?? join(here, '../../../target/site'));
// The same base path as next.config.mjs.
const siteRoot = process.env.DOCS_SITE_ROOT ?? '';
const base = siteRoot
  ? `${siteRoot}/${process.env.DOCS_VERSION ?? 'main'}`
  : (process.env.DOCS_BASE_PATH ?? '');
const publicUrl = 'https://louisriverstone.github.io/hzksh';

if (!existsSync(join(site, 'index.html'))) {
  console.error(`content: ${site}/index.html is missing; run \`cargo run -p hzksh-docs -- ${site}\` first`);
  process.exit(1);
}

// Language folders as hzksh-docs names them; English is the root.
const languages = ['en', 'pt-BR', 'es', 'fr', 'de', 'it', 'ja', 'zh-CN'] as const;
const folderOf = (lang: string) => (lang === 'en' ? site : join(site, lang));

type Item = { src: string; alt: string; caption: string; width?: string; height?: string };

function text(node: ElementContent | HastRoot): string {
  if (node.type === 'text') return node.value;
  if ('children' in node) return node.children.map((child) => text(child as ElementContent)).join('');
  return '';
}

function classes(node: Element): string[] {
  const value = node.properties?.className;
  return Array.isArray(value) ? value.map(String) : [];
}

function find(node: HastRoot | Element, test: (el: Element) => boolean): Element | undefined {
  for (const child of node.children) {
    if (child.type !== 'element') continue;
    if (test(child)) return child;
    const inner = find(child, test);
    if (inner) return inner;
  }
  return undefined;
}

// `guide.html#x` → `/en/docs/guide#x`; other sites and anchors stay.
function link(href: string, lang: string): string {
  if (/^[a-z]+:/i.test(href) || href.startsWith('#')) return href;
  if (href.includes('api/hzksh_api')) return `${publicUrl}/api/hzksh_api/index.html`;
  const match = /^(?:\.\.\/)?(?:([a-zA-Z-]+)\/)?([a-z-]+)\.html(#.*)?$/.exec(href);
  if (!match) return href;
  const target = match[1] && (languages as readonly string[]).includes(match[1]) ? match[1] : lang;
  const slug = match[2] === 'index' ? '' : `/${match[2]}`;
  return `/${target}/docs${slug}${match[3] ?? ''}`;
}

function guessLanguage(code: string): string {
  // A `[section]` header, commented out or not, marks TOML.
  if (/^\s*#?\s*\[[\w."-]+\]\s*$/m.test(code)) return 'toml';
  const first = code.split('\n').find((line) => line.trim() !== '') ?? '';
  if (/^\s*[\w.\-"]+\s*=\s*\S/.test(first)) return 'toml';
  return 'sh';
}

// Rewrites the HTML tree into what the Markdown conversion understands, and
// leaves tokens for what Markdown cannot say (heading ids, keys, galleries).
function prepare(main: Element, lang: string, galleries: Item[][], keys: string[]) {
  const visit = (node: Element) => {
    node.children = node.children.flatMap((child): ElementContent[] => {
      if (child.type !== 'element') return [child];
      const el = child;
      if (el.tagName === 'a' && classes(el).includes('self')) return [];
      if (el.tagName === 'kbd') {
        keys.push(text(el));
        return [{ type: 'text', value: `HZKKBD${keys.length - 1}Z` }];
      }
      if (el.tagName === 'div' && classes(el).includes('gallery')) {
        const items: Item[] = [];
        for (const figure of el.children) {
          if (figure.type !== 'element') continue;
          const img = find(figure, (e) => e.tagName === 'img');
          const caption = find(figure, (e) => e.tagName === 'figcaption');
          if (!img) continue;
          items.push({
            src: `${base}/${String(img.properties.src)}`,
            alt: String(img.properties.alt ?? ''),
            caption: caption ? text(caption) : '',
            width: img.properties.width ? String(img.properties.width) : undefined,
            height: img.properties.height ? String(img.properties.height) : undefined,
          });
        }
        galleries.push(items);
        return [{ type: 'element', tagName: 'p', properties: {}, children: [{ type: 'text', value: `HZKGALLERY${galleries.length - 1}Z` }] }];
      }
      if (el.tagName === 'dl') {
        // The builtin reference: each name becomes a heading of its own.
        const out: ElementContent[] = [];
        for (const item of el.children) {
          if (item.type !== 'element') continue;
          if (item.tagName === 'dt') {
            out.push({ type: 'element', tagName: 'h3', properties: { id: item.properties.id }, children: item.children });
            continue;
          }
          if (item.tagName === 'dd') out.push(...item.children);
        }
        const holder: Element = { type: 'element', tagName: 'div', properties: {}, children: out };
        visit(holder);
        return holder.children;
      }
      if (el.tagName === 'a' && typeof el.properties.href === 'string') {
        el.properties.href = link(el.properties.href, lang);
      }
      if (el.tagName === 'pre') {
        const code = find(el, (e) => e.tagName === 'code');
        if (code) code.properties.className = [`language-${guessLanguage(text(code))}`];
      }
      if (/^h[2-4]$/.test(el.tagName) && el.properties.id) {
        visit(el);
        el.children.push({ type: 'text', value: ` HZKID${String(el.properties.id)}Z` });
        return [el];
      }
      visit(el);
      return [el];
    });
  };
  visit(main);
}

const mdx = (expression: string) => `{${expression}}`;

function convert(html: string, lang: string) {
  const tree = unified().use(rehypeParse).parse(html) as HastRoot;
  const main = find(tree, (el) => el.tagName === 'main');
  if (!main) throw new Error('no <main>');
  const h1 = find(main, (el) => el.tagName === 'h1');
  const lead = find(main, (el) => el.tagName === 'p' && classes(el).includes('lead'));
  main.children = main.children.filter((child) => child !== h1 && child !== lead);
  const galleries: Item[][] = [];
  const keys: string[] = [];
  prepare(main, lang, galleries, keys);
  const root: HastRoot = { type: 'root', children: main.children };
  const processor = unified().use(rehypeRemark).use(remarkGfm).use(remarkMdx).use(remarkStringify, {
    bullet: '-',
    fences: true,
    rule: '-',
  });
  let body = processor.stringify(processor.runSync(root as never) as never) as string;
  body = body
    .replace(/ HZKID([^Z\s]+)Z/g, (_, id: string) => ` [#${id}]`)
    .replace(/HZKKBD(\d+)Z/g, (_, n: string) => `<kbd>${mdx(JSON.stringify(keys[Number(n)]))}</kbd>`)
    .replace(/HZKGALLERY(\d+)Z/g, (_, n: string) => `<Gallery items={${JSON.stringify(galleries[Number(n)])}} />`);
  return {
    title: h1 ? text(h1).trim() : '',
    description: lead ? text(lead).replace(/\s+/g, ' ').trim() : '',
    body,
  };
}

const yaml = (value: string) => JSON.stringify(value);

type Home = { lead: string; install: string; guide: string; overview: string; language: string };
const generated: {
  version: string;
  languages: { code: string; name: string }[];
  home: Record<string, Home>;
} = { version: '', languages: [], home: {} };

const content = join(here, '../content/docs');
rmSync(join(here, '../content'), { recursive: true, force: true });
const publicDir = join(here, '../public');
rmSync(join(publicDir, 'shots'), { recursive: true, force: true });
mkdirSync(publicDir, { recursive: true });
cpSync(join(site, 'shots'), join(publicDir, 'shots'), { recursive: true });
cpSync(join(here, '../../demo.svg'), join(publicDir, 'demo.svg'));

for (const lang of languages) {
  const folder = folderOf(lang);
  const index = readFileSync(join(folder, 'index.html'), 'utf8');
  const tree = unified().use(rehypeParse).parse(index) as HastRoot;
  const nav = find(tree, (el) => el.tagName === 'nav' && classes(el).length === 0);
  const menu = (nav?.children ?? [])
    .filter((child): child is Element => child.type === 'element' && child.tagName === 'a')
    .map((a) => ({ href: String(a.properties.href), label: text(a).trim() }));
  const pages = menu.filter((item) => /^[a-z-]+\.html$/.test(item.href));
  const api = menu.find((item) => item.href.includes('api/'));

  if (lang === 'en') {
    const footer = find(tree, (el) => el.tagName === 'footer');
    generated.version = /hzksh (\d+\.\d+\.\d+)/.exec(footer ? text(footer) : '')?.[1] ?? '';
    const switcher = find(tree, (el) => el.tagName === 'nav' && classes(el).includes('languages'));
    generated.languages = (switcher?.children ?? [])
      .filter((child): child is Element => child.type === 'element' && child.tagName === 'a')
      .map((a) => ({ code: String(a.properties.lang), name: text(a).trim() }));
  }

  const dir = join(content, lang);
  mkdirSync(dir, { recursive: true });
  const order: string[] = [];
  for (const page of pages) {
    const slug = page.href.replace(/\.html$/, '');
    const html = readFileSync(join(folder, page.href), 'utf8');
    const { description, body } = convert(html, lang);
    const file = slug === 'index' ? 'index' : slug;
    order.push(file);
    const front = [`title: ${yaml(page.label)}`, description && `description: ${yaml(description)}`].filter(Boolean).join('\n');
    writeFileSync(join(dir, `${file}.mdx`), `---\n${front}\n---\n\n${body}`);
  }
  if (api) order.push(`[${api.label}](${publicUrl}/api/hzksh_api/index.html)`);
  writeFileSync(join(dir, 'meta.json'), JSON.stringify({ title: 'hzksh', pages: order }, null, 2));

  // The home page repeats the overview's first words and install line.
  const overview = convert(index, lang);
  const install = /```sh\n(curl [^\n]+)\n```/.exec(overview.body)?.[1] ?? '';
  const switcher = find(tree, (el) => el.tagName === 'nav' && classes(el).includes('languages'));
  generated.home[lang] = {
    lead: overview.description,
    install,
    overview: pages[0]?.label ?? 'Overview',
    guide: pages.find((p) => p.href === 'guide.html')?.label ?? 'Guide',
    language: switcher?.properties?.ariaLabel ? String(switcher.properties.ariaLabel) : 'Language',
  };

  // Links to the old pages (`guide.html`) keep working.
  for (const page of pages) {
    if (page.href === 'index.html') continue;
    const target = `${base}/${lang}/docs/${page.href.replace(/\.html$/, '')}/`;
    const where = lang === 'en' ? publicDir : join(publicDir, lang);
    mkdirSync(where, { recursive: true });
    writeFileSync(
      join(where, page.href),
      `<!DOCTYPE html><meta charset="utf-8"><meta http-equiv="refresh" content="0; url=${target}"><link rel="canonical" href="${target}"><a href="${target}">${target}</a>\n`,
    );
  }
}

writeFileSync(join(here, '../lib/generated.json'), `${JSON.stringify(generated, null, 2)}\n`);
const count = readdirSync(content).reduce((sum, lang) => sum + readdirSync(join(content, lang)).length - 1, 0);
console.log(`content: ${count} pages in ${languages.length} languages from ${site}`);

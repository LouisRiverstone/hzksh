import generated from './generated.json';

export const basePath = process.env.NEXT_PUBLIC_BASE_PATH ?? '';
// Each version of the docs is built under `<site root>/<version>`, with
// versions.json at the site root listing them.
export const siteRoot = process.env.NEXT_PUBLIC_SITE_ROOT ?? '';
export const docsVersion = process.env.NEXT_PUBLIC_DOCS_VERSION ?? 'main';
export const repo = 'https://github.com/LouisRiverstone/hzksh';
export const site = generated;

export function homeText(lang: string) {
  const home = site.home as Record<string, (typeof site.home)['en']>;
  return home[lang] ?? home.en;
}

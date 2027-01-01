import generated from './generated.json';

export const basePath = process.env.NEXT_PUBLIC_BASE_PATH ?? '';
export const repo = 'https://github.com/LouisRiverstone/hzksh';
export const site = generated;

export function homeText(lang: string) {
  const home = site.home as Record<string, (typeof site.home)['en']>;
  return home[lang] ?? home.en;
}

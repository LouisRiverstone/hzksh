import { defineI18n } from 'fumadocs-core/i18n';

// The languages of the shell itself; every page exists in each of them
// (hzksh-docs falls back to English text where a page is not translated).
export const i18n = defineI18n({
  defaultLanguage: 'en',
  languages: ['en', 'pt-BR', 'es', 'fr', 'de', 'it', 'ja', 'zh-CN'],
  parser: 'dir',
});

export type Lang = (typeof i18n.languages)[number];

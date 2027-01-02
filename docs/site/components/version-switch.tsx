'use client';

import { useEffect, useState } from 'react';
import { docsVersion, siteRoot } from '@/lib/site';

type Version = { name: string; path: string; latest?: boolean };

const label: Record<string, string> = {
  en: 'Version',
  'pt-BR': 'Versão',
  es: 'Versión',
  fr: 'Version',
  de: 'Version',
  it: 'Versione',
  ja: 'バージョン',
  'zh-CN': '版本',
};

const development: Record<string, string> = {
  en: 'in development',
  'pt-BR': 'em desenvolvimento',
  es: 'en desarrollo',
  fr: 'en développement',
  de: 'in Entwicklung',
  it: 'in sviluppo',
  ja: '開発中',
  'zh-CN': '开发中',
};

// The versions published on the site, from versions.json at its root. A
// local build has none, and the switch stays hidden.
export function VersionSwitch({ lang }: { lang: string }) {
  const [versions, setVersions] = useState<Version[]>([]);
  useEffect(() => {
    fetch(`${siteRoot}/versions.json`)
      .then((response) => (response.ok ? response.json() : []))
      .then(setVersions)
      .catch(() => setVersions([]));
  }, []);
  if (versions.length < 2) return null;
  const name = (version: Version) =>
    version.path === 'main' ? `main (${development[lang] ?? development.en})` : version.name;
  return (
    <label className="hz-version">
      <span>{label[lang] ?? label.en}</span>
      <select
        value={docsVersion}
        onChange={(event) => {
          // The same page in the other version; the path keeps the language.
          const here = window.location.pathname.slice(`${siteRoot}/${docsVersion}`.length);
          window.location.assign(`${siteRoot}/${event.target.value}${here}${window.location.hash}`);
        }}
      >
        {versions.map((version) => (
          <option key={version.path} value={version.path}>
            {name(version)}
          </option>
        ))}
      </select>
    </label>
  );
}

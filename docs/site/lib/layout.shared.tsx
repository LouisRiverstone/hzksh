import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { docsVersion, repo, site, siteRoot } from './site';

export function baseOptions(lang: string): BaseLayoutProps {
  return {
    nav: {
      title: (
        <span className="hz-brand">
          <span className="hz-brand-char" aria-hidden="true">
            ❯
          </span>
          hzksh
          <span className="hz-brand-version">
            {siteRoot && docsVersion === 'main' ? 'main' : site.version}
          </span>
        </span>
      ),
      url: `/${lang}`,
    },
    githubUrl: repo,
  };
}

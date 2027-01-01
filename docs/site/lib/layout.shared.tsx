import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { repo, site } from './site';

export function baseOptions(lang: string): BaseLayoutProps {
  return {
    nav: {
      title: (
        <span className="hz-brand">
          <span className="hz-brand-char" aria-hidden="true">
            ❯
          </span>
          hzksh
          <span className="hz-brand-version">{site.version}</span>
        </span>
      ),
      url: `/${lang}`,
    },
    githubUrl: repo,
  };
}

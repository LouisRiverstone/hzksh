import Link from 'next/link';
import { basePath, homeText, repo } from '@/lib/site';

export default async function Home({ params }: PageProps<'/[lang]'>) {
  const { lang } = await params;
  const text = homeText(lang);
  return (
    <main className="hz-home">
      <section className="hz-hero">
        <h1>hzksh</h1>
        <p className="hz-lead">{text.lead}</p>
        <pre className="hz-install" aria-label="Install">
          <span aria-hidden="true">❯ </span>
          <code>{text.install}</code>
        </pre>
        <div className="hz-actions">
          <Link className="hz-button hz-primary" href={`/${lang}/docs/guide`}>
            {text.guide}
          </Link>
          <Link className="hz-button" href={`/${lang}/docs`}>
            {text.overview}
          </Link>
          <a className="hz-link" href={repo}>
            GitHub
          </a>
        </div>
      </section>
      <figure className="hz-terminal">
        {/* eslint-disable-next-line @next/next/no-img-element */}
        <img
          src={`${basePath}/demo.svg`}
          alt="hzksh in a terminal: moving into a project, git status, the completion menu, a suggestion from history"
        />
      </figure>
    </main>
  );
}

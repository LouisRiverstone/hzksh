import { createMDX } from 'fumadocs-mdx/next';

const withMDX = createMDX();
// GitHub Pages serves each version under /hzksh/<version> (DOCS_SITE_ROOT
// and DOCS_VERSION); a local build runs at the root.
const siteRoot = process.env.DOCS_SITE_ROOT ?? '';
const version = process.env.DOCS_VERSION ?? 'main';
const basePath = siteRoot ? `${siteRoot}/${version}` : (process.env.DOCS_BASE_PATH ?? '');

/** @type {import('next').NextConfig} */
const config = {
  output: 'export',
  basePath,
  trailingSlash: true,
  images: { unoptimized: true },
  env: {
    NEXT_PUBLIC_BASE_PATH: basePath,
    NEXT_PUBLIC_SITE_ROOT: siteRoot,
    NEXT_PUBLIC_DOCS_VERSION: version,
  },
  reactStrictMode: true,
};

export default withMDX(config);

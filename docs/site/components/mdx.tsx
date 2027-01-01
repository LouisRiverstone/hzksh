import defaultMdxComponents from 'fumadocs-ui/mdx';
import type { MDXComponents } from 'mdx/types';

type Shot = { src: string; alt: string; caption: string; width?: string; height?: string };

// The prompt designs and color themes, each with its name under it.
function Gallery({ items }: { items: Shot[] }) {
  return (
    <div className="hz-gallery not-prose">
      {items.map((item) => (
        <figure key={item.src}>
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src={item.src} alt={item.alt} width={item.width} height={item.height} loading="lazy" />
          <figcaption>
            <code>{item.caption}</code>
          </figcaption>
        </figure>
      ))}
    </div>
  );
}

export function getMDXComponents(components?: MDXComponents) {
  return { ...defaultMdxComponents, Gallery, ...components } satisfies MDXComponents;
}

export const useMDXComponents = getMDXComponents;

declare global {
  type MDXProvidedComponents = ReturnType<typeof getMDXComponents>;
}

import { createFromSource } from 'fumadocs-core/search/server';
import { source } from '@/lib/source';

export const revalidate = false;

// One static index for every language; the dialog filters by locale.
export const { staticGET: GET } = createFromSource(source);

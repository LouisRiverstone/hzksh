import { i18n } from '@/lib/i18n';
import { basePath } from '@/lib/site';

// A static site has no server to pick the language: this page sends the
// browser to its own language when the docs have it, English otherwise.
const pick = `(function(){var l=${JSON.stringify(i18n.languages)};var w=(navigator.languages||[navigator.language]);for(var i=0;i<w.length;i++){var c=w[i];for(var j=0;j<l.length;j++){if(l[j].toLowerCase()===c.toLowerCase()||l[j].split('-')[0]===c.split('-')[0]){location.replace(${JSON.stringify(basePath)}+'/'+l[j]+'/');return}}}location.replace(${JSON.stringify(basePath)}+'/en/')})()`;

export default function Root() {
  return (
    <>
      <meta httpEquiv="refresh" content={`1; url=${basePath}/en/`} />
      <script dangerouslySetInnerHTML={{ __html: pick }} />
      <p>
        <a href={`${basePath}/en/`}>hzksh documentation</a>
      </p>
    </>
  );
}

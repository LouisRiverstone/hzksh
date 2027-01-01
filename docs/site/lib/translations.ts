import { uiTranslations } from 'fumadocs-ui/i18n';
import { i18n } from './i18n';
import { site } from './site';

// The interface strings of the docs layout in the shell's languages.
const keys = [
  'Search(search trigger)',
  'Search(search dialog)',
  'Open Search(search trigger)(aria-label)',
  'Close Search(search dialog)(aria-label)',
  'No results found(search dialog)',
  'Search failed(search dialog)',
  'On this page(table of contents)',
  'No Headings(table of contents)',
  'Table of Contents(inline table of contents)',
  'Next Page(pagination)',
  'Previous Page(pagination)',
  'Choose a language(language switcher)',
  'Language(language switcher)',
  'Theme(site menu)',
  'Toggle Theme(theme switcher)(aria-label)',
  'Light(theme switcher)(aria-label)',
  'Dark(theme switcher)(aria-label)',
  'System(theme switcher)(aria-label)',
  'Copy Text(code block)(aria-label)',
  'Copied Text(code block)(aria-label)',
  'Page Not Found(404 not found page)',
  'Back to Home(404 not found page)',
  'Skip to Content(skip link)',
  'Open Sidebar(aria-label)',
  'Close Sidebar(aria-label)',
  'Collapse Sidebar(sidebar)(aria-label)',
  'Toggle Menu(home layout header)(aria-label)',
] as const;

const words: Record<string, string[]> = {
  'pt-BR': [
    'Buscar', 'Buscar', 'Abrir a busca', 'Fechar a busca', 'Nada encontrado', 'A busca falhou',
    'Nesta página', 'Sem seções', 'Sumário', 'Próxima página', 'Página anterior',
    'Escolha um idioma', 'Idioma', 'Tema', 'Trocar o tema', 'Claro', 'Escuro', 'Do sistema',
    'Copiar', 'Copiado', 'Página não encontrada', 'Voltar ao início', 'Pular para o conteúdo',
    'Abrir o menu lateral', 'Fechar o menu lateral', 'Recolher o menu lateral', 'Abrir o menu',
  ],
  es: [
    'Buscar', 'Buscar', 'Abrir la búsqueda', 'Cerrar la búsqueda', 'Sin resultados', 'La búsqueda falló',
    'En esta página', 'Sin secciones', 'Índice', 'Página siguiente', 'Página anterior',
    'Elige un idioma', 'Idioma', 'Tema', 'Cambiar el tema', 'Claro', 'Oscuro', 'Del sistema',
    'Copiar', 'Copiado', 'Página no encontrada', 'Volver al inicio', 'Saltar al contenido',
    'Abrir el menú lateral', 'Cerrar el menú lateral', 'Contraer el menú lateral', 'Abrir el menú',
  ],
  fr: [
    'Rechercher', 'Rechercher', 'Ouvrir la recherche', 'Fermer la recherche', 'Aucun résultat', 'La recherche a échoué',
    'Sur cette page', 'Aucune section', 'Sommaire', 'Page suivante', 'Page précédente',
    'Choisir une langue', 'Langue', 'Thème', 'Changer de thème', 'Clair', 'Sombre', 'Système',
    'Copier', 'Copié', 'Page introuvable', 'Retour à l’accueil', 'Aller au contenu',
    'Ouvrir le menu latéral', 'Fermer le menu latéral', 'Replier le menu latéral', 'Ouvrir le menu',
  ],
  de: [
    'Suchen', 'Suchen', 'Suche öffnen', 'Suche schließen', 'Keine Treffer', 'Suche fehlgeschlagen',
    'Auf dieser Seite', 'Keine Abschnitte', 'Inhalt', 'Nächste Seite', 'Vorherige Seite',
    'Sprache wählen', 'Sprache', 'Design', 'Design wechseln', 'Hell', 'Dunkel', 'System',
    'Kopieren', 'Kopiert', 'Seite nicht gefunden', 'Zur Startseite', 'Zum Inhalt springen',
    'Seitenleiste öffnen', 'Seitenleiste schließen', 'Seitenleiste einklappen', 'Menü öffnen',
  ],
  it: [
    'Cerca', 'Cerca', 'Apri la ricerca', 'Chiudi la ricerca', 'Nessun risultato', 'Ricerca non riuscita',
    'In questa pagina', 'Nessuna sezione', 'Indice', 'Pagina successiva', 'Pagina precedente',
    'Scegli una lingua', 'Lingua', 'Tema', 'Cambia tema', 'Chiaro', 'Scuro', 'Di sistema',
    'Copia', 'Copiato', 'Pagina non trovata', 'Torna all’inizio', 'Vai al contenuto',
    'Apri la barra laterale', 'Chiudi la barra laterale', 'Comprimi la barra laterale', 'Apri il menu',
  ],
  ja: [
    '検索', '検索', '検索を開く', '検索を閉じる', '見つかりません', '検索に失敗しました',
    'このページの内容', '見出しがありません', '目次', '次のページ', '前のページ',
    '言語を選ぶ', '言語', 'テーマ', 'テーマを切り替える', 'ライト', 'ダーク', 'システム',
    'コピー', 'コピーしました', 'ページが見つかりません', 'ホームに戻る', '本文へ移動',
    'サイドバーを開く', 'サイドバーを閉じる', 'サイドバーを折りたたむ', 'メニューを開く',
  ],
  'zh-CN': [
    '搜索', '搜索', '打开搜索', '关闭搜索', '没有结果', '搜索失败',
    '本页内容', '没有标题', '目录', '下一页', '上一页',
    '选择语言', '语言', '主题', '切换主题', '浅色', '深色', '跟随系统',
    '复制', '已复制', '页面不存在', '返回首页', '跳到正文',
    '打开侧边栏', '关闭侧边栏', '收起侧边栏', '打开菜单',
  ],
};

const names = Object.fromEntries(site.languages.map((l) => [l.code, l.name]));

export const translations = i18n
  .translations()
  .extend(uiTranslations())
  .add(
    Object.fromEntries(
      i18n.languages.map((lang) => [
        lang,
        {
          displayName: names[lang] ?? lang,
          ...Object.fromEntries((words[lang] ?? []).map((word, n) => [keys[n], word])),
        },
      ]),
    ) as never,
  );

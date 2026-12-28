//! The site's own words (menu, search box, notes) in each language of the
//! shell, in the order of `LANGUAGES`. The texts of the pages are in
//! `docs/pages/<language>/`; what the shell already translates (the help of
//! each builtin) comes from its catalogs.

/// `(folder, catalog code, html lang)` of each translation of the site.
pub const LANGUAGES: [(&str, &str, &str); 7] = [
    ("pt-BR", "pt_BR", "pt-BR"),
    ("es", "es", "es"),
    ("fr", "fr", "fr"),
    ("de", "de", "de"),
    ("it", "it", "it"),
    ("ja", "ja", "ja"),
    ("zh-CN", "zh_CN", "zh-CN"),
];

type Row = (&'static str, [&'static str; 7]);

const TEXT: &[Row] = &[
    (
        "Overview",
        [
            "Visão geral",
            "Resumen",
            "Présentation",
            "Überblick",
            "Panoramica",
            "概要",
            "概览",
        ],
    ),
    (
        "User guide",
        [
            "Guia de uso",
            "Guía de uso",
            "Guide d'utilisation",
            "Benutzerhandbuch",
            "Guida all'uso",
            "ユーザーガイド",
            "用户指南",
        ],
    ),
    (
        "Tools",
        [
            "Ferramentas",
            "Herramientas",
            "Outils",
            "Werkzeuge",
            "Strumenti",
            "ツール",
            "工具",
        ],
    ),
    (
        "Projects and machines",
        [
            "Projetos e máquinas",
            "Proyectos y máquinas",
            "Projets et machines",
            "Projekte und Rechner",
            "Progetti e macchine",
            "プロジェクトとマシン",
            "项目与机器",
        ],
    ),
    (
        "AI tools",
        [
            "Ferramentas de IA",
            "Herramientas de IA",
            "Outils d'IA",
            "KI-Werkzeuge",
            "Strumenti di IA",
            "AI ツール",
            "AI 工具",
        ],
    ),
    ("WSL", ["WSL", "WSL", "WSL", "WSL", "WSL", "WSL", "WSL"]),
    (
        "hzksh commands",
        [
            "Comandos hzksh",
            "Comandos hzksh",
            "Commandes hzksh",
            "hzksh-Befehle",
            "Comandi hzksh",
            "hzksh コマンド",
            "hzksh 命令",
        ],
    ),
    (
        "Builtin reference",
        [
            "Referência dos builtins",
            "Referencia de builtins",
            "Référence des builtins",
            "Builtin-Referenz",
            "Riferimento dei builtin",
            "ビルトイン一覧",
            "内置命令参考",
        ],
    ),
    (
        "Configuration",
        [
            "Configuração",
            "Configuración",
            "Configuration",
            "Konfiguration",
            "Configurazione",
            "設定",
            "配置",
        ],
    ),
    (
        "Writing plugins",
        [
            "Escrevendo plugins",
            "Escribir plugins",
            "Écrire des plugins",
            "Plugins schreiben",
            "Scrivere plugin",
            "プラグインを書く",
            "编写插件",
        ],
    ),
    (
        "What changed",
        [
            "O que mudou",
            "Qué cambió",
            "Nouveautés",
            "Was sich geändert hat",
            "Cosa è cambiato",
            "変更履歴",
            "更新内容",
        ],
    ),
    (
        "Opening a pull request",
        [
            "Abrindo um pull request",
            "Abrir un pull request",
            "Ouvrir une pull request",
            "Einen Pull Request öffnen",
            "Aprire una pull request",
            "プルリクエストの出し方",
            "提交拉取请求",
        ],
    ),
    (
        "Plugin API",
        [
            "API de plugins",
            "API de plugins",
            "API des plugins",
            "Plugin-API",
            "API dei plugin",
            "プラグイン API",
            "插件 API",
        ],
    ),
    (
        "Search the docs",
        [
            "Buscar na documentação",
            "Buscar en la documentación",
            "Chercher dans la documentation",
            "Dokumentation durchsuchen",
            "Cerca nella documentazione",
            "ドキュメントを検索",
            "搜索文档",
        ],
    ),
    (
        "serve, Ctrl+R, prompt colors…",
        [
            "serve, Ctrl+R, cores do prompt…",
            "serve, Ctrl+R, colores del prompt…",
            "serve, Ctrl+R, couleurs du prompt…",
            "serve, Ctrl+R, Prompt-Farben…",
            "serve, Ctrl+R, colori del prompt…",
            "serve、Ctrl+R、プロンプトの色…",
            "serve、Ctrl+R、提示符颜色…",
        ],
    ),
    (
        "Nothing matches",
        [
            "Nada corresponde a",
            "Nada coincide con",
            "Rien ne correspond à",
            "Nichts passt zu",
            "Niente corrisponde a",
            "一致するものがありません:",
            "没有匹配的内容：",
        ],
    ),
    (
        "Link to this section",
        [
            "Link para esta seção",
            "Enlace a esta sección",
            "Lien vers cette section",
            "Link zu diesem Abschnitt",
            "Link a questa sezione",
            "このセクションへのリンク",
            "本节链接",
        ],
    ),
    (
        "Language",
        [
            "Idioma", "Idioma", "Langue", "Sprache", "Lingua", "言語", "语言",
        ],
    ),
    (
        "generated from the source by",
        [
            "gerado a partir do código pelo",
            "generado a partir del código por",
            "généré à partir du code par",
            "aus dem Quellcode erzeugt von",
            "generato dal codice da",
            "ソースから生成:",
            "由源代码生成，工具：",
        ],
    ),
    (
        "This page is not translated yet: what follows is in English.",
        [
            "Esta página ainda não foi traduzida: o que vem abaixo está em inglês.",
            "Esta página aún no está traducida: lo que sigue está en inglés.",
            "Cette page n'est pas encore traduite : la suite est en anglais.",
            "Diese Seite ist noch nicht übersetzt: Der folgende Text ist auf Englisch.",
            "Questa pagina non è ancora tradotta: quello che segue è in inglese.",
            "このページはまだ翻訳されていません。以下は英語です。",
            "本页尚未翻译：以下内容为英文。",
        ],
    ),
    (
        "Builtin reference intro",
        [
            "Cada comando que o próprio shell executa, com o uso, o que faz e um exemplo. <code>help nome</code> mostra o mesmo no prompt.",
            "Cada comando que ejecuta la propia shell, con su uso, lo que hace y un ejemplo. <code>help nombre</code> muestra lo mismo en el prompt.",
            "Chaque commande que le shell exécute lui-même, avec son usage, ce qu'elle fait et un exemple. <code>help nom</code> affiche la même chose au prompt.",
            "Jeder Befehl, den die Shell selbst ausführt, mit Aufruf, Beschreibung und einem Beispiel. <code>help name</code> zeigt dasselbe am Prompt.",
            "Ogni comando che la shell esegue da sé, con l'uso, cosa fa e un esempio. <code>help nome</code> mostra lo stesso al prompt.",
            "シェル自身が実行するコマンドの使い方、説明、例です。プロンプトで <code>help 名前</code> を実行しても同じ内容が表示されます。",
            "shell 自身执行的每个命令，包括用法、说明和示例。在提示符下运行 <code>help 名称</code> 显示相同内容。",
        ],
    ),
];

/// `english` in the language at `index` of `LANGUAGES`; `None` is English.
pub fn text(english: &str, index: Option<usize>) -> String {
    let Some(index) = index else {
        return english.to_owned();
    };
    TEXT.iter()
        .find(|(key, _)| *key == english)
        .map_or_else(|| english.to_owned(), |(_, own)| own[index].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_has_seven_words_and_unknown_text_stays() {
        for (english, own) in TEXT {
            assert!(own.iter().all(|word| !word.is_empty()), "{english}");
        }
        assert_eq!(text("Tools", Some(0)), "Ferramentas");
        assert_eq!(text("Tools", None), "Tools");
        assert_eq!(text("not in the table", Some(3)), "not in the table");
        let codes: Vec<&str> = hzksh::i18n::LANGUAGES
            .iter()
            .map(|(code, _)| *code)
            .collect();
        let mine: Vec<&str> = LANGUAGES.iter().map(|(_, code, _)| *code).collect();
        assert_eq!(codes, mine, "the site follows the shell's languages");
    }
}

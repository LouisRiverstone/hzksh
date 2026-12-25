//! Messages in the system's language. Text is written in English; a
//! translation maps English phrases (replaced wherever they appear) and
//! whole messages with `{fields}` to its own. What it does not map stays in
//! English, and names of commands, options, config keys and exit codes are
//! never in a translation.
//!
//! The language comes from `[ui] language`, else `LC_ALL`, `LC_MESSAGES`
//! or `LANG`. Catalogs are built in and read the first time a message is
//! shown, so startup does not pay for them.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use regex::Regex;

use crate::config::Config;

/// The English texts translations may map.
const ENGLISH: &str = include_str!("../assets/i18n/en.toml");

/// `(code, catalog)` of each translation.
pub const LANGUAGES: [(&str, &str); 7] = [
    ("pt_BR", include_str!("../assets/i18n/pt_BR.toml")),
    ("es", include_str!("../assets/i18n/es.toml")),
    ("fr", include_str!("../assets/i18n/fr.toml")),
    ("de", include_str!("../assets/i18n/de.toml")),
    ("it", include_str!("../assets/i18n/it.toml")),
    ("ja", include_str!("../assets/i18n/ja.toml")),
    ("zh_CN", include_str!("../assets/i18n/zh_CN.toml")),
];

/// A parsed translation.
pub struct Catalog {
    pub code: &'static str,
    /// The language's name in itself (`português (Brasil)`).
    pub name: String,
    /// Longest first, so a phrase never replaces part of a longer one.
    phrases: Vec<(String, String)>,
    /// A message's pattern, the names of its fields in order, its translation.
    messages: Vec<(Regex, Vec<String>, String)>,
    /// Lines translated only when they are the whole line: labels, titles
    /// and the descriptions of `help`, too short or too long for a phrase.
    whole: HashMap<String, String>,
    /// How many English texts it maps.
    pub mapped: usize,
}

/// The `{name}` fields of a template, in order.
pub fn fields(template: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        found.push(rest[open + 1..open + close].to_owned());
        rest = &rest[open + close + 1..];
    }
    found
}

/// Fields that are always a number: `{open} open` must not take any line
/// that ends in "open".
const NUMERIC: [&str; 7] = ["closed", "code", "count", "days", "done", "failed", "open"];

/// The pattern of a template, as group 1: its text, with a group for each
/// field. It is the whole line, or what follows a `file: ` or comes before
/// a reason (`, ...`, `: ...`, ` (...)`).
fn pattern(template: &str) -> Option<Regex> {
    let mut body = String::new();
    let mut rest = template;
    let mut names = Vec::new();
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}')?;
        body.push_str(&regex::escape(&rest[..open]));
        let name = &rest[open + 1..close];
        names.push(name);
        body.push_str(match NUMERIC.contains(&name) {
            true => r"(\d+)",
            false => "(.+?)",
        });
        rest = &rest[close + 1..];
    }
    body.push_str(&regex::escape(rest));
    // A leading text field takes whatever comes before it anyway.
    let start = match template.starts_with('{') && !NUMERIC.contains(names.first()?) {
        true => "^",
        false => r"(?:^\s*|: )",
    };
    let end = match rest.is_empty() {
        true => "$",
        false => r"(?:$|[,;:] | \()",
    };
    Regex::new(&format!("{start}({body}){end}")).ok()
}

/// `own` with each `{name}` replaced, in one pass: a value that has braces
/// of its own stays as it is.
fn fill(own: &str, values: &HashMap<&str, &str>) -> String {
    let mut out = String::new();
    let mut rest = own;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let field = rest
            .find('}')
            .and_then(|close| Some((values.get(&rest[1..close])?, close)));
        match field {
            Some((value, close)) => {
                out.push_str(value);
                rest = &rest[close + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

impl Catalog {
    pub fn parse(code: &'static str, text: &str) -> Option<Catalog> {
        let table: toml::Table = text.parse().ok()?;
        let entries = |key: &str| -> Vec<(String, String)> {
            table
                .get(key)
                .and_then(toml::Value::as_table)
                .into_iter()
                .flatten()
                .filter_map(|(english, own)| Some((english.clone(), own.as_str()?.to_owned())))
                .collect()
        };
        let mut phrases = entries("phrases");
        phrases.sort_by_key(|(english, _)| std::cmp::Reverse(english.len()));
        // The longest first, so a short template ("removed {shown}") never
        // takes a line a longer one was written for.
        let mut templates = entries("messages");
        templates.sort_by_key(|(english, _)| std::cmp::Reverse(english.len()));
        let messages: Vec<(Regex, Vec<String>, String)> = templates
            .into_iter()
            .filter_map(|(english, own)| Some((pattern(&english)?, fields(&english), own)))
            .collect();
        let whole: HashMap<String, String> = entries("whole").into_iter().collect();
        Some(Catalog {
            code,
            name: table.get("name")?.as_str()?.to_owned(),
            mapped: phrases.len() + messages.len() + whole.len(),
            phrases,
            messages,
            whole,
        })
    }

    /// One line in this language.
    fn line(&self, line: &str) -> String {
        if let Some(own) = self.whole.get(line) {
            return own.clone();
        }
        let mut out = line.to_owned();
        for (pattern, names, own) in &self.messages {
            let Some(found) = pattern.captures(&out) else {
                continue;
            };
            let body = found.get(1).map_or(0..0, |body| body.range());
            let values: HashMap<&str, &str> = names
                .iter()
                .zip(found.iter().skip(2))
                .filter_map(|(name, value)| Some((name.as_str(), value?.as_str())))
                .collect();
            out.replace_range(body, &fill(own, &values));
            break;
        }
        for (english, own) in &self.phrases {
            if out.contains(english.as_str()) {
                out = out.replace(english.as_str(), own);
            }
        }
        out
    }

    /// `text` in this language, line by line.
    pub fn translate(&self, text: &str) -> String {
        text.split('\n')
            .map(|line| self.line(line))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// How many English texts there are to translate.
pub fn english_count() -> usize {
    let table: toml::Table = ENGLISH.parse().unwrap_or_default();
    ["phrases", "messages", "whole"]
        .iter()
        .filter_map(|key| table.get(*key).and_then(toml::Value::as_array))
        .map(Vec::len)
        .sum()
}

fn catalog(code: &str) -> Option<&'static Catalog> {
    static PARSED: OnceLock<Vec<Option<Catalog>>> = OnceLock::new();
    let parsed = PARSED.get_or_init(|| {
        LANGUAGES
            .iter()
            .map(|(code, text)| Catalog::parse(code, text))
            .collect()
    });
    let at = LANGUAGES.iter().position(|(known, _)| *known == code)?;
    parsed[at].as_ref()
}

/// The translation for a locale (`pt_BR.UTF-8`, `de_AT`, `zh_Hans_CN`),
/// `None` for English and for languages there is none for. A region
/// without its own falls back to the language's (`pt_PT` → `pt_BR`);
/// Chinese is simplified only.
pub fn code_for(locale: &str) -> Option<&'static str> {
    let base = locale
        .split(['.', '@'])
        .next()
        .unwrap_or_default()
        .replace('-', "_");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return None;
    }
    let lower = base.to_lowercase();
    if let Some((code, _)) = LANGUAGES
        .iter()
        .find(|(code, _)| code.to_lowercase() == lower)
    {
        return Some(code);
    }
    let language = lower.split('_').next().unwrap_or_default();
    if language == "zh" {
        let simplified =
            ["zh", "zh_cn", "zh_sg", "zh_hans", "zh_hans_cn"].contains(&lower.as_str());
        return simplified.then_some("zh_CN");
    }
    LANGUAGES
        .iter()
        .map(|(code, _)| *code)
        .find(|code| code.split('_').next() == Some(language))
}

/// No language set on purpose: `LC_ALL` and `LC_MESSAGES` unset and `LANG`
/// unset or `C`/`POSIX` (`LC_ALL=C` in a script keeps English).
fn defaults_to_c(var: &dyn Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    if set("LC_ALL") || set("LC_MESSAGES") {
        return false;
    }
    var("LANG").is_none_or(|lang| {
        let base = lang.split(['.', '@']).next().unwrap_or_default();
        base.is_empty() || base == "C" || base == "POSIX"
    })
}

static CURRENT: RwLock<Option<&'static str>> = RwLock::new(None);

/// Whether a language nobody chose may come from Windows: only where a
/// person reads (the prompt and `hzksh` subcommands), never for scripts and
/// `-c`, whose output other programs read in the locale they were given.
static WINDOWS_LANGUAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn allow_windows_language() {
    WINDOWS_LANGUAGE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Picks the language: `[ui] language` (`en` for English, `auto` or unset
/// for the system's), else the first of `LC_ALL`, `LC_MESSAGES`, `LANG`
/// that is set.
pub fn select(config: Option<&Config>, var: &dyn Fn(&str) -> Option<String>) {
    let chosen = config
        .and_then(|config| config.section("ui"))
        .and_then(|ui| ui.get("language"))
        .and_then(toml::Value::as_str)
        .filter(|value| *value != "auto")
        .map(str::to_owned);
    let configured = chosen.is_some();
    let locale = chosen.or_else(|| {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|name| var(name).filter(|value| !value.is_empty()))
    });
    let code = locale.as_deref().and_then(code_for).or_else(|| {
        // Under WSL the distribution starts in `C.UTF-8`, whatever language
        // Windows speaks: that one, unless a language was asked for.
        if configured
            || !WINDOWS_LANGUAGE.load(std::sync::atomic::Ordering::Relaxed)
            || !defaults_to_c(var)
            || crate::wsl::distro(var).is_none()
        {
            return None;
        }
        let data = hzksh_api::paths::data_home(var);
        crate::wsl::kept_windows_language(data.as_deref(), false)
            .as_deref()
            .and_then(code_for)
    });
    if let Ok(mut current) = CURRENT.write() {
        *current = code;
    }
}

/// The translation in use, if any.
pub fn current() -> Option<&'static Catalog> {
    let code = CURRENT.read().ok().and_then(|current| *current)?;
    catalog(code)
}

/// `text` in the language in use.
pub fn tr(text: &str) -> Cow<'_, str> {
    match current() {
        Some(catalog) => Cow::Owned(catalog.translate(text)),
        None => Cow::Borrowed(text),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_template_wins_over_a_short_one_inside_it() {
        let catalog = super::Catalog::parse("pt_BR", super::LANGUAGES[0].1).unwrap();
        assert_eq!(
            catalog.translate("162.9 GB can be freed; nothing was removed (measured in 22.3 s)"),
            "162.9 GB podem ser liberados; nada foi removido (medido em 22.3 s)"
        );
    }

    #[test]
    fn a_template_only_takes_its_whole_message() {
        let pt = super::Catalog::parse("pt_BR", super::LANGUAGES[0].1).unwrap();
        for line in [
            "secret A: `false` failed (exit status: 1)",
            "the port is open",
            "keep it for 3 days",
            "the exit code is wrong",
        ] {
            assert!(!pt.translate(line).contains("falharam"), "{line}");
            assert_eq!(pt.translate(line), line);
        }
        assert_ne!(pt.translate("2 failed"), "2 failed");
        assert_eq!(
            super::fill("{a} e {b}", &[("a", "{b}"), ("b", "x")].into()),
            "{b} e x"
        );
    }

    #[test]
    fn only_a_language_nobody_chose_falls_back_to_windows() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert!(defaults_to_c(&env(&[("LANG", "C.UTF-8")])));
        assert!(defaults_to_c(&env(&[])));
        assert!(!defaults_to_c(&env(&[
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C")
        ])));
        assert!(!defaults_to_c(&env(&[("LANG", "de_DE.UTF-8")])));
    }

    use std::collections::HashSet;

    use super::*;

    fn english() -> HashSet<String> {
        let table: toml::Table = ENGLISH.parse().unwrap();
        ["phrases", "messages", "whole"]
            .iter()
            .flat_map(|key| table[*key].as_array().unwrap().clone())
            .map(|value| value.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn every_translation_maps_english_texts_with_the_same_fields() {
        let english = english();
        for (code, text) in LANGUAGES {
            let table: toml::Table = text.parse().unwrap_or_else(|e| panic!("{code}: {e}"));
            assert!(table.get("name").is_some(), "{code}: name");
            for section in ["phrases", "messages", "whole"] {
                for (source, own) in table[section].as_table().unwrap() {
                    assert!(
                        english.contains(source),
                        "{code}: `{source}` is not in en.toml"
                    );
                    let own = own.as_str().unwrap();
                    assert!(!own.trim().is_empty(), "{code}: `{source}` is empty");
                    let mut want = fields(source);
                    let mut got = fields(own);
                    want.sort();
                    got.sort();
                    assert_eq!(want, got, "{code}: fields of `{source}`");
                }
            }
            let parsed = Catalog::parse(code, text).unwrap();
            assert_eq!(
                parsed.messages.len(),
                table["messages"].as_table().unwrap().len(),
                "{code}"
            );
        }
    }

    #[test]
    fn messages_and_phrases_are_translated_and_the_rest_kept() {
        let pt = Catalog::parse("pt_BR", LANGUAGES[0].1).unwrap();
        assert_eq!(
            pt.translate("cd: /nope: No such file or directory"),
            "cd: /nope: Arquivo ou diretório não encontrado"
        );
        assert_eq!(
            pt.translate("~/.config/hzksh/config.toml is valid"),
            "~/.config/hzksh/config.toml é válido"
        );
        assert_eq!(
            pt.translate("unknown key `prompt.desing`, did you mean `design`?"),
            "chave desconhecida `prompt.desing`, você quis dizer `design`?"
        );
        assert_eq!(
            pt.translate("missing `fi` to close the `if`"),
            "falta `fi` para fechar o `if`"
        );
        assert_eq!(pt.translate("something new"), "something new");
        assert_eq!(
            pt.translate("s.sh:1: missing `fi` to close the `if`, the file ended first"),
            "s.sh:1: falta `fi` para fechar o `if`, o arquivo terminou antes"
        );
        assert_eq!(
            pt.translate("your login shell is /bin/bash"),
            "seu shell de login é /bin/bash"
        );
        let ja = Catalog::parse("ja", LANGUAGES[5].1).unwrap();
        assert_eq!(
            ja.translate("missing `fi` to close the `if`"),
            "`if` を閉じる `fi` がありません"
        );
    }

    #[test]
    fn every_translation_has_every_whole_line() {
        let table: toml::Table = ENGLISH.parse().unwrap();
        let whole = table["whole"].as_array().unwrap();
        for (code, text) in LANGUAGES {
            let own: toml::Table = text.parse().unwrap();
            let own = own["whole"].as_table().unwrap();
            for line in whole {
                let line = line.as_str().unwrap();
                assert!(
                    own.contains_key(line),
                    "{code}: `{line}` has no translation"
                );
            }
        }
        let pt = Catalog::parse("pt_BR", LANGUAGES[0].1).unwrap();
        assert_eq!(pt.translate("Clock"), "Relógio");
        // Only the whole line: a phrase inside a longer line stays.
        assert_eq!(pt.translate("the Clock"), "the Clock");
        assert_eq!(pt.translate("usage: take DIR"), "uso: take DIR");
    }

    #[test]
    fn locales_pick_a_translation() {
        assert_eq!(code_for("pt_BR.UTF-8"), Some("pt_BR"));
        assert_eq!(code_for("pt_PT"), Some("pt_BR"));
        assert_eq!(code_for("de_AT.UTF-8"), Some("de"));
        assert_eq!(code_for("es-MX"), Some("es"));
        assert_eq!(code_for("zh_CN.UTF-8"), Some("zh_CN"));
        assert_eq!(code_for("zh_TW.UTF-8"), None);
        assert_eq!(code_for("ja_JP.eucJP"), Some("ja"));
        assert_eq!(code_for("C.UTF-8"), None);
        assert_eq!(code_for("en_US.UTF-8"), None);
        assert_eq!(code_for("ru_RU.UTF-8"), None);
    }
}

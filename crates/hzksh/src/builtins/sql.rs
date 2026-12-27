//! `sql FILE... ['QUERY'] [--json | --csv]`: SQL over CSV, JSON and SQLite
//! files with the SQLite inside the binary. A CSV or JSON file becomes a
//! table in memory named after the file (`sales.csv` is `sales`), read line
//! by line; a SQLite file is opened read-only. Without a query, a prompt
//! with Tab on the tables and columns.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: sql FILE... ['QUERY'] [--json | --csv]";
/// Rows inserted per transaction while loading.
const BATCH: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    Table,
    Json,
    Csv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Sqlite,
    Csv(char),
    Json,
}

fn error(text: &str) -> ShellError {
    ShellError::new("SQL", tr(text).into_owned())
}

fn sql_error(error: rusqlite::Error) -> ShellError {
    let text = format!("sql: {error}");
    ShellError::new("SQL", tr(&text).into_owned())
}

/// The table name a file gets: its name without the extension, letters,
/// digits and `_` only, never starting with a digit.
pub fn table_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut name: String = stem
        .chars()
        .map(|c| match c.is_alphanumeric() || c == '_' {
            true => c,
            false => '_',
        })
        .collect();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert_str(0, "t_");
    }
    name
}

fn quote_name(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What a file's extension says it holds.
fn kind_by_name(path: &Path) -> Option<Kind> {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "db" | "sqlite" | "sqlite3" | "db3" => Some(Kind::Sqlite),
        "csv" => Some(Kind::Csv(',')),
        "tsv" | "tab" => Some(Kind::Csv('\t')),
        "json" | "ndjson" | "jsonl" => Some(Kind::Json),
        _ => None,
    }
}

fn kind(path: &Path) -> Option<Kind> {
    if let Some(kind) = kind_by_name(path) {
        return Some(kind);
    }
    let mut start = [0u8; 16];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut start))
        .ok()?;
    let start = &start[..read];
    if start.starts_with(b"SQLite format 3") {
        return Some(Kind::Sqlite);
    }
    match start.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(b'[' | b'{') => Some(Kind::Json),
        Some(_) => Some(Kind::Csv(',')),
        None => None,
    }
}

/// A CSV cell as SQLite gets it: a number when it reads as one, NULL when
/// empty, text otherwise.
fn cell(text: String) -> SqlValue {
    if text.is_empty() {
        return SqlValue::Null;
    }
    let plain = !text.starts_with('+')
        && !(text.len() > 1 && text.starts_with('0') && !text.starts_with("0."));
    if plain && let Ok(number) = text.parse::<i64>() {
        return SqlValue::Integer(number);
    }
    if plain
        && let Ok(number) = text.parse::<f64>()
        && number.is_finite()
    {
        return SqlValue::Real(number);
    }
    SqlValue::Text(text)
}

fn json_cell(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::Bool(flag) => SqlValue::Integer(i64::from(*flag)),
        Value::Number(number) => match number.as_i64() {
            Some(n) => SqlValue::Integer(n),
            None => SqlValue::Real(number.as_f64().unwrap_or(0.0)),
        },
        Value::String(text) => SqlValue::Text(text.clone()),
        other => SqlValue::Text(other.to_string()),
    }
}

/// A table being filled, a transaction every [`BATCH`] rows.
struct Loader<'a> {
    db: &'a Connection,
    table: String,
    columns: Vec<String>,
    pending: usize,
}

impl<'a> Loader<'a> {
    fn new(db: &'a Connection, table: &str, columns: &[String]) -> Result<Loader<'a>, ShellError> {
        let mut seen: Vec<String> = Vec::new();
        for (at, column) in columns.iter().enumerate() {
            let mut name = column.trim().to_owned();
            if name.is_empty() {
                name = format!("c{}", at + 1);
            }
            while seen.iter().any(|own| own.eq_ignore_ascii_case(&name)) {
                name.push('_');
            }
            seen.push(name);
        }
        let list: Vec<String> = seen.iter().map(|name| quote_name(name)).collect();
        let create = format!(
            "CREATE TEMP TABLE {} ({})",
            quote_name(table),
            list.join(", ")
        );
        db.execute_batch(&create).map_err(sql_error)?;
        db.execute_batch("BEGIN").map_err(sql_error)?;
        Ok(Loader {
            db,
            table: table.to_owned(),
            columns: seen,
            pending: 0,
        })
    }

    fn add_column(&mut self, name: &str) -> Result<(), ShellError> {
        let alter = format!(
            "ALTER TABLE temp.{} ADD COLUMN {}",
            quote_name(&self.table),
            quote_name(name)
        );
        self.db.execute_batch(&alter).map_err(sql_error)?;
        self.columns.push(name.to_owned());
        Ok(())
    }

    fn insert(&mut self, mut values: Vec<SqlValue>) -> Result<(), ShellError> {
        values.resize(self.columns.len(), SqlValue::Null);
        let marks = vec!["?"; values.len()].join(", ");
        let insert = format!(
            "INSERT INTO temp.{} VALUES ({marks})",
            quote_name(&self.table)
        );
        let mut statement = self.db.prepare_cached(&insert).map_err(sql_error)?;
        statement
            .execute(rusqlite::params_from_iter(values))
            .map_err(sql_error)?;
        self.pending += 1;
        if self.pending >= BATCH {
            self.db.execute_batch("COMMIT; BEGIN").map_err(sql_error)?;
            self.pending = 0;
        }
        Ok(())
    }

    fn finish(self) -> Result<(), ShellError> {
        self.db.execute_batch("COMMIT").map_err(sql_error)
    }
}

/// Reads one CSV record, joining lines while a quote is open.
fn record(
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
) -> Option<std::io::Result<String>> {
    let mut text = match lines.next()? {
        Ok(line) => line,
        Err(error) => return Some(Err(error)),
    };
    while text.matches('"').count() % 2 == 1 {
        match lines.next() {
            Some(Ok(line)) => {
                text.push('\n');
                text.push_str(&line);
            }
            Some(Err(error)) => return Some(Err(error)),
            None => break,
        }
    }
    Some(Ok(text.trim_end_matches('\r').to_owned()))
}

fn load_csv(
    db: &Connection,
    table: &str,
    reader: impl BufRead,
    separator: char,
) -> Result<(), ShellError> {
    let mut lines = reader.lines();
    let Some(header) = record(&mut lines).transpose().map_err(io_error)? else {
        return Loader::new(db, table, &["c1".to_owned()])?.finish();
    };
    let header = header.trim_start_matches('\u{feff}');
    // A .csv split on `;` (spreadsheets in many languages) when that is
    // what the header holds more of.
    let separator =
        match separator == ',' && header.matches(';').count() > header.matches(',').count() {
            true => ';',
            false => separator,
        };
    let columns = hzksh_plugin_jsontools::table::split_quoted(header, separator);
    let mut loader = Loader::new(db, table, &columns)?;
    while let Some(line) = record(&mut lines) {
        let line = line.map_err(io_error)?;
        if line.is_empty() {
            continue;
        }
        let mut cells: Vec<SqlValue> =
            hzksh_plugin_jsontools::table::split_quoted(&line, separator)
                .into_iter()
                .map(cell)
                .collect();
        cells.truncate(loader.columns.len());
        loader.insert(cells)?;
    }
    loader.finish()
}

/// A table made from JSON objects: created with the first one's keys,
/// a column added for each new key.
struct JsonTable<'a> {
    db: &'a Connection,
    table: &'a str,
    loader: Option<Loader<'a>>,
}

impl<'a> JsonTable<'a> {
    fn insert(&mut self, object: &Map<String, Value>) -> Result<(), ShellError> {
        let loader = match &mut self.loader {
            Some(loader) => loader,
            None => {
                let mut keys: Vec<String> = object.keys().cloned().collect();
                if keys.is_empty() {
                    keys.push("value".to_owned());
                }
                self.loader.insert(Loader::new(self.db, self.table, &keys)?)
            }
        };
        for key in object.keys() {
            if !loader.columns.iter().any(|own| own == key) {
                loader.add_column(key)?;
            }
        }
        let values = loader
            .columns
            .iter()
            .map(|column| object.get(column).map_or(SqlValue::Null, json_cell))
            .collect();
        loader.insert(values)
    }

    fn insert_value(&mut self, value: &Value) -> Result<(), ShellError> {
        if let Value::Object(object) = value {
            return self.insert(object);
        }
        let mut wrapped = Map::new();
        wrapped.insert("value".to_owned(), value.clone());
        self.insert(&wrapped)
    }

    /// The items of an array, or of an object's first array.
    fn insert_document(&mut self, value: Value) -> Result<(), ShellError> {
        let items = match value {
            Value::Array(items) => items,
            Value::Object(map) => match map.into_iter().find(|(_, v)| v.is_array()) {
                Some((_, Value::Array(items))) => items,
                Some(_) | None => Vec::new(),
            },
            other => vec![other],
        };
        items.iter().try_for_each(|item| self.insert_value(item))
    }

    fn finish(self) -> Result<(), ShellError> {
        match self.loader {
            Some(loader) => loader.finish(),
            None => Loader::new(self.db, self.table, &["value".to_owned()])?.finish(),
        }
    }
}

/// An array of objects, an object holding one (its first array), or one
/// object per line, read line by line.
fn load_json(db: &Connection, table: &str, mut reader: impl BufRead) -> Result<(), ShellError> {
    let starts_array = reader
        .fill_buf()
        .map_err(io_error)?
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        == Some(&b'[');
    let bad = |error: serde_json::Error| {
        let text = format!("sql: {table}: not JSON: {error}");
        ShellError::new("SQL", tr(&text).into_owned())
    };
    let mut target = JsonTable {
        db,
        table,
        loader: None,
    };
    if starts_array {
        let value: Value = serde_json::from_reader(reader).map_err(bad)?;
        target.insert_document(value)?;
        return target.finish();
    }
    let mut lines = reader.lines();
    let mut objects = 0;
    while let Some(line) = lines.next() {
        let line = line.map_err(io_error)?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(Value::Object(object)) => {
                objects += 1;
                target.insert(&object)?;
            }
            // Not one object a line: a document over several lines.
            _ if objects == 0 => {
                let mut text = line;
                for rest in lines.by_ref() {
                    text.push('\n');
                    text.push_str(&rest.map_err(io_error)?);
                }
                let value: Value = serde_json::from_str(&text).map_err(bad)?;
                target.insert_document(value)?;
            }
            Ok(_) => {
                let text = format!("sql: {table}: one JSON object a line expected");
                return Err(error(&text));
            }
            Err(failure) => return Err(bad(failure)),
        }
    }
    target.finish()
}

fn uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::from("file:");
    for c in text.chars() {
        match c {
            '?' | '#' | '%' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push_str("?mode=ro");
    out
}

/// The database with every file in it.
fn open(files: &[PathBuf]) -> Result<Connection, ShellError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let kinds: Vec<(PathBuf, Kind)> = files
        .iter()
        .map(|path| {
            kind(path).map(|kind| (path.clone(), kind)).ok_or_else(|| {
                let text = format!("sql: {}: neither CSV, JSON nor SQLite", path.display());
                error(&text)
            })
        })
        .collect::<Result<_, _>>()?;
    let first_db = kinds.iter().position(|(_, kind)| *kind == Kind::Sqlite);
    let db = match first_db {
        Some(at) => Connection::open_with_flags(uri(&kinds[at].0), flags).map_err(sql_error)?,
        None => Connection::open_in_memory().map_err(sql_error)?,
    };
    for (at, (path, kind)) in kinds.iter().enumerate() {
        let table = table_name(path);
        let file = || {
            std::fs::File::open(path)
                .map(BufReader::new)
                .map_err(io_error)
        };
        match kind {
            Kind::Sqlite if Some(at) == first_db => {
                db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
                    .map_err(sql_error)?;
            }
            Kind::Sqlite => {
                let attach = format!("ATTACH ? AS {}", quote_name(&table));
                db.execute(&attach, [uri(path)]).map_err(sql_error)?;
            }
            Kind::Csv(separator) => load_csv(&db, &table, file()?, *separator)?,
            Kind::Json => load_json(&db, &table, file()?)?,
        }
    }
    Ok(db)
}

/// Column names and rows of `query`'s answer.
fn run_query(
    db: &Connection,
    query: &str,
) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ShellError> {
    let mut statement = db.prepare(query).map_err(sql_error)?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let count = columns.len();
    let mut rows = statement.query([]).map_err(sql_error)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let values = (0..count)
            .map(|at| {
                row.get_ref(at)
                    .ok()
                    .and_then(|value| SqlValue::try_from(value).ok())
                    .unwrap_or(SqlValue::Null)
            })
            .collect::<Vec<_>>();
        out.push(values);
    }
    Ok((columns, out))
}

fn text_of(value: &SqlValue) -> String {
    match value {
        SqlValue::Null => String::new(),
        SqlValue::Integer(n) => n.to_string(),
        SqlValue::Real(n) => n.to_string(),
        SqlValue::Text(text) => text.clone(),
        SqlValue::Blob(bytes) => tr(&format!("({} bytes)", bytes.len())).into_owned(),
    }
}

fn json_of(value: &SqlValue) -> Value {
    match value {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(n) => Value::from(*n),
        SqlValue::Real(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
        SqlValue::Text(text) => Value::String(text.clone()),
        SqlValue::Blob(_) => Value::String(text_of(value)),
    }
}

fn csv_field(text: &str) -> String {
    match text.contains([',', '"', '\n', '\r']) {
        true => format!("\"{}\"", text.replace('"', "\"\"")),
        false => text.to_owned(),
    }
}

/// The answer as `output` asks.
fn render(
    columns: &[String],
    rows: &[Vec<SqlValue>],
    output: Output,
    colors: &hzksh_api::ui::Colors,
) -> String {
    match output {
        Output::Json => {
            let items: Vec<Value> = rows
                .iter()
                .map(|row| {
                    let map: Map<String, Value> = columns
                        .iter()
                        .cloned()
                        .zip(row.iter().map(json_of))
                        .collect();
                    Value::Object(map)
                })
                .collect();
            hzksh_plugin_jsontools::pretty_value(&Value::Array(items), colors)
        }
        Output::Csv => {
            let mut out = String::new();
            for line in std::iter::once(columns.to_vec())
                .chain(rows.iter().map(|row| row.iter().map(text_of).collect()))
            {
                let fields: Vec<String> = line.iter().map(|text| csv_field(text)).collect();
                out.push_str(&fields.join(","));
                out.push('\n');
            }
            out
        }
        Output::Table if columns.is_empty() => String::new(),
        Output::Table => {
            let table: Vec<Vec<String>> = std::iter::once(columns.to_vec())
                .chain(rows.iter().map(|row| row.iter().map(text_of).collect()))
                .collect();
            hzksh_plugin_jsontools::table::render(&table, true, &|text| colors.strong(None, text))
        }
    }
}

fn answer(
    db: &Connection,
    query: &str,
    output: Output,
    colors: &hzksh_api::ui::Colors,
    io: &mut StdIo,
) -> Result<(), ShellError> {
    let (columns, rows) = run_query(db, query)?;
    io.stdout
        .write_all(render(&columns, &rows, output, colors).as_bytes())
        .map_err(io_error)
}

pub fn sql(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut output = Output::Table;
    let mut files = Vec::new();
    let mut query: Option<String> = None;
    for arg in &args[1..] {
        match arg.as_str() {
            "--json" => output = Output::Json,
            "--csv" => output = Output::Csv,
            text if text.starts_with('-') && text.len() > 1 => {
                return Err(ShellError::new("BUILTIN_USAGE", tr(USAGE).into_owned()));
            }
            text => {
                let path = shell.cwd.join(text);
                // A missing `x.csv` is a file that is not there, not a query.
                let named = !text.contains(char::is_whitespace) && kind_by_name(&path).is_some();
                match (path.is_file(), &query) {
                    (true, _) => files.push(path),
                    (false, None) if !named => query = Some(text.to_owned()),
                    (false, _) => {
                        let text = format!("sql: {text}: no such file");
                        return Err(error(&text));
                    }
                }
            }
        }
    }
    if files.is_empty() {
        if let Some(text) = &query {
            let text = format!("sql: {text}: no such file");
            return Err(error(&text));
        }
        return Err(ShellError::new("BUILTIN_USAGE", tr(USAGE).into_owned()));
    }
    let db = open(&files)?;
    let terminal = crate::picker::at_terminal(io);
    let colors = hzksh_api::ui::Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    if let Some(query) = query {
        answer(&db, &query, output, &colors, io)?;
        return Ok(0);
    }
    if !terminal {
        let mut text = String::new();
        io.stdin.read_to_string(&mut text).map_err(io_error)?;
        answer(&db, &text, output, &colors, io)?;
        return Ok(0);
    }
    prompt(&db, output, &colors, io)
}

const KEYWORDS: [&str; 34] = [
    "SELECT", "FROM", "WHERE", "GROUP", "BY", "ORDER", "LIMIT", "OFFSET", "JOIN", "LEFT", "ON",
    "AS", "AND", "OR", "NOT", "IN", "IS", "NULL", "LIKE", "BETWEEN", "HAVING", "DISTINCT", "COUNT",
    "SUM", "AVG", "MIN", "MAX", "DESC", "ASC", "CASE", "WHEN", "THEN", "ELSE", "END",
];

/// The tables and their columns, for Tab.
fn names(db: &Connection) -> Vec<String> {
    let mut names = Vec::new();
    let listed = "SELECT name FROM temp.sqlite_master WHERE type IN ('table','view') \
                  UNION SELECT name FROM main.sqlite_master WHERE type IN ('table','view')";
    let tables: Vec<String> = db
        .prepare(listed)
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .unwrap_or_default();
    for table in tables {
        let info = format!("PRAGMA table_info({})", quote_name(&table));
        let columns: Vec<String> = db
            .prepare(&info)
            .and_then(|mut statement| statement.query_map([], |row| row.get(1))?.collect())
            .unwrap_or_default();
        names.push(table);
        for column in columns {
            if !names.contains(&column) {
                names.push(column);
            }
        }
    }
    names
}

/// Tab in the prompt: tables, columns, then the keywords.
pub struct Words(pub Vec<String>);

impl reedline::Completer for Words {
    fn complete(&mut self, line: &str, pos: usize) -> reedline::CompletionResult {
        let pos = pos.min(line.len());
        let start = line[..pos]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |at| at + 1);
        let typed = line[start..pos].to_lowercase();
        let found: Vec<reedline::Suggestion> = self
            .0
            .iter()
            .map(String::as_str)
            .chain(KEYWORDS)
            .filter(|word| word.to_lowercase().starts_with(&typed))
            .map(|word| reedline::Suggestion {
                value: word.to_owned(),
                span: reedline::Span::new(start, pos),
                append_whitespace: true,
                ..reedline::Suggestion::default()
            })
            .collect();
        reedline::CompletionResult::fresh(found)
    }
}

struct Prompt;

impl reedline::Prompt for Prompt {
    fn render_prompt_left(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("sql")
    }
    fn render_prompt_right(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("")
    }
    fn render_prompt_indicator(&self, _: reedline::PromptEditMode) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("> ")
    }
    fn render_prompt_multiline_indicator(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("... ")
    }
    fn render_prompt_history_search_indicator(
        &self,
        _: reedline::PromptHistorySearch,
    ) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("")
    }
}

fn prompt(
    db: &Connection,
    output: Output,
    colors: &hzksh_api::ui::Colors,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    use reedline::{
        ColumnarMenu, Emacs, KeyCode, KeyModifiers, MenuBuilder, ReedlineEvent, ReedlineMenu,
    };
    let mut keys = reedline::default_emacs_keybindings();
    keys.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu("sql_menu".to_owned()),
            ReedlineEvent::MenuNext,
        ]),
    );
    let mut editor = reedline::Reedline::create()
        .with_completer(Box::new(Words(names(db))))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            ColumnarMenu::default().with_name("sql_menu"),
        )))
        .with_edit_mode(Box::new(Emacs::new(keys)))
        .with_quick_completions(true)
        .with_partial_completions(true);
    let hint = tr(".tables lists the tables, .quit or Ctrl+D leaves");
    writeln!(io.stderr, "{hint}").map_err(io_error)?;
    loop {
        let line = match editor.read_line(&Prompt) {
            Ok(reedline::Signal::Success(line)) => line,
            Ok(reedline::Signal::CtrlC(_)) => continue,
            Ok(_) | Err(_) => return Ok(0),
        };
        let line = line.trim();
        match line {
            "" => continue,
            ".quit" | ".exit" | "exit" | "quit" => return Ok(0),
            ".tables" => {
                let query = "SELECT name FROM temp.sqlite_master WHERE type='table' \
                             UNION SELECT name FROM main.sqlite_master WHERE type IN ('table','view') ORDER BY 1";
                answer(db, query, Output::Table, colors, io)?;
            }
            query => {
                if let Err(error) = answer(db, query, output, colors, io) {
                    writeln!(io.stderr, "{}", error.message).map_err(io_error)?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    fn rows(db: &Connection, query: &str) -> Vec<Vec<String>> {
        let (_, rows) = run_query(db, query).unwrap();
        rows.iter()
            .map(|row| row.iter().map(text_of).collect())
            .collect()
    }

    #[test]
    fn file_names_become_table_names() {
        assert_eq!(table_name(Path::new("dados.csv")), "dados");
        assert_eq!(
            table_name(Path::new("/x/my-sales 2026.json")),
            "my_sales_2026"
        );
        assert_eq!(table_name(Path::new("2026.csv")), "t_2026");
    }

    #[test]
    fn csv_cells_are_typed_and_quotes_can_span_lines() {
        let db = memory();
        let text = "name,age,note,zip\nana,30,\"a, b\",01234\nbia,4.5,\"two\nlines\",\nrui,,x\n";
        load_csv(&db, "people", text.as_bytes(), ',').unwrap();
        assert_eq!(
            rows(
                &db,
                "SELECT name, typeof(age), note, zip FROM people WHERE age > 4 ORDER BY age"
            ),
            [
                ["bia", "real", "two\nlines", ""],
                ["ana", "integer", "a, b", "01234"]
            ]
        );
        assert_eq!(
            rows(&db, "SELECT count(*) FROM people WHERE age IS NULL"),
            [["1"]]
        );
        let db = memory();
        load_csv(&db, "semi", "a;b\n1;2\n".as_bytes(), ',').unwrap();
        assert_eq!(rows(&db, "SELECT a + b FROM semi"), [["3"]]);
    }

    #[test]
    fn json_arrays_wrapped_arrays_and_lines_of_objects_load() {
        let db = memory();
        load_json(
            &db,
            "a",
            r#"[{"id":1,"ok":true},{"id":2,"tags":["x"],"name":"b"}]"#.as_bytes(),
        )
        .unwrap();
        assert_eq!(
            rows(&db, "SELECT id, ok, tags, name FROM a ORDER BY id"),
            [["1", "1", "", ""], ["2", "", "[\"x\"]", "b"]]
        );
        load_json(&db, "b", "{\"id\":1}\n\n{\"id\":2,\"v\":3.5}\n".as_bytes()).unwrap();
        assert_eq!(rows(&db, "SELECT sum(id), max(v) FROM b"), [["3", "3.5"]]);
        load_json(&db, "c", "{\n \"items\": [{\"k\": \"v\"}]\n}\n".as_bytes()).unwrap();
        assert_eq!(rows(&db, "SELECT k FROM c"), [["v"]]);
        assert!(load_json(&db, "d", "[1,".as_bytes()).is_err());
    }

    #[test]
    fn answers_come_as_a_table_json_or_csv() {
        let db = memory();
        let colors = hzksh_api::ui::Colors::default();
        let (columns, rows) = run_query(&db, "SELECT 1 AS n, 'a,b' AS t, NULL AS z").unwrap();
        assert_eq!(
            render(&columns, &rows, Output::Csv, &colors),
            "n,t,z\n1,\"a,b\",\n"
        );
        assert_eq!(
            render(&columns, &rows, Output::Json, &colors).replace(char::is_whitespace, ""),
            r#"[{"n":1,"t":"a,b","z":null}]"#
        );
        assert!(render(&columns, &rows, Output::Table, &colors).starts_with("n  t"));
    }

    #[test]
    fn tab_offers_tables_columns_and_keywords() {
        let mut words = Words(vec!["people".into(), "name".into()]);
        let values = |words: &mut Words, line: &str| {
            reedline::Completer::complete(words, line, line.len())
                .suggestions()
                .iter()
                .map(|s| s.value.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&mut words, "select na"), ["name"]);
        assert_eq!(values(&mut words, "select * from pe"), ["people"]);
        assert_eq!(values(&mut words, "sel"), ["SELECT"]);
    }
}

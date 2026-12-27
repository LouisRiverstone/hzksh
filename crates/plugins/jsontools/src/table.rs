//! `table [-s SEP] [FILE]`: rows of text, CSV or JSON lined up in
//! columns. JSON is read when the input starts with `[` or `{`: an array
//! of objects gives one column per key; text splits on runs of spaces, or
//! on `SEP` (with quotes as CSV has them when `SEP` is `,` or `;`).

use serde_json::Value;
use unicode_width::UnicodeWidthStr;

/// One CSV line split on `separator`, `"a ""b"""` read as `a "b"`.
pub fn split_quoted(line: &str, separator: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (c, false) if c == separator => fields.push(std::mem::take(&mut field)),
            (c, _) => field.push(c),
        }
    }
    fields.push(field);
    fields
}

fn cell(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Rows of a JSON document, the first the header when there is one.
pub fn from_json(value: &Value) -> Vec<Vec<String>> {
    match value {
        Value::Array(items) if items.iter().all(Value::is_object) && !items.is_empty() => {
            let mut columns: Vec<String> = Vec::new();
            for item in items {
                for key in item.as_object().into_iter().flat_map(|map| map.keys()) {
                    if !columns.contains(key) {
                        columns.push(key.clone());
                    }
                }
            }
            let rows = items.iter().map(|item| {
                columns
                    .iter()
                    .map(|key| item.get(key).map(cell).unwrap_or_default())
                    .collect()
            });
            std::iter::once(columns.clone()).chain(rows).collect()
        }
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Array(cells) => cells.iter().map(cell).collect(),
                other => vec![cell(other)],
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| vec![key.clone(), cell(item)])
            .collect(),
        other => vec![vec![cell(other)]],
    }
}

/// Rows of text: split on `separator`, or on runs of whitespace.
pub fn from_text(text: &str, separator: Option<&str>) -> Vec<Vec<String>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| match separator {
            Some(sep) if sep == "," || sep == ";" => {
                split_quoted(line, sep.chars().next().unwrap_or(','))
            }
            Some("\\t") => line.split('\t').map(str::to_owned).collect(),
            Some(sep) => line.split(sep).map(str::to_owned).collect(),
            None => line.split_whitespace().map(str::to_owned).collect(),
        })
        .collect()
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.trim_end_matches('%').parse::<f64>().is_ok()
}

/// The rows lined up, two spaces between columns; columns of numbers are
/// aligned right. `header` paints the first row with `paint`.
pub fn render(rows: &[Vec<String>], header: bool, paint: &dyn Fn(&str) -> String) -> String {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..count)
        .map(|column| {
            rows.iter()
                .filter_map(|row| row.get(column))
                .map(|text| text.width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let body = match header {
        true => rows.get(1..).unwrap_or_default(),
        false => rows,
    };
    let numeric: Vec<bool> = (0..count)
        .map(|column| {
            let cells: Vec<&String> = body
                .iter()
                .filter_map(|row| row.get(column))
                .filter(|text| !text.is_empty())
                .collect();
            !cells.is_empty() && cells.iter().all(|text| is_number(text))
        })
        .collect();
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        let mut line = String::new();
        for (column, text) in row.iter().enumerate() {
            let gap = " ".repeat(widths[column].saturating_sub(text.width()));
            let last = column + 1 == row.len();
            let padded = match (numeric[column], last) {
                (true, _) => format!("{gap}{text}"),
                (false, true) => text.clone(),
                (false, false) => format!("{text}{gap}"),
            };
            match header && index == 0 {
                true => line.push_str(&paint(&padded)),
                false => line.push_str(&padded),
            }
            if !last {
                line.push_str("  ");
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_objects_become_columns() {
        let value: Value = serde_json::from_str(
            r#"[{"name":"api","port":3000},{"name":"db","port":5432,"up":true}]"#,
        )
        .unwrap();
        let rows = from_json(&value);
        assert_eq!(rows[0], ["name", "port", "up"]);
        assert_eq!(
            render(&rows, true, &|text| text.to_owned()),
            "name  port  up\napi   3000\ndb    5432  true\n"
        );
    }

    #[test]
    fn csv_keeps_quoted_separators() {
        let rows = from_text("a,b\n\"x, y\",\"say \"\"hi\"\"\"\n", Some(","));
        assert_eq!(rows[1], ["x, y", "say \"hi\""]);
    }

    #[test]
    fn wide_characters_and_numbers_line_up() {
        let rows = from_text("名前 数\nab 7\nc 120\n", None);
        assert_eq!(
            render(&rows, true, &|text| text.to_owned()),
            "名前   数\nab      7\nc     120\n"
        );
    }
}

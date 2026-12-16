//! Plugin options from `config.toml`.

/// Options a plugin receives from its `[plugins.<name>]` table in `config.toml`.
#[derive(Debug, Clone, Default)]
pub struct PluginConfig {
    table: toml::Table,
}

impl PluginConfig {
    /// Wraps the plugin's table (`[plugins.<name>]`).
    pub fn new(table: toml::Table) -> Self {
        Self { table }
    }

    /// A boolean option, or `default` when missing or not a boolean.
    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.table
            .get(key)
            .and_then(toml::Value::as_bool)
            .unwrap_or(default)
    }

    /// An integer option, or `default` when missing or not an integer.
    pub fn int(&self, key: &str, default: i64) -> i64 {
        self.table
            .get(key)
            .and_then(toml::Value::as_integer)
            .unwrap_or(default)
    }

    /// A string option, or `default` when missing or not a string.
    pub fn str<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.table
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or(default)
    }

    /// The whole table, for options of other types (arrays, tables).
    pub fn raw(&self) -> &toml::Table {
        &self.table
    }
}

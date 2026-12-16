/// Options a plugin receives from its `[plugins.<name>]` table in `config.toml`.
#[derive(Debug, Clone, Default)]
pub struct PluginConfig {
    table: toml::Table,
}

impl PluginConfig {
    pub fn new(table: toml::Table) -> Self {
        Self { table }
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.table
            .get(key)
            .and_then(toml::Value::as_bool)
            .unwrap_or(default)
    }

    pub fn int(&self, key: &str, default: i64) -> i64 {
        self.table
            .get(key)
            .and_then(toml::Value::as_integer)
            .unwrap_or(default)
    }

    pub fn str<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.table
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or(default)
    }

    pub fn raw(&self) -> &toml::Table {
        &self.table
    }
}

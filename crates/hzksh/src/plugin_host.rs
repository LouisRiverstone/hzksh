//! Loads compiled-in plugins and isolates their failures: a plugin that
//! errors during `init` or panics at any point is switched off for the
//! session, the shell keeps running.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use hzksh_api::{API_VERSION, Conflict, Plugin, PluginConfig, PluginError, Registry};

use crate::ShellError;

pub struct PluginHost {
    pub registry: Registry,
    disabled: RwLock<HashSet<&'static str>>,
}

/// Result of loading: the host plus one error per plugin that failed.
pub struct Loaded {
    pub host: PluginHost,
    pub failures: Vec<ShellError>,
    /// How long each enabled plugin took to initialize, in load order.
    pub timings: Vec<(&'static str, Duration)>,
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_owned();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "unknown panic".to_owned()
}

fn init_one(
    plugin: &dyn Plugin,
    registry: &mut Registry,
    config: &PluginConfig,
) -> Result<(), ShellError> {
    let name = plugin.name();
    if plugin.api_version() != API_VERSION {
        return Err(ShellError::new(
            "PLUGIN_API_MISMATCH",
            format!(
                "plugin {name} was built for plugin API v{}, this hzksh {} has v{API_VERSION}; \
                 it is off until it is rebuilt against hzksh-api v{API_VERSION} \
                 (`hzksh rebuild` for plugins added with `hzksh plugin add`)",
                plugin.api_version(),
                env!("CARGO_PKG_VERSION")
            ),
        ));
    }
    registry.set_owner(name);
    let outcome =
        crate::crash::quietly(|| catch_unwind(AssertUnwindSafe(|| plugin.init(registry, config))));
    let failure = match outcome {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => ShellError::new(
            "PLUGIN_INIT_FAILED",
            format!("plugin {name}: {}", error.message),
        ),
        Err(payload) => ShellError::new(
            "PLUGIN_PANICKED",
            format!("plugin {name}: {}", panic_message(payload.as_ref())),
        ),
    };
    registry.remove_owner(name);
    Err(failure)
}

fn conflict_error(conflict: &Conflict) -> ShellError {
    let Conflict {
        kind,
        name,
        holder,
        refused,
    } = conflict;
    let message = match *kind {
        "command" => format!(
            "plugin {refused}: plugin {holder} already has the command `{name}`, and keeps it"
        ),
        _ => format!(
            "plugin {refused}: plugin {holder} already completes `{name}`, and keeps doing it"
        ),
    };
    ShellError::new("PLUGIN_CONFLICT", message)
}

impl PluginHost {
    /// A host with no plugin loaded.
    pub fn empty() -> Self {
        PluginHost {
            registry: Registry::default(),
            disabled: RwLock::new(HashSet::new()),
        }
    }

    /// Initializes every plugin for which `enabled(name)` holds, in order.
    pub fn load(
        plugins: &[Box<dyn Plugin>],
        configs: &HashMap<String, PluginConfig>,
        enabled: impl Fn(&str) -> bool,
    ) -> Loaded {
        let mut registry = Registry::default();
        let empty = PluginConfig::default();
        let mut timings = Vec::new();
        let mut failures = Vec::new();
        for plugin in plugins.iter().filter(|plugin| enabled(plugin.name())) {
            let config = configs.get(plugin.name()).unwrap_or(&empty);
            let started = Instant::now();
            let outcome = init_one(plugin.as_ref(), &mut registry, config);
            timings.push((plugin.name(), started.elapsed()));
            failures.extend(outcome.err());
            failures.extend(registry.take_conflicts().iter().map(conflict_error));
        }
        Loaded {
            host: PluginHost {
                registry,
                disabled: RwLock::new(HashSet::new()),
            },
            failures,
            timings,
        }
    }

    pub fn is_disabled(&self, owner: &str) -> bool {
        self.disabled
            .read()
            .map(|set| set.contains(owner))
            .unwrap_or(true)
    }

    fn disable(&self, owner: &'static str) {
        if let Ok(mut set) = self.disabled.write() {
            set.insert(owner);
        }
    }

    /// Runs a call into plugin code. A panic disables `owner` for the rest of
    /// the session and is reported as `PLUGIN_PANICKED`.
    pub fn guard<T>(
        &self,
        owner: &'static str,
        call: impl FnOnce() -> Result<T, PluginError>,
    ) -> Result<T, ShellError> {
        if self.is_disabled(owner) {
            return Err(ShellError::new(
                "PLUGIN_DISABLED",
                format!("plugin {owner} was disabled after a failure"),
            ));
        }
        match crate::crash::quietly(|| catch_unwind(AssertUnwindSafe(call))) {
            Ok(result) => result.map_err(ShellError::from),
            Err(payload) => {
                self.disable(owner);
                Err(ShellError::new(
                    "PLUGIN_PANICKED",
                    format!("plugin {owner}: {}", panic_message(payload.as_ref())),
                ))
            }
        }
    }
}

/// Runs the plugin command `name` with `args` (its name first), its output
/// kept: the status and what it printed. None when no enabled plugin has
/// that command.
pub fn run_captured(shell: &mut crate::shell::Shell, args: &[String]) -> Option<(i32, String)> {
    let entry = shell.plugins.registry.commands.get(args.first()?)?;
    if shell.plugins.is_disabled(entry.owner) {
        return None;
    }
    let (owner, command) = (entry.owner, std::sync::Arc::clone(&entry.item));
    let host = std::sync::Arc::clone(&shell.plugins);
    let (mut stdin, mut stdout, mut stderr) = (std::io::empty(), Vec::new(), std::io::sink());
    let mut io = hzksh_api::Io {
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
        color: false,
    };
    let status = host
        .guard(owner, || command.run(args, &mut io, shell))
        .unwrap_or(1);
    Some((status, String::from_utf8_lossy(&stdout).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Good;
    impl Plugin for Good {
        fn name(&self) -> &'static str {
            "good"
        }
        fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
            registry.alias("g", config.str("target", "git"));
            Ok(())
        }
    }

    struct Failing;
    impl Plugin for Failing {
        fn name(&self) -> &'static str {
            "failing"
        }
        fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
            registry.alias("half", "registered");
            Err(PluginError::new("BOOM", "nope"))
        }
    }

    struct Panicking;
    impl Plugin for Panicking {
        fn name(&self) -> &'static str {
            "panicking"
        }
        fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
            registry.alias("p", "x");
            panic!("init exploded")
        }
    }

    struct OldApi;
    impl Plugin for OldApi {
        fn name(&self) -> &'static str {
            "old"
        }
        fn api_version(&self) -> u32 {
            0
        }
        fn init(&self, _: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
            Ok(())
        }
    }

    fn plugins() -> Vec<Box<dyn Plugin>> {
        vec![
            Box::new(Failing),
            Box::new(Panicking),
            Box::new(OldApi),
            Box::new(Good),
        ]
    }

    #[test]
    fn failed_plugins_leave_nothing_behind_and_others_load() {
        let mut configs = HashMap::new();
        let mut table = toml::Table::new();
        table.insert("target".into(), "git status".into());
        configs.insert("good".to_owned(), PluginConfig::new(table));

        let loaded = PluginHost::load(&plugins(), &configs, |_| true);

        let codes: Vec<_> = loaded.failures.iter().map(|f| f.code).collect();
        assert_eq!(
            codes,
            [
                "PLUGIN_INIT_FAILED",
                "PLUGIN_PANICKED",
                "PLUGIN_API_MISMATCH"
            ]
        );
        let mismatch = &loaded.failures[2].message;
        assert!(
            mismatch.starts_with("plugin old was built for plugin API v0, this hzksh ")
                && mismatch.contains(&format!("against hzksh-api v{API_VERSION}")),
            "{mismatch}"
        );
        let aliases: Vec<_> = loaded
            .host
            .registry
            .aliases
            .iter()
            .map(|a| a.item.clone())
            .collect();
        assert_eq!(aliases, [("g".to_owned(), "git status".to_owned())]);
    }

    #[test]
    fn disabled_plugins_are_skipped() {
        let loaded = PluginHost::load(&plugins(), &HashMap::new(), |name| name == "good");
        assert!(loaded.failures.is_empty());
        assert_eq!(loaded.host.registry.aliases.len(), 1);
    }

    struct Claim(&'static str, bool);
    impl hzksh_api::Command for Claim {
        fn run(
            &self,
            _: &[String],
            _: &mut hzksh_api::Io<'_>,
            _: &mut dyn hzksh_api::Shell,
        ) -> Result<i32, PluginError> {
            Ok(0)
        }
    }
    impl Plugin for Claim {
        fn name(&self) -> &'static str {
            self.0
        }
        fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
            registry.command("same", Claim(self.0, self.1));
            match self.1 {
                true => Err(PluginError::new("BOOM", "nope")),
                false => Ok(()),
            }
        }
    }

    #[test]
    fn the_first_of_a_name_keeps_it() {
        let claims: Vec<Box<dyn Plugin>> = vec![
            Box::new(Claim("first", false)),
            Box::new(Claim("second", false)),
            Box::new(Claim("third", true)),
        ];
        let loaded = PluginHost::load(&claims, &HashMap::new(), |_| true);
        assert_eq!(loaded.host.registry.commands["same"].owner, "first");
        let codes: Vec<_> = loaded.failures.iter().map(|f| f.code).collect();
        assert_eq!(codes, ["PLUGIN_CONFLICT", "PLUGIN_INIT_FAILED"]);
        assert!(loaded.failures[0].message.contains("`same`"));
    }

    #[test]
    fn bundled_plugins_do_not_claim_the_same_names() {
        let loaded = PluginHost::load(&crate::bundle::bundled_plugins(), &HashMap::new(), |_| true);
        assert_eq!(loaded.failures, []);
    }

    #[test]
    fn guard_disables_plugin_after_panic() {
        let host = PluginHost::load(&[], &HashMap::new(), |_| true).host;

        let ok = host.guard("seg", || Ok(1));
        assert_eq!(ok, Ok(1));

        let panicked: Result<(), _> = host.guard("seg", || panic!("render exploded"));
        assert_eq!(panicked.map_err(|e| e.code), Err("PLUGIN_PANICKED"));

        let after = host.guard("seg", || Ok(2));
        assert_eq!(after.map_err(|e| e.code), Err("PLUGIN_DISABLED"));
        assert_eq!(host.guard("other", || Ok(3)), Ok(3));
    }
}

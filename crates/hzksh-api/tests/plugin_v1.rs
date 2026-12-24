//! A plugin written against API v1 from outside the crate, the way a
//! third-party plugin is. It uses each part of the stable surface; a change
//! that breaks a v1 plugin stops this file from compiling.
#![allow(clippy::unwrap_used)]

use hzksh_api::{
    API_VERSION, Command, HookEvent, Io, Plugin, PluginConfig, PluginError, PromptCtx, Registry,
    Segment, SegmentOut, Shell, Side,
};

struct V1;

struct Greet;

impl Command for Greet {
    fn run(&self, args: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        writeln!(
            io.stdout,
            "hi {}",
            args.get(1).map_or("there", String::as_str)
        )
        .map_err(|error| PluginError::new("V1_WRITE", error.to_string()))?;
        Ok(0)
    }
}

struct Count;

impl hzksh_api::Hook for Count {
    fn call(&self, event: &HookEvent<'_>, _: &mut dyn Shell) -> Result<(), PluginError> {
        // New events may come in a minor version, hence the `_` arm.
        match event {
            HookEvent::Precmd | HookEvent::Postexec { .. } => Ok(()),
            _ => Ok(()),
        }
    }
}

struct Mark;

impl Segment for Mark {
    fn name(&self) -> &'static str {
        "v1_mark"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(Some(SegmentOut::new("v1", 244)))
    }
}

impl Plugin for V1 {
    fn name(&self) -> &'static str {
        "v1"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.alias("v1", &format!("echo {}", config.str("word", "one")));
        registry.abbr("v1a", "echo abbr");
        registry.command("v1greet", Greet);
        registry.hook(Count);
        registry.segment(Mark);
        registry.pair('<', '>');
        Ok(())
    }
}

#[test]
fn a_v1_plugin_builds_and_registers() {
    let plugin = V1;
    assert_eq!(plugin.api_version(), API_VERSION);
    assert_eq!(API_VERSION, 1, "a new API_VERSION needs a new test plugin");
    let mut registry = Registry::default();
    plugin
        .init(&mut registry, &PluginConfig::default())
        .unwrap();
}

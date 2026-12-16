//! Versions of the languages added on top of the original set: java,
//! dotnet, ruby, lua, perl, scala, haskell, flutter, laravel, package.

use std::path::{Path, PathBuf};

use hzksh_api::PromptCtx;

use crate::managers::{JENV, LUAENV, PLENV, RBENV, SCALAENV, install_dir_version, pinned};
use crate::tools::{first_version, run_version};
use crate::{binary, managed_version};

fn env(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `JAVA_VERSION="21.0.2"` in a JDK's `release` file.
pub fn release_version(jdk: &Path) -> Option<String> {
    let text = std::fs::read_to_string(jdk.join("release")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))
        .map(|value| value.trim().trim_matches('"').to_owned())
}

/// jenv/asdf pin, else the `release` file of `JAVA_HOME` or of the JDK the
/// `java` on `$PATH` belongs to, else `java -version` (cached).
pub fn java_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let java = binary(ctx, "java");
    if let Some(pin) = java
        .as_deref()
        .and_then(|j| pinned(ctx, j, Some(&JENV), "java"))
    {
        return Some(pin);
    }
    if let Some(version) = env(ctx, "JAVA_HOME").and_then(|home| release_version(Path::new(&home)))
    {
        return Some(version);
    }
    let java = std::fs::canonicalize(java?).ok()?;
    let jdk: PathBuf = java.parent()?.parent()?.to_path_buf();
    release_version(&jdk).or_else(|| {
        ctx.versions.get_or_compute("java", &java, &|| {
            first_version(&run_version(&java, &["-version"])?)
        })
    })
}

/// `sdk.version` of the nearest `global.json`, else `dotnet --version`.
pub fn dotnet_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let pinned = ctx.dir.find_up("global.json").and_then(|dir| {
        let json = read_json(&dir.join("global.json"))?;
        json.get("sdk")?.get("version")?.as_str().map(str::to_owned)
    });
    pinned.or_else(|| managed_version(ctx, "dotnet", None, "dotnet-core", &["--version"]))
}

/// rbenv/asdf pin, rvm install path, else `ruby -v`.
pub fn ruby_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let ruby = binary(ctx, "ruby")?;
    install_dir_version(&ruby, "rubies", "ruby-")
        .or_else(|| managed_version(ctx, "ruby", Some(&RBENV), "ruby", &["-v"]))
}

pub fn lua_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "lua", Some(&LUAENV), "lua", &["-v"])
}

/// perlbrew's `PERLBREW_PERL` or install path, plenv/asdf pin, else `perl -v`.
pub fn perl_version(ctx: &PromptCtx<'_>) -> Option<String> {
    if let Some(perl) = env(ctx, "PERLBREW_PERL") {
        return Some(perl.strip_prefix("perl-").unwrap_or(&perl).to_owned());
    }
    let perl = binary(ctx, "perl")?;
    install_dir_version(&perl, "perls", "perl-")
        .or_else(|| managed_version(ctx, "perl", Some(&PLENV), "perl", &["-v"]))
}

/// `scalaVersion := "3.3.1"` in `build.sbt`.
pub fn sbt_scala_version(text: &str) -> Option<String> {
    text.lines()
        .filter(|line| line.contains("scalaVersion") && line.contains(":="))
        .find_map(|line| {
            let value = line.split(":=").nth(1)?.trim();
            let value = value.strip_prefix('"')?;
            Some(value[..value.find('"')?].to_owned())
        })
}

/// From the build (`build.sbt`) or a scalaenv/asdf pin. `scala` itself is
/// never run: it starts a JVM.
pub fn scala_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let from_build = ctx
        .dir
        .find_up("build.sbt")
        .and_then(|dir| sbt_scala_version(&std::fs::read_to_string(dir.join("build.sbt")).ok()?));
    from_build.or_else(|| {
        let scala = binary(ctx, "scala")?;
        pinned(ctx, &scala, Some(&SCALAENV), "scala")
    })
}

/// `resolver:` (or `snapshot:`) of `stack.yaml`, else `ghc --numeric-version`.
pub fn haskell_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let from_stack = ctx.dir.find_up("stack.yaml").and_then(|dir| {
        let text = std::fs::read_to_string(dir.join("stack.yaml")).ok()?;
        text.lines().find_map(|line| {
            let value = line
                .strip_prefix("resolver:")
                .or_else(|| line.strip_prefix("snapshot:"))?;
            Some(value.trim().trim_matches(['"', '\'']).to_owned())
        })
    });
    from_stack.or_else(|| managed_version(ctx, "ghc", None, "haskell", &["--numeric-version"]))
}

/// The Flutter SDK pinned with fvm (`.fvmrc`, or the older
/// `.fvm/fvm_config.json`). `flutter --version` is too slow to run.
pub fn flutter_version(ctx: &PromptCtx<'_>) -> Option<String> {
    if let Some(dir) = ctx.dir.find_up(".fvmrc") {
        let json = read_json(&dir.join(".fvmrc"))?;
        return json.get("flutter")?.as_str().map(str::to_owned);
    }
    let dir = ctx.dir.find_up(".fvm")?;
    let json = read_json(&dir.join(".fvm/fvm_config.json"))?;
    json.get("flutterSdkVersion")?.as_str().map(str::to_owned)
}

/// `const VERSION = '11.9.2';` in the installed framework.
pub fn laravel_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let project = ctx.dir.find_up("artisan")?;
    let file = project.join("vendor/laravel/framework/src/Illuminate/Foundation/Application.php");
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("const VERSION =")?.trim();
        Some(
            value
                .trim_end_matches(';')
                .trim_matches(['\'', '"'])
                .to_owned(),
        )
    })
}

/// `name@version` of the nearest `package.json`.
pub fn package_text(ctx: &PromptCtx<'_>) -> Option<String> {
    let dir = ctx.dir.find_up("package.json")?;
    let json = read_json(&dir.join("package.json"))?;
    let name = json.get("name")?.as_str()?;
    let version = json.get("version")?.as_str()?;
    Some(format!("{name}@{version}"))
}

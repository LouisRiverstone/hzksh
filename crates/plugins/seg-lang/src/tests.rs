use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hzksh_api::{DirCtx, PromptCtx, Segment, VersionCache};

use super::tools::{first_version, package_version};
use super::*;

struct NoCache;
impl VersionCache for NoCache {
    fn get_or_compute(
        &self,
        _: &str,
        _: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String> {
        compute()
    }
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-lang-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn dir_ctx(levels: &[(&Path, &[&str])]) -> DirCtx {
    DirCtx {
        levels: levels
            .iter()
            .map(|(path, names)| {
                let names: HashSet<OsString> = names.iter().map(OsString::from).collect();
                (path.to_path_buf(), names)
            })
            .collect(),
    }
}

fn with_ctx<T>(dir: &DirCtx, env: &[(&str, &str)], run: impl FnOnce(&PromptCtx<'_>) -> T) -> T {
    let lookup = |name: &str| {
        env.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    };
    let ctx = PromptCtx {
        dir,
        env: &lookup,
        last_status: 0,
        last_duration: None,
        jobs: 0,
        versions: &NoCache,
    };
    run(&ctx)
}

#[test]
fn version_extraction() {
    assert_eq!(
        first_version("go version go1.23.4 linux/amd64").as_deref(),
        Some("1.23.4")
    );
    assert_eq!(
        first_version("PHP 8.3.6 (cli) (built: x)").as_deref(),
        Some("8.3.6")
    );
    assert_eq!(
        first_version("rustc 1.99.0 (5f94df478 2026-08-27)").as_deref(),
        Some("1.99.0")
    );
    assert_eq!(first_version("build 42 then 2.0.").as_deref(), Some("2.0"));
    assert_eq!(first_version("no numbers"), None);
}

#[test]
fn nvm_versions_come_from_the_install_path() {
    let node = Path::new("/home/u/.nvm/versions/node/v22.1.0/bin/node");
    assert_eq!(nvm_version(node).as_deref(), Some("22.1.0"));
    assert_eq!(nvm_version(Path::new("/usr/bin/node")), None);
}

#[test]
fn typescript_version_from_node_modules() {
    let project = temp("ts");
    std::fs::create_dir_all(project.join("node_modules/typescript")).unwrap();
    std::fs::write(
        project.join("node_modules/typescript/package.json"),
        "{\n  \"name\": \"typescript\",\n  \"version\" : \"5.6.3\"\n}",
    )
    .unwrap();
    assert_eq!(
        package_version(&project.join("node_modules/typescript/package.json")).as_deref(),
        Some("5.6.3")
    );
    let dir = dir_ctx(&[(&project.join("src"), &[]), (&project, &["tsconfig.json"])]);
    let segment = (ts().lang)();
    let out = with_ctx(&dir, &[], |ctx| {
        assert!(segment.applies(ctx));
        segment.render(ctx).unwrap().unwrap()
    });
    assert_eq!(out.text, "5.6.3");
    std::fs::remove_dir_all(project).unwrap();
}

#[test]
fn toolchain_files_and_defaults() {
    assert_eq!(
        toolchain_channel("[toolchain]\nchannel = \"1.80.0\"\n").as_deref(),
        Some("1.80.0")
    );
    assert_eq!(toolchain_channel("nightly\n").as_deref(), Some("nightly"));

    let rustup = temp("rustup");
    for name in [
        "stable-x86_64-unknown-linux-gnu",
        "1.80.0-x86_64-unknown-linux-gnu",
    ] {
        std::fs::create_dir_all(rustup.join("toolchains").join(name).join("bin")).unwrap();
    }
    std::fs::write(
        rustup.join("settings.toml"),
        "default_toolchain = \"stable-x86_64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    let project = temp("rust-project");

    let default = toolchain_rustc(&rustup, Some(&project), None).unwrap();
    assert!(default.ends_with("stable-x86_64-unknown-linux-gnu/bin/rustc"));

    std::fs::write(
        project.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.80.0\"\n",
    )
    .unwrap();
    let pinned = toolchain_rustc(&rustup, Some(&project), None).unwrap();
    assert!(pinned.ends_with("1.80.0-x86_64-unknown-linux-gnu/bin/rustc"));

    let forced = toolchain_rustc(&rustup, Some(&project), Some("stable".into())).unwrap();
    assert!(forced.ends_with("stable-x86_64-unknown-linux-gnu/bin/rustc"));

    std::fs::remove_dir_all(rustup).unwrap();
    std::fs::remove_dir_all(project).unwrap();
}

#[test]
fn segments_only_apply_in_projects() {
    let here = Path::new("/p");
    let plain = dir_ctx(&[(here, &["notes.txt"])]);
    let rust_dir = dir_ctx(&[(here, &["main.rs"])]);
    let go_dir = dir_ctx(&[(here, &[]), (Path::new("/"), &["go.mod"])]);
    let segments: Vec<Lang> = [node(), ts(), bun(), rust(), go(), php()]
        .iter()
        .map(|plugin| (plugin.lang)())
        .collect();
    with_ctx(&plain, &[], |ctx| {
        assert!(segments.iter().all(|s| !s.applies(ctx)))
    });
    with_ctx(&rust_dir, &[], |ctx| assert!(segments[3].applies(ctx)));
    with_ctx(&go_dir, &[], |ctx| assert!(segments[4].applies(ctx)));
}

#[test]
fn missing_tool_hides_the_segment() {
    let dir = dir_ctx(&[(Path::new("/p"), &["composer.json"])]);
    let php = (php().lang)();
    let out = with_ctx(&dir, &[("PATH", "/nonexistent")], |ctx| {
        php.render(ctx).unwrap()
    });
    assert!(out.is_none());
}

fn python_text(dir: &DirCtx, env: &[(&str, &str)]) -> Option<String> {
    with_ctx(dir, env, |ctx| {
        if !Python.applies(ctx) {
            return None;
        }
        Python.render(ctx).unwrap().map(|out| out.text)
    })
}

#[test]
fn python_prefers_the_active_environment() {
    let empty = dir_ctx(&[(Path::new("/x"), &[])]);
    assert_eq!(python_text(&empty, &[]), None);
    assert_eq!(
        python_text(&empty, &[("VIRTUAL_ENV", "/home/u/proj/.venv")]).as_deref(),
        Some("proj")
    );
    assert_eq!(
        python_text(
            &empty,
            &[("VIRTUAL_ENV", "/envs/ml"), ("CONDA_DEFAULT_ENV", "base")]
        )
        .as_deref(),
        Some("ml")
    );
    assert_eq!(
        python_text(&empty, &[("CONDA_DEFAULT_ENV", "base")]).as_deref(),
        Some("base")
    );
    assert_eq!(
        python_text(&empty, &[("PYENV_VERSION", "3.11.9")]).as_deref(),
        Some("3.11.9")
    );

    let root = temp("python");
    std::fs::write(root.join(".python-version"), "3.12.4\n").unwrap();
    let pinned = dir_ctx(&[(&root.join("sub"), &[]), (&root, &[".python-version"])]);
    assert_eq!(python_text(&pinned, &[]).as_deref(), Some("3.12.4"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn python_version_in_a_project() {
    let project = dir_ctx(&[(Path::new("/p"), &["pyproject.toml"])]);
    let Some(path) = std::env::var("PATH").ok() else {
        return;
    };
    if hzksh_api::find_program(&path, "python3").is_none() {
        return;
    }
    let version = python_text(&project, &[("PATH", &path)]).unwrap();
    assert!(version.starts_with('3'), "{version}");
}

#[test]
fn venv_names() {
    assert_eq!(venv_name(Path::new("/a/b/venv")).as_deref(), Some("b"));
    assert_eq!(venv_name(Path::new("/a/myenv")).as_deref(), Some("myenv"));
}

/// An executable file standing for a shim or a real binary.
fn fake_binary(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn segment_text(lang: Lang, dir: &DirCtx, env: &[(&str, &str)]) -> Option<String> {
    with_ctx(dir, env, |ctx| {
        if !lang.applies(ctx) {
            return None;
        }
        lang.render(ctx).unwrap().map(|out| out.text)
    })
}

fn lang_of(plugin: LangPlugin) -> Lang {
    (plugin.lang)()
}

#[test]
fn rbenv_like_shims_read_the_pin_not_the_binary() {
    let root = temp("rbenv");
    let home = root.join("home");
    let shims = home.join(".rbenv/shims");
    fake_binary(&shims.join("ruby"));
    let project = root.join("app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(".ruby-version"), "3.3.1\n").unwrap();
    std::fs::write(home.join(".rbenv/version"), "3.1.0\n").unwrap();
    let path = shims.display().to_string();
    let home_text = home.display().to_string();
    let env = [("PATH", path.as_str()), ("HOME", home_text.as_str())];

    let in_project = dir_ctx(&[(&project, &["Gemfile", ".ruby-version"])]);
    assert_eq!(
        segment_text(lang_of(ruby()), &in_project, &env).as_deref(),
        Some("3.3.1")
    );

    let mut with_env = env.to_vec();
    with_env.push(("RBENV_VERSION", "3.2.4"));
    assert_eq!(
        segment_text(lang_of(ruby()), &in_project, &with_env).as_deref(),
        Some("3.2.4")
    );

    let global = dir_ctx(&[(&root, &["Gemfile"])]);
    assert_eq!(
        segment_text(lang_of(ruby()), &global, &env).as_deref(),
        Some("3.1.0")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asdf_shims_read_tool_versions() {
    let root = temp("asdf");
    let home = root.join("home");
    let shims = home.join(".asdf/shims");
    fake_binary(&shims.join("node"));
    fake_binary(&shims.join("go"));
    std::fs::write(home.join(".tool-versions"), "golang 1.22.1\n").unwrap();
    let project = root.join("web");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join(".tool-versions"),
        "# pins\nnodejs 20.11.0\npython 3.12.1\n",
    )
    .unwrap();
    let path = shims.display().to_string();
    let home_text = home.display().to_string();
    let env = [("PATH", path.as_str()), ("HOME", home_text.as_str())];
    let dir = dir_ctx(&[(&project, &["package.json", ".tool-versions", "go.mod"])]);

    assert_eq!(
        segment_text(lang_of(node()), &dir, &env).as_deref(),
        Some("20.11.0")
    );
    assert_eq!(
        segment_text(lang_of(go()), &dir, &env).as_deref(),
        Some("1.22.1")
    );
    let mut with_env = env.to_vec();
    with_env.push(("ASDF_NODEJS_VERSION", "18.0.0"));
    assert_eq!(
        segment_text(lang_of(node()), &dir, &with_env).as_deref(),
        Some("18.0.0")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn install_paths_name_the_version() {
    use super::managers::install_dir_version;
    assert_eq!(
        install_dir_version(
            Path::new("/h/.rvm/rubies/ruby-3.3.0/bin/ruby"),
            "rubies",
            "ruby-"
        )
        .as_deref(),
        Some("3.3.0")
    );
    assert_eq!(
        install_dir_version(
            Path::new("/h/perl5/perlbrew/perls/perl-5.38.2/bin/perl"),
            "perls",
            "perl-"
        )
        .as_deref(),
        Some("5.38.2")
    );
    assert_eq!(
        install_dir_version(Path::new("/usr/bin/ruby"), "rubies", "ruby-"),
        None
    );
    let dir = dir_ctx(&[(Path::new("/p"), &["cpanfile"])]);
    assert_eq!(
        segment_text(lang_of(perl()), &dir, &[("PERLBREW_PERL", "perl-5.36.0")]).as_deref(),
        Some("5.36.0")
    );
}

#[test]
fn versions_from_project_files() {
    let root = temp("files");
    let jdk = root.join("jdk");
    std::fs::create_dir_all(&jdk).unwrap();
    std::fs::write(
        jdk.join("release"),
        "IMPLEMENTOR=\"Eclipse\"\nJAVA_VERSION=\"21.0.2\"\n",
    )
    .unwrap();
    let jdk_text = jdk.display().to_string();
    let java_dir = dir_ctx(&[(&root, &["pom.xml"])]);
    assert_eq!(
        segment_text(
            lang_of(java()),
            &java_dir,
            &[("JAVA_HOME", jdk_text.as_str())]
        )
        .as_deref(),
        Some("21.0.2")
    );

    std::fs::write(
        root.join("global.json"),
        r#"{"sdk": {"version": "8.0.204", "rollForward": "latestFeature"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("build.sbt"),
        "name := \"x\"\nThisBuild / scalaVersion := \"3.3.3\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("stack.yaml"),
        "resolver: lts-22.7\npackages:\n- .\n",
    )
    .unwrap();
    std::fs::write(root.join(".fvmrc"), r#"{"flutter": "3.22.1"}"#).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name": "web-app", "version": "1.4.0", "repository": {"name": "other"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("artisan"), "").unwrap();
    let framework = root.join("vendor/laravel/framework/src/Illuminate/Foundation");
    std::fs::create_dir_all(&framework).unwrap();
    std::fs::write(
        framework.join("Application.php"),
        "<?php\nclass Application\n{\n    const VERSION = '11.9.2';\n}\n",
    )
    .unwrap();
    let names = [
        "global.json",
        "build.sbt",
        "stack.yaml",
        ".fvmrc",
        "package.json",
        "artisan",
    ];
    let dir = dir_ctx(&[(&root.join("sub"), &[]), (&root, &names)]);
    let check = |lang: Lang, expected: &str| {
        assert_eq!(segment_text(lang, &dir, &[]).as_deref(), Some(expected));
    };
    check(lang_of(dotnet()), "8.0.204");
    check(lang_of(scala()), "3.3.3");
    check(lang_of(haskell()), "lts-22.7");
    check(lang_of(flutter()), "3.22.1");
    check(lang_of(package()), "web-app@1.4.0");
    check(lang_of(laravel()), "11.9.2");

    std::fs::remove_file(root.join(".fvmrc")).unwrap();
    std::fs::create_dir_all(root.join(".fvm")).unwrap();
    std::fs::write(
        root.join(".fvm/fvm_config.json"),
        r#"{"flutterSdkVersion": "3.10.0"}"#,
    )
    .unwrap();
    let legacy = dir_ctx(&[(&root, &[".fvm"])]);
    assert_eq!(
        segment_text(lang_of(flutter()), &legacy, &[]).as_deref(),
        Some("3.10.0")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn new_languages_apply_only_in_their_projects() {
    let empty = dir_ctx(&[(Path::new("/x"), &["README"])]);
    for plugin in [
        java(),
        dotnet(),
        ruby(),
        lua(),
        perl(),
        scala(),
        haskell(),
        flutter(),
        laravel(),
        package(),
    ] {
        let lang = lang_of(plugin);
        let applies = with_ctx(&empty, &[], |ctx| lang.applies(ctx));
        assert!(!applies, "{}", lang.name);
    }
    let csharp = dir_ctx(&[(Path::new("/x"), &["App.csproj"])]);
    assert!(with_ctx(&csharp, &[], |ctx| lang_of(dotnet()).applies(ctx)));
}

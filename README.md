# hzksh

A fast interactive shell written in Rust. It has a two-line prompt with git
and language segments, suggestions as you type, syntax highlighting, a
completion menu with descriptions, abbreviations and frecent-directory
jumps. Everything else is a plugin, also written in Rust and compiled
into the binary.

```
~/projects/hzksh  main ⇡1 !2                       rust 1.92.0  node 22.11.0
❯ cargo test
```

- **Fast.** It starts in about 1.5 ms and renders the prompt in about 1.4 ms.
  A key press is handled in a few microseconds. The prompt segments run in
  parallel within a time budget. A slow segment shows its last value in grey
  and never blocks typing.
- **Interactive.** Suggestions come from history and you accept them with
  `→`. The command line is highlighted as you type: unknown commands show in
  red. `Tab` opens a completion menu with descriptions, and the last prompt
  collapses to `❯ command`.
- **Familiar syntax.** POSIX-style pipes, redirections, `&&` / `||`, `$(...)`,
  globs, `if` / `for` / `while` / `case`, functions, `$(( ))` arithmetic and
  job control (`&`, `Ctrl+Z`, `fg`, `bg`).
- **Native plugins.** Git aliases, `z`, `extract`, fzf bindings, sudo toggle,
  history substring search, nvm, clipboard helpers and completions for git,
  docker and npm/bun/pnpm/yarn all ship in the box and can each be turned off.

## Install

Releases ship ready-made binaries for Linux on x86_64 and aarch64, so you do
not need Rust to install hzksh.

### Install script

```sh
curl -fsSL https://raw.githubusercontent.com/LouisRiverstone/hzksh/main/install.sh | sh
```

The script reads `/etc/os-release` to pick an install method:

- On Debian and Ubuntu it installs the `.deb` with apt.
- On Fedora, RHEL and openSUSE it installs the `.rpm` with dnf, zypper or rpm.
- On Arch it installs the pacman package.
- On any other system it puts a static binary in `~/.local/bin`.

It checks the SHA256 of every download. Two options change what it does:

- `sh install.sh --binary` always installs the static binary.
- `HZKSH_VERSION=0.1.0` installs a specific version.

### Debian / Ubuntu

```sh
curl -fsSLO https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh_0.1.0-1_amd64.deb
sudo apt install ./hzksh_0.1.0-1_amd64.deb
```

### Fedora / RHEL

```sh
sudo dnf install https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh-0.1.0-1.x86_64.rpm
```

### Arch Linux

```sh
curl -fsSLO https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh-0.1.0-1-x86_64.pkg.tar.zst
sudo pacman -U hzksh-0.1.0-1-x86_64.pkg.tar.zst
```

Each release also has a `PKGBUILD` for an `hzksh-bin` package. To use it,
download `PKGBUILD` and `hzksh.install` into a folder and run
`makepkg -si` there.

The deb, rpm and Arch packages install `/usr/bin/hzksh` and add it to
`/etc/shells`. They need glibc 2.28 or newer: Debian 10, Ubuntu 20.04,
RHEL 8 or later.

### Static binary

Download `hzksh-<version>-<arch>-unknown-linux-musl.tar.gz` from the
[releases page](https://github.com/LouisRiverstone/hzksh/releases) and put
`hzksh` somewhere on your `PATH`. This binary runs on any Linux.

### From source

```sh
git clone https://github.com/LouisRiverstone/hzksh
cd hzksh
cargo install --path crates/hzksh
```

This needs Rust 1.85 or newer (edition 2024) and a C compiler, for the
bundled SQLite and zstd.

### Make it your login shell

```sh
command -v hzksh | sudo tee -a /etc/shells   # the packages already do this
chsh -s "$(command -v hzksh)"
```

You can also try it without changing anything: run `hzksh`, then `exit` to go
back.

## Updating

Once a day, in the background, an interactive hzksh checks whether a newer
release is out. If one is, the next shell you open asks before its first
prompt:

```
hzksh 0.2.0 is available (you have 0.1.0). Install it now? [Y/n]
```

If you answer yes, hzksh installs the update the same way it was first
installed (the distro package, or the binary in place) and restarts. If you
answer no, it doesn't ask about that version again.

| Command | What it does |
|---|---|
| `hzksh update` | Updates right away. |
| `hzksh update --check` | Only reports whether an update is available. |

To turn the check off, add this to `config.toml`:

```toml
[update]
check = false
```

## Configuration

The first interactive run creates two files, both commented with every
default.

### `~/.hzkshrc`

`~/.hzkshrc` runs at the start of every interactive shell, line by line. Put
environment variables, `PATH`, aliases, abbreviations and key bindings here:

```sh
export EDITOR=nvim
export PATH="$HOME/.local/bin:$PATH"

alias ll='ls -lh'
abbr gco 'git checkout'          # expands when you type a space
bind ctrl-g 'lazygit'            # a key that runs a command
bind alt-e --edit 'nvim'         # a key that opens the line in an editor

[ -f ~/.hzkshrc.local ] && source ~/.hzkshrc.local
```

hzksh also reads `/etc/hzkshrc` first, if it exists. These flags change
which rc file is read:

- `hzksh --norc` skips the rc files.
- `hzksh --rcfile <file>` reads another rc file.
- `hzksh -c '...'` and scripts don't read the rc file, unless you also pass
  `-i`.

After editing, run `reload` to restart the shell with the new config.

### `~/.config/hzksh/config.toml`

`config.toml` controls the prompt, its colors and the plugins:

```toml
[prompt]
add_newline = true
transient = true
left  = ["context", "dir", "git"]
right = ["status", "duration", "jobs", "node", "rust", "go", "python", "kube", "time"]

[colors]                 # 0-255 or "#rrggbb"
theme = "dark"           # or "light"
command = "#5fd700"

[plugins]                # every built-in plugin is on by default
fzf = false
time = false

[plugins.duration]       # options of one plugin
threshold_ms = 3000
```

### Colors, icons and fonts

- **Icons**: the prompt and the completion menu use Nerd Font icons. Install
  a Nerd Font that also has ligatures, such as
  [FiraCode Nerd Font](https://www.nerdfonts.com/font-downloads) or
  JetBrainsMono Nerd Font, and select it in your terminal. Without one, set
  `icons = "unicode"` (no Nerd Font glyphs) or `icons = "ascii"` (also an
  ASCII prompt char) at the top of `config.toml`.
- **Colors**: `[colors] theme` picks `dark` or `light`. Every color can be
  changed by name: the prompt (`ok`, `error`, `muted`, `dir`...) and the
  syntax highlighting (`command`, `unknown_command`, `keyword`, `option`,
  `string`, `variable`, `operator`, `comment`, `suggestion`). Values are
  256-color numbers or truecolor `"#rrggbb"`.
- **Files**: when `LS_COLORS` is not set, hzksh sets a default one, and `ls`
  runs with `--color=auto`. Path completions use the same colors.
- **Ligatures**: highlighting never puts a color change inside `&&`, `||`,
  `!=` or `==`, so ligature fonts draw them joined.
- **`NO_COLOR`**: when set, builtins and error messages print without colors.

## Prompt segments

Each segment is a plugin that you can turn off. Segments read environment
variables and files. When a segment needs to run a tool, such as
`rustc --version`, it caches the answer per binary.

| Segment | Shows |
|---|---|
| `context` | `user@host`, only over SSH or as root. |
| `dir` | The current directory, shortened, with the project root highlighted. |
| `git` | Branch or tag, ahead/behind, and staged, unstaged, untracked and conflicted counts. |
| `status` | The exit code of the last command when it failed. |
| `duration` | How long the last command took, past a threshold. |
| `jobs` | The number of background jobs. |
| `time` | The clock. |
| `node`, `ts`, `bun`, `rust`, `go`, `php`, `python`, `java`, `dotnet`, `ruby`, `lua`, `perl`, `scala`, `haskell`, `flutter`, `laravel` | The language version, only inside a project of that language. Versions pinned by nvm, nodenv, goenv, phpenv, jenv, rbenv, rvm, luaenv, perlbrew, plenv, scalaenv, asdf, fvm, `global.json`, `stack.yaml` or `build.sbt` are honored. |
| `package` | `name@version` of the nearest `package.json`. Off by default. |
| `aws` | The profile and region, while you type `aws`, `terraform`, `cdk`, `pulumi` and similar. |
| `kube` | The context and namespace, while you type `kubectl`, `helm`, `k9s`, `flux` and similar. |
| `gcloud` | The project, while you type `gcloud` or `gsutil`. |

## Built-in plugins

| Plugin | What it adds |
|---|---|
| `git` | Git aliases: `g`, `gst`, `gco`, `gcm`, `gp`, `gl`, `glog`, and more. |
| `common-aliases` | `l`, `la`, `ll`, and interactive `rm` / `cp` / `mv`. |
| `z` | `z foo` jumps to the most frecent directory matching `foo`. |
| `extract` | `extract file.tar.gz` unpacks tar, gz, bz2, xz, zst, zip and more. |
| `fzf` | `Ctrl+R` searches history, `Ctrl+T` picks files, `Alt+C` changes directory. |
| `sudo` | `Esc Esc` adds or removes `sudo` at the start of the line. |
| `dirhistory` | `Alt+←` / `Alt+→` move back and forward through visited directories, and `Alt+↑` goes to the parent directory. |
| `history-substring-search` | `↑` / `↓` search history for what is typed. |
| `history` | `history [n]`. |
| `nvm` | `nvm use`, `nvm ls` and `nvm current` run natively. Other `nvm` commands run through `nvm.sh`. |
| `clipboard` | `copypath` and `copyfile`. |
| `colored-man-pages` | Colors in `man`. |
| `command-not-found` | Suggests the package that provides a missing command. |
| `completions` | `Tab` completes files, commands, git, docker and npm/bun/pnpm/yarn. |

## Shell builtins

`cd`, `pwd`, `echo`, `export`, `unset`, `alias`, `unalias`, `abbr`, `bind`,
`source` / `.`, `test` / `[`, `type`, `rehash`, `reload`, `jobs`, `fg`, `bg`,
`read`, `local`, `shift`, `return`, `break`, `continue`, `true`, `false`, `:`
and `exit`.

## Writing a plugin

A plugin is a Rust crate that depends on `hzksh-api`. In its `init` it
registers aliases, commands, key bindings, prompt segments, completers and
hooks. `hzksh rebuild` compiles your plugins into a new hzksh binary, so a
plugin call costs no more than a built-in.

```sh
hzksh plugin new hello        # scaffold ./hello with an example command
hzksh plugin add ./hello      # or a git URL: --branch, --tag or --rev
hzksh rebuild                 # build and install hzksh with it (needs cargo)
reload                        # restart open shells on the new binary
```

```rust
use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

pub fn plugins() -> Vec<Box<dyn Plugin>> {
    vec![Box::new(Hello)]
}

pub struct Hello;

impl Plugin for Hello {
    fn name(&self) -> &'static str {
        "hello"
    }

    /// Options come from [plugins.hello] in config.toml.
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let greeting = config.str("greeting", "hello").to_owned();
        registry.command("hello", Greet { greeting });
        Ok(())
    }
}

struct Greet {
    greeting: String,
}

impl Command for Greet {
    fn run(&self, args: &[String], io: &mut Io<'_>, shell: &mut dyn Shell) -> Result<i32, PluginError> {
        let who = args.get(1).cloned().or_else(|| shell.var("USER")).unwrap_or_default();
        writeln!(io.stdout, "{} {who}", self.greeting)
            .map_err(|e| PluginError::new("IO_ERROR", e.to_string()))?;
        Ok(0)
    }
}
```

A plugin that panics or fails `init` is turned off with a message, and the
shell keeps running. The API reference is in the doc comments of
`crates/hzksh-api`: run `cargo doc -p hzksh-api --open`.

## Building and testing

```sh
cargo build --release                  # target/release/hzksh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo bench -p hzksh --bench interactive   # prompt render, highlight, history
./scripts/bench-startup.sh             # startup time (needs hyperfine)
```

The repository has the following layout:

| Path | Contents |
|---|---|
| `crates/hzksh` | The shell: parser, executor, job control, line editor, prompt, plugin host and CLI. |
| `crates/hzksh-api` | The plugin API. |
| `crates/plugins/*` | The built-in plugins and segments. |
| `packaging/` | Release packaging: nfpm config, `/etc/shells` scripts and the PKGBUILD. |

To release a version, set it in `Cargo.toml` and push a tag `vX.Y.Z`. The
`release` workflow builds the binaries and packages and publishes them.

## License

MIT

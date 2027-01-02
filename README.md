# hzksh

A fast interactive shell written in Rust. It has a two-line prompt with git
and language segments, suggestions as you type, syntax highlighting, a
completion menu with descriptions, abbreviations and frecent-directory
jumps. Everything else is a plugin, also written in Rust and compiled
into the binary.

![hzksh in a terminal: moving into a project, git status, the completion menu with the package.json scripts, a suggestion from history and !$](docs/demo.svg)

- **Fast.** It starts in about 2 ms and renders the prompt in about 3.5 ms
  inside a git repository. A key press is handled in a few microseconds. The prompt segments run in
  parallel within a time budget. A slow segment shows its last value in grey
  and never blocks typing.
- **Interactive.** Suggestions come from history and you accept them with
  `→`. The command line is highlighted as you type: unknown commands show in
  red. The functions and aliases that `type`, `declare -f` and `alias` print on
  a terminal use the same colors, and so do `explain` and `snip list` (plain
  into a pipe or a file, or with `NO_COLOR`). `Tab` opens a completion menu with descriptions, an icon for the kind
  of each candidate (program, alias, function, branch, host...), file icons and
  `LS_COLORS`, and the last prompt collapses to `❯ command`. Emacs or vi keys.
- **Readable.** 11 prompt designs and 11 color themes that combine freely,
  `hzksh configure` to pick them step by step, truecolor, Nerd Font icons (or
  plain Unicode/ASCII) that you can replace one by one, colored `ls`, and
  colored output from the builtins.
- **Familiar syntax.** POSIX-style pipes, redirections, here-documents,
  `&&` / `||`, `$(...)`, globs, brace expansion, `if` / `for` / `while` /
  `case`, `[[ ]]`, functions, arrays, `${var#pattern}` and the other
  parameter expansions, `$(( ))` arithmetic and job control (`&`, `Ctrl+Z`,
  `fg`, `bg`). `jobs` shows where each job started and how long it has run,
  `fg` and `bg` without a number open a list when several jobs qualify, and a
  background job that ends says so at the next prompt with its exit status and
  duration. Scripts are checked against `/bin/sh` in CI.
- **Native plugins.** Git aliases, `z`, `extract`, fzf bindings, sudo toggle,
  history substring search, per-directory history, nvm, clipboard helpers,
  completions for git, docker and npm/bun/pnpm/yarn, and about 60 prompt
  segments all ship in the box and can each be turned off.

## Documentation

The documentation is at **https://louisriverstone.github.io/hzksh/**.

The user guide, the full `config.toml` reference, the list of every plugin
and segment, and the plugin API are a static site generated from the source:

```sh
cargo run -p hzksh-docs -- site            # site/index.html
cargo doc -p hzksh-api --no-deps && cp -r target/doc site/api
```

The published site at https://louisriverstone.github.io/hzksh/ is a
[Fumadocs](https://fumadocs.dev) app in `docs/site/` built from those same
pages: `bun run content` turns them into MDX and `bun run build` exports it.
Each release has its own copy: https://louisriverstone.github.io/hzksh/ opens
the latest one, `/hzksh/vX.Y.Z/` any earlier one and `/hzksh/main/` what is
merged but not released yet, with a version switch in the menu. The release
workflow builds its version's site and attaches it to the release, and the
`docs` workflow, run on every push to `main`, puts them together:

```sh
cargo run -p hzksh-docs -- target/site
cd docs/site && bun install && bun run content ../../target/site && bun run build   # docs/site/out
```

The site is also in the shell's other languages, each in its folder
(`site/pt-BR/`, `site/es/`, `site/fr/`, `site/de/`, `site/it/`, `site/ja/`,
`site/zh-CN/`) and linked at the foot of every page. The menu, the search box
and the builtin reference come from the shell's own translations. The
written pages are translated in `docs/pages/<language>/`; a page not
translated yet shows the English text under a note that says so.

A copy comes with every install, so it works without the internet:
`hzksh docs` opens it, and `hzksh docs serve` opens the section that best
matches (as text in the terminal where no browser can open, or with
`--text`). The packages put it in `/usr/share/doc/hzksh/html` and
`install.sh` in `~/.local/share/doc/hzksh/html`. `man hzksh` has the same
pages of the guide, and `help NAME` the usage of a builtin.

## Install

Releases ship ready-made binaries for Linux and macOS on x86_64 and aarch64,
so you do not need Rust to install hzksh. Every package and archive includes
the manual page: `man hzksh`.

### Install script

```sh
curl -fsSL https://raw.githubusercontent.com/LouisRiverstone/hzksh/main/install.sh | sh
```

On Alpine, which has `wget` but no `curl` by default:

```sh
wget -qO- https://raw.githubusercontent.com/LouisRiverstone/hzksh/main/install.sh | sh
```

The script reads `/etc/os-release` to pick an install method:

- On Debian and Ubuntu it installs the `.deb` with apt.
- On Fedora, RHEL and openSUSE it installs the `.rpm` with dnf, zypper or rpm.
- On Arch it installs the pacman package.
- On Alpine it installs the `.apk` with apk.
- On macOS and any other system it puts the binary in `~/.local/bin` and
  the manual page in `~/.local/share/man/man1`.

It checks the SHA256 of every download, runs in a plain POSIX `sh` (busybox
included), downloads with `curl` or `wget`, and asks for root through `sudo`
or `doas`. These options change what it does:

- `sh install.sh --binary` always installs the static binary.
- `HZKSH_VERSION=1.0.0` installs a specific version.
- `sh install.sh --from DIR` installs without downloading, from release
  files already in `DIR`: `SHA256SUMS` and the package or archive for your
  system. It works offline, for example on a machine without internet.
- `HZKSH_REQUIRE_SIGNATURE=1` stops unless the signature of `SHA256SUMS`
  is checked (see below).

`SHA256SUMS` is signed with [minisign](https://jedisct1.github.io/minisign/).
When `minisign` or `rsign` is installed, the install script checks the
signature against this key, also in `packaging/minisign.pub`:

```
RWS35WI7oOiimINl5bCvX/SJV0sr8gYm22sC1hnTcQtV/9t45+pT+ZWg
```

To check a download by hand:

```sh
minisign -Vm SHA256SUMS -P RWS35WI7oOiimINl5bCvX/SJV0sr8gYm22sC1hnTcQtV/9t45+pT+ZWg
sha256sum -c --ignore-missing SHA256SUMS
```

`hzksh update` always checks the signature, and installs nothing from a
release that has none.

### Debian / Ubuntu

```sh
curl -fsSLO https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh_1.0.0-1_amd64.deb
sudo apt install ./hzksh_1.0.0-1_amd64.deb
```

### Fedora / RHEL

```sh
sudo dnf install https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh-1.0.0-1.x86_64.rpm
```

### Arch Linux

```sh
curl -fsSLO https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh-1.0.0-1-x86_64.pkg.tar.zst
sudo pacman -U hzksh-1.0.0-1-x86_64.pkg.tar.zst
```

Each release also has a `PKGBUILD` for an `hzksh-bin` package. To use it,
download `PKGBUILD` and `hzksh.install` into a folder and run
`makepkg -si` there.

### Alpine Linux

```sh
wget https://github.com/LouisRiverstone/hzksh/releases/latest/download/hzksh-1.0.0-r1.x86_64.apk
doas apk add --allow-untrusted hzksh-1.0.0-r1.x86_64.apk
```

The `.apk` carries the static musl build, so it has no dependencies. It is
not signed with an apk key, hence `--allow-untrusted`; check it against
`SHA256SUMS` from the same release, as the install script does. Alpine has
no `chsh` until the `shadow` package is installed: `hzksh set-default`
installs it with apk when it is missing.

The deb, rpm, Arch and Alpine packages install `/usr/bin/hzksh` and its
manual page, and add it to `/etc/shells`. The deb, rpm and Arch ones need
glibc 2.28 or newer: Debian 10, Ubuntu 20.04, RHEL 8 or later.

### Static binary

Download `hzksh-<version>-<arch>-unknown-linux-musl.tar.gz` from the
[releases page](https://github.com/LouisRiverstone/hzksh/releases) and put
`hzksh` somewhere on your `PATH`. This binary runs on any Linux. On macOS,
take `hzksh-<version>-<arch>-apple-darwin.tar.gz` instead. Each archive also
has `hzksh.1`, the manual page.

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
hzksh set-default
```

`chsh` only accepts shells listed in `/etc/shells`. The distro packages add
hzksh there; for a binary in `~/.local/bin`, `set-default` adds it (asking
for your password through `sudo`, or `doas` where there is no sudo) and
then runs `chsh`. The install script
offers to do this at the end. `hzksh update` replaces the binary in the same
place, so the entry stays valid.

As a login shell (`-l`, or started by `login` and terminals that ask for
one), hzksh first reads `/etc/profile` and `~/.profile`, so the `PATH` and
environment from `/etc/profile.d` are there. `--noprofile` skips them.

You can also try it without changing anything: run `hzksh`, then `exit` to go
back.

A login shell that closes on start would close the terminal with it, so
hzksh does not let that happen:

- `hzksh --safe` starts without plugins, rc files or `config.toml`. Use it
  to fix a setup that breaks the shell, then open hzksh again.
- If hzksh itself hits an internal error (a bug) at the terminal, it prints
  the message and reopens in safe mode. If safe mode fails too, it opens
  `/bin/sh` instead. Scripts and `-c` commands end with status 70.

`hzksh doctor` checks the setup and says what to do about each problem: the
Nerd Font, the terminal's colors, `/etc/shells` and the login shell, errors
and unknown keys in `config.toml`, plugins that are slow to load, a locale that is not UTF-8, a start above
100 ms, and
anything another user could use to run commands as you: a `~/.hzkshrc`,
`config.toml`, script plugin or function file others can change, and `.` or
a directory anyone can write to in `PATH`. An interactive shell shows those
when it opens too. Windows drives under WSL are skipped: their permissions
are made up.

`hzksh lint script.sh` lists the lines that run differently under sh rules
than under hzksh's, each with the way to write it for both. `hzksh fmt -w
script.sh` reindents a script two spaces a block without changing what it
does: comments, here-documents and multi-line strings stay as written, and the
file is left alone unless the result parses to the same commands.

To keep the commands you typed in your previous shell, import its history:

```sh
hzksh history import                     # $HISTFILE and ~/.bash_history
hzksh history import ~/.other_history    # any history file
hzksh history export --format json h.json  # or plain, one command per line
```

Plain files, files of `: <time>:<seconds>;command` lines and files of
`- cmd:` entries are understood. Times are kept, a command repeated many
times is kept once at its last run, and running it again adds nothing new.

`hzksh ssh server` opens hzksh on a Linux host with your config: the binary
(this one, or the static build of this version for another architecture) and
the config folder go to `~/.cache/hzksh-remote` there, with history and data
beside them; nothing else on the host changes. `--rc` also takes
`~/.hzkshrc`, `--clean` removes the folder, and when a step fails the host's
own shell opens instead. `sshp` picks a host to connect to, the most used
first, from `~/.ssh/config` (with its `Include` files), `known_hosts` and the
history; Enter runs `ssh`, Alt+S `hzksh ssh`. `tunnel 5432@db` forwards db's port 5432 to
localhost:5432 with `ssh -N -L` in the background (a free port when that one
is taken); `tunnel list` shows them, `tunnel close N` closes one, and they
close with the shell unless opened with `--keep`.

Under WSL, hzksh speaks Windows' display language when Linux is left in
`C.UTF-8`, and `hzksh doctor` compares the time zones. Windows programs come after the Linux commands in Tab and step
aside for one of their name (`node`, not `node.exe`, until you type the dot);
the Windows folders of `PATH` are read from a kept listing, so a missing
command answers at once. `notepad` runs `notepad.exe` when Linux has none, and
a Windows program gets Linux paths in Windows form (`\\wsl.localhost\...`).
`cd @downloads`, `@desktop`, `@documents` and `@winhome` go to the Windows
folders; `winpath` and `linpath` convert paths, and Alt+Shift+C copies the
current folder as Windows writes it. A script saved with Windows line endings
says so, and offers to fix them. `.ps1`, `.bat` and `.cmd` scripts run
through their interpreter, `cmd.exe` opens in the current Linux folder, and
the output of Windows console tools (`ipconfig`, `netstat`, `cmd /c`) comes
out in UTF-8, accents included. `$WINHOST` is the address of Windows as
seen from Linux, and `winhost PORT` tells whether a Windows server answers.
`wslenv add NAME/p` passes a variable to Windows programs.
`hzksh wsl profile` adds a Windows Terminal profile for hzksh (with the Nerd
Font Windows has), `wtsplit` and `wttab` open a pane or a tab in the current
folder, and `theme = "auto"` follows Windows' light or dark mode when the
terminal does not tell its background. `port` lists Windows programs on the
port too, `agent = "windows"` in `[plugins.ssh-agent]` uses the Windows SSH
agent through `socat` and `npiperelay.exe`, and `hzksh doctor` checks
systemd, interop, the memory limit, a project on the Windows disk and a clock
left behind after Windows slept.

`hzksh tour` is a five-minute lesson in a practice shell (suggestions, Tab,
Ctrl+R, abbreviations, `z`, the palette), in a temporary folder with a history
of its own; `next` goes to the next step and `exit` removes the folder.

After that, the first prompt of each day shows one tip about something the
history says you never used (`z`, the palette, `dsh` if you use docker),
never the same one twice; `hzksh tips` lists them and `[ui] tips = false`
turns them off.

## AI

hzksh works with the AI tools already installed; it keeps no API key.

`ai` asks the first installed of `claude`, `codex`, `opencode` and `kiro-cli`
in its non-interactive, read-only mode:

```sh
ai "why is my disk full?"          # answers in the terminal
ai cmd "files over 100 MB here"    # the command goes to the next line
ai fix                             # explains the last failed command and corrects it
```

`Alt+I` turns the words typed in the line into a command. Nothing suggested
runs until you press Enter. Only the folder, the system, the last command and
its status are sent, never environment variables, and what looks like a secret
is masked. `[ai] harness` picks the tool, `[ai] command = "prog {prompt}"`
uses any other, and `[ai] timeout` sets the wait in seconds.

`hzksh mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server on stdin and stdout. Through it a tool reads the last session's context
(secrets masked), `help`, `explain` and `doctor`, changes appearance settings
in `config.toml` (checked, with a backup and a diff) and proposes a command,
which waits at your next prompt for <kbd>Enter</kbd>. The server is off until
`[ai] mcp = true`: until then no shell writes or reads anything for it.
Running commands is off unless `[ai] mcp_run = true`.

`hzksh ai setup` registers that server in Claude Code, Codex, opencode and
Kiro (`hzksh ai status`, `hzksh ai remove`) and turns on `[ai] mcp`, showing
each change and keeping a backup of the file it edits; `hzksh ai remove`
with no tool named turns it off again. Inside one of these tools the shell stays quiet:
no tips, hints, update question or animations.

## Updating

Once a day, in the background, an interactive hzksh checks whether a newer
release is out. If one is, the next shell you open asks before its first
prompt:

```
hzksh 1.0.0 is available (you have 0.8.0). Install it now? [Y/n]
```

If you answer yes, hzksh installs the update the same way it was first
installed (the distro package, or the binary in place) and restarts. If you
answer no, it doesn't ask about that version again.

| Command | What it does |
|---|---|
| `hzksh update` | Updates right away. |
| `hzksh update --check` | Only reports whether an update is available. |
| `hzksh update --rollback` | Puts back the version the last update replaced. |

To turn the check off, add this to `config.toml`:

```toml
[update]
check = false
```

Long commands such as `hzksh update` and `hzksh rebuild` show each step as it
runs, with a spinner, and end it with a check or a cross (Nerd Font icons,
or `✓` and `✗` without one). To keep the messages but
drop the motion, set `[ui] motion = false`. Nothing moves when the output is
not a terminal or `NO_COLOR` is set.

The prompt has four short effects, each played once and never in the way of
typing:

- `intro`: the first prompt of a session appears from left to right.
- `long_command`: after a command that took longer than the duration
  segment's threshold, its duration (and the exit code, if it failed) shows
  in bold for a moment. When it took at least twice its usual time (the
  median of its last runs in the same directory), the duration says so:
  `40s (usually ~12s)`.
- `error_shake`: the prompt char shakes once when a command fails (not on
  Ctrl+C).
- `segment_fade`: a segment that arrives late, such as the git status,
  fades in from its muted value instead of switching at once.

Turn any of them off in `[ui.effects]`, for example `error_shake = false`;
`[ui] motion = false` turns them all off.

## When something goes wrong

`hzksh doctor` checks the setup and says how to fix each problem. When the
shell itself fails, it leaves a report in `~/.local/state/hzksh/crash`, and
`hzksh bug-report` prints the text of an issue (version, system, terminal,
what `doctor` says, your config with private values masked and the latest
internal error) for you to read and paste; nothing is sent.

When a script or a config that looks right fails, `chars deploy.sh` (or `cmd |
chars`) shows the `\r`, no-break and zero width spaces, byte order marks,
controls and curly quotes that do not show, and changes nothing.

When the disk fills up, `hzksh clean` lists what builds up (build folders of
projects, tool caches, Docker and Podman (native on Linux too), package
caches and system leftovers on Ubuntu, Mint, Debian, Fedora, Arch, openSUSE,
Alpine and others, and, under WSL, the virtual disks that never shrink),
biggest first, each with the command that frees it or the steps to take.
In a terminal, Tab marks what to free and it asks before running anything;
build folders of projects go to the shell's trash. `sizes [FOLDER]` shows
what takes the space in one folder, biggest first, measured the same way:
Enter goes in, Backspace back up, Del moves an item to the trash after
asking (only below HOME, never what `[clean] keep` holds). `dupes [FOLDER]`
lists the files with the same content, the most space wasted first (`-m 1M`
skips small ones); it never deletes. `dirdiff A B`
lists what differs between two folders, as a backup and its original: `-`
only in A, `+` only in B, `~` other content; it copies nothing. `tree
[FOLDER]` draws a folder as a tree, folders first, following `.gitignore` in
a git repository (`-L 2` for two levels, `-d` folders only, `-a` all but
`.git`); options it does not know go to the system's `tree`.

After an update renames a config key, the old name keeps working with a note
at startup; `hzksh config migrate` rewrites it under the new name, keeping
your comments, and saves the old file as `config.toml.bak`.

## Uninstalling

```sh
hzksh uninstall
```

It first gives back your login shell, so new terminals keep opening: the
shell `hzksh set-default` replaced, or bash (then sh) when it recorded none.
You can type another one when asked. Then:

- For a binary in `~/.local/bin`, it takes hzksh out of `/etc/shells` and
  deletes the binary and its manual page.
- For a distro package, it shows the package manager's command to run, such
  as `sudo apt remove hzksh` or `doas apk del hzksh`.
- It lists your own files (`~/.hzkshrc`, `~/.config/hzksh`, the history in
  `~/.local/share/hzksh`, caches) and deletes them only if you say yes.

`--yes` skips the questions and keeps your files; add `--purge` to delete
them too.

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
bind alt-v --edit 'code -w'      # a key that opens the line in an editor

[ -f ~/.hzkshrc.local ] && source ~/.hzkshrc.local
```

hzksh also reads `/etc/hzkshrc` first, if it exists. These flags change
which rc file is read:

- `hzksh --norc` skips the rc files.
- `hzksh --rcfile <file>` reads another rc file.
- `hzksh -c '...'` and scripts don't read the rc file, unless you also pass
  `-i`.

After editing, run `reload` to restart the shell with the new config.

Functions with these names run on their own:

```sh
hzksh_precmd()  { :; }               # before each prompt
hzksh_preexec() { echo "running $1"; }  # before each command line, given the line
hzksh_chpwd()   { ls; }              # after the directory changes, given the old one
```

`$?` inside `hzksh_precmd` is the last command's status, and stays that way
for the prompt.

### `~/.config/hzksh/config.toml`

`config.toml` controls the prompt, its colors and the plugins. Saved
changes apply at the next prompt, without restarting; `[plugins]`, `[editor]`
and `[build]` apply after `reload`. A key hzksh does not read is reported,
with the name you probably meant:

```
hzksh: ~/.config/hzksh/config.toml: unknown key `prompt.desing`, did you mean `design`?
```


```toml
[prompt]
design = "lean"          # `hzksh design list` draws them all
add_newline = true
transient = true
left  = ["context", "dir", "git"]
right = ["status", "duration", "jobs", "node", "rust", "go", "python", "kube", "time"]

[colors]                 # 0-255 or "#rrggbb"
theme = "dark"           # "light", or a theme: `hzksh theme list`
command = "#5fd700"

[plugins]                # every built-in plugin is on by default
fzf = false
time = false

[plugins.duration]       # options of one plugin
threshold_ms = 3000

[session]
restore = true           # a new terminal opens where the last one was, pushd stack too
```

#### Sharing the screen

`present` (or `hzksh present`, which outside hzksh opens a shell in this
mode) is for demos and calls: the prompt shows only the last folder, never
the user, host or start of the path; history suggestions stop; `env` and
`export -p` mask values that look like secrets; and the lines run are not
saved to the history file. A small `● present` mark shows it is on and
`present off` ends it. `[present] auto = true` turns it on by itself in a
shell `hzksh record` is recording.

#### Environment profiles

A profile is a set of variables you switch together. `profile use work`
exports them, `profile off` puts every variable back exactly as it was
(value and export flag), and `profile` lists the profiles, the one on
marked with `*`. A profile with `dirs` turns on by itself inside those
folders and off on leaving them; one turned on by hand stays wherever you
go. The `profile` segment shows the one on.

```toml
[profiles.work]
dirs = ["~/work/**"]               # on by itself in ~/work and below
AWS_PROFILE = "work"
KUBECONFIG = "~/.kube/work"        # ~/ is your home
GIT_AUTHOR_EMAIL = "me@company.example"

[git]
identity = [{ dir = "~/oss/**", email = "me@example.org" }]
```

Before `git commit`, the shell asks when the email git would write is not
the one expected: the profile's `GIT_AUTHOR_EMAIL`, else the first
`[git] identity` rule whose `dir` takes in the current folder.

### Terminal integration

hzksh tells the terminal the current directory, so a new tab or split opens
there (Windows Terminal under WSL included), and marks where each prompt,
command and its output start and end, with the exit status. Terminals that
read these marks can jump from command to command and flag the ones that
failed. The window title shows the directory, and the command while it runs, with
how long it usually takes when it ran there before (`make test ~3m10s`).
Both are off on the Linux console; turn them off elsewhere in `[terminal]`:

```toml
[terminal]
integration = false   # directory and command marks
title = false         # window title
```

### Colors, icons and fonts

- **Icons**: the prompt and the completion menu use Nerd Font icons. Install
  a Nerd Font that also has ligatures, such as
  [FiraCode Nerd Font](https://www.nerdfonts.com/font-downloads) or
  JetBrainsMono Nerd Font, and select it in your terminal. Without one, set
  `icons = "unicode"` (no Nerd Font glyphs) or `icons = "ascii"` (also an
  ASCII prompt char, and ASCII symbols in segments: `x1` for a failed status,
  `v1^2` for git behind/ahead) at the top of `config.toml`.
- **Where icons show**: the git state (staged, modified, untracked,
  conflicts, stash, ahead/behind), the directory (home, the root of a
  repository, `/`, and a lock where you cannot write), status, duration and
  jobs; the kind of each completion; and the shell's own output on a
  terminal: errors, `jobs`, `dirs -v`, `z`, tips, `hzksh doctor` and the
  steps of `hzksh update`. Output into a file or a pipe has no icons.
- **Your own icons**: `hzksh icons` shows every icon by name in its Nerd
  Font, Unicode and ASCII forms, and how it is drawn now. To replace one, use
  an `[icons]` table instead of the `icons` line:

  ```toml
  [icons]
  mode = "nerd"
  git_staged = "+"
  dir_home = "~"
  ```
- **Prompt designs**: see [Prompt designs](#prompt-designs). The arrows and
  rounded ends need a Nerd Font; with `icons = "unicode"` or `"ascii"` the
  blocks touch without them.
- **Themes**: `[colors] theme` picks `dark`, `light` or a built-in theme:
  `catppuccin`, `catppuccin-latte`, `dracula`, `gruvbox`, `nord`, `one-dark`,
  `solarized-dark`, `solarized-light` and `tokyo-night`. `hzksh theme list`
  lists them and `hzksh theme show <name>` draws a sample. Your own themes go
  in `~/.config/hzksh/themes/<name>.toml`: a `[palette]` of named colors
  (`red`, `green`, `blue`... plus `foreground` and `muted`), and every color
  the prompt uses is drawn with the closest one. A user theme with the name of
  a built-in one replaces it. `hzksh theme check [name]` measures each color
  against the theme's `background` (WCAG: 4.5:1 for text, 3:1 for hints such
  as suggestions and comments) and names the ones that are hard to read;
  `--background '#rrggbb'` checks against your terminal's.
  `hzksh theme export > mine.toml` saves your look (with your `[colors]`
  changes) in one file and `hzksh theme import mine.toml` installs it on
  another machine; `hzksh design export` and `design import` do the same for
  the prompt's shapes.
- **Colors**: every color can be
  changed by name: the prompt (`ok`, `error`, `muted`, `dir`...) and the
  syntax highlighting (`command`, `unknown_command`, `keyword`, `option`,
  `string`, `variable`, `operator`, `comment`, `suggestion`). `accent` (the
  selected completion and the typed part of each candidate, `dir_anchor` by
  default) and `selection` (its background, `prompt_bg` by default) color
  the completion menu, and a command that exists is painted in it unless
  `command` is set. Values are 256-color numbers or truecolor
  `"#rrggbb"`. Plugins and messages (errors, `jobs`, `type`, tips, `man`
  pages, `pp_json`) use the same colors.
- **Files**: when `LS_COLORS` is not set, hzksh sets a default one, and `ls`
  runs with `--color=auto`. Path completions use the same colors.
- **Ligatures**: highlighting never puts a color change inside `&&`, `||`,
  `!=` or `==`, so ligature fonts draw them joined.
- **`NO_COLOR`**: when set, builtins, error messages, the prompt and the
  command line print without colors. What color said is still there: a
  failed command's exit code in the prompt, `!❯` after it, git counts with
  their symbols, and a command that does not exist bold and underlined.
- **Screen readers**: `[ui] screen_reader = true` (on by itself when the
  desktop sets `ACCESSIBILITY_ENABLED=1`) draws the prompt on one line, left
  to right with the right side's segments at the end, in ASCII, with no
  motion and no transient prompt.

### Languages

Errors, warnings, tips, questions, the first-run message and `hzksh doctor`
follow the system language: `LC_ALL`, then `LC_MESSAGES`, then `LANG`. To pick
one yourself, set `[ui] language` in `config.toml`, or `en` to keep English.

| Code | Language |
|---|---|
| `pt_BR` | Português (Brasil); `pt_PT` uses it too |
| `es` | Español |
| `fr` | Français |
| `de` | Deutsch |
| `it` | Italiano |
| `ja` | 日本語 |
| `zh_CN` | 简体中文 |

Any other language, and any message without a translation yet, shows in
English. Command names, options, config keys and exit codes never change, so
scripts and searches work the same in every language. `hzksh doctor` shows the
language in use and how much of it is translated, `help` and
`hzksh configure` included.

## Prompt segments

Each segment is a plugin that you can turn off. Segments read environment
variables and files. When a segment needs to run a tool, such as
`rustc --version`, it caches the answer per binary.

| Segment | Shows |
|---|---|
| `context` | `user@host`, only over SSH or as root. |
| `dir` | The current directory, shortened, with the project root highlighted. An icon at home, at the root of a git repository and at `/`, and a lock where you cannot write. |
| `git` | Branch or tag, the folder's name in a linked worktree, ahead/behind, and staged, unstaged, untracked and conflicted counts. In big repositories, `[plugins.git-status]` `untracked = false` skips untracked files and above `max_index` tracked files only the branch shows. |
| `jj`, `hg`, `svn` | The other version control systems: the Jujutsu bookmarks and change id (read without touching the working copy), the Mercurial branch and bookmark (read from `.hg`), the Subversion branch and revision. |
| `status` | The exit code of the last command when it failed. |
| `duration` | How long the last command took, past a threshold. |
| `jobs` | The number of background jobs. |
| `time` | The clock. |
| `node`, `ts`, `bun`, `rust`, `go`, `php`, `python`, `java`, `dotnet`, `ruby`, `lua`, `perl`, `scala`, `haskell`, `flutter`, `laravel`, `deno`, `zig`, `elixir`, `erlang`, `swift`, `kotlin`, `julia`, `crystal`, `nim`, `ocaml`, `r`, `cmake`, `helm`, `gradle`, `maven`, `meson`, `bazel`, `cc`, `dart`, `gleam`, `elm`, `odin` | The language version, only inside a project of that language. Versions pinned by nvm, nodenv, goenv, phpenv, jenv, rbenv, rvm, luaenv, perlbrew, plenv, scalaenv, asdf, fvm, `global.json`, `stack.yaml` or `build.sbt` are honored. Gradle and Maven read the wrapper's version first, Bazel `.bazelversion`; `cc` shows the C or C++ compiler (`$CC`, `$CXX`) and its version. |
| `uv`, `poetry` | Name and version of a Python project that has `uv.lock` or `poetry.lock`, from `pyproject.toml`. |
| `package` | `name@version` of the nearest `package.json`. Off by default. |
| `aws` | The profile and region, while you type `aws`, `terraform`, `cdk`, `pulumi` and similar. |
| `kube` | The context and namespace, while you type `kubectl`, `helm`, `k9s`, `flux` and similar, also through an alias such as `k`. Contexts matching `[plugins.kube] alert` (default `["prod"]`) are red. |
| `gcloud` | The project id and its display name (fetched once in the background, then cached), while you type `gcloud` or `gsutil`. |
| `azure`, `aws_eb`, `google_app_cred`, `terraform`, `nix_shell`, `toolbox`, `direnv` | Cloud and infrastructure context: the Azure subscription, the Elastic Beanstalk environment, the Google service account, the Terraform workspace and version, and whether a nix shell, toolbox container or direnv is active. |
| `pulumi`, `docker_context`, `openstack`, `sdkman`, `vagrant` | The selected Pulumi stack, the Docker context or host when it is not the local default, the OpenStack cloud and project, the candidates a `.sdkmanrc` pins, and the Vagrant machines created for a `Vagrantfile`. Read from files and variables, without running the tools. |
| `os_icon`, `cpu_arch`, `battery`, `load`, `ram`, `swap`, `disk_usage`, `uptime` | System state. Off by default: add them to `[prompt] right`. |
| `sudo` | An icon for 15 minutes after a `sudo` command worked, while sudo remembers the password (`sudo -k` clears it). sudo is never run for it. `[plugins.sudo_cached] minutes` changes the time. |
| `container` | `docker` or `podman` when the shell runs inside a container. |
| `temperature` | The CPU temperature, only from 70 °C (`[plugins.temperature] above`), red from 85 (`hot`). |
| `media` | The track playing, asked to `playerctl`. Off by default. |
| `ip`, `public_ip`, `vpn_ip`, `proxy`, `wifi`, `nordvpn` | Network: the IP of an interface, the public IP (fetched in the background), VPN, proxy, and the Wi-Fi network name and signal. Only `vpn_ip` and `proxy` are on by default. |
| `vim_shell`, `mc`, `ranger`, `nnn`, `lf`, `yazi`, `xplr`, `chezmoi` | Shown when the shell runs inside one of these programs. |
| `notes` | Open notes of the project (`note`, from the `notes` plugin). |
| `todo`, `taskwarrior`, `timewarrior` | Open todo.txt tasks, pending Taskwarrior tasks, the Timewarrior interval being tracked. |
| `profile` | The environment profile on (`profile use`, or a profile's `dirs`). |
| `timer` | The time left on the nearest `timer`. |
| `per_directory_history` | `local` while `Ctrl+G` limits history to the current directory. |
| `pr` | The number and state of the current branch's pull or merge request: open, approved, CI failing, draft, merged. Asked to `gh` or `glab` in the background and kept 5 minutes; without them, or not logged in, it does not show. Off by default: add it to `[prompt] left` or `right`. |

### Segments of your own

A segment can be the first line a command prints. Name it under
`[segments.custom]` and put the name in `[prompt] left` or `right`; the
command may be a function from `~/.hzkshrc`:

```toml
[segments.custom.weather]
command = "curl -s 'wttr.in?format=%t'"
cache = 600                 # seconds the last answer is reused
when_file = ["Cargo.toml"]  # only where one of these is, here or above
on_command = ["curl"]       # only while typing one of these
```

A command that takes longer than 2 seconds or prints nothing leaves its
segment out. `histcmd` shows the number the next command gets in the history.

### Finding what is slow

`hzksh profile` loads your config and rc files and runs each segment of the
prompt in the current directory, one at a time, then lists how long each
took, slowest first:

```
startup                         1.42 ms
  plugins (76)                  1.20 ms
    bat                         0.08 ms
    ...
  ~/.hzkshrc                    0.22 ms

prompt                          4.03 ms
  in ~/projects/hzksh; segments run in parallel, the slowest sets the time
  directory index               0.09 ms
  git                           3.94 ms
  ...
```

A segment over the prompt's 20 ms budget is marked: the prompt draws
without it and fills it in when it is ready. `hzksh profile --all` lists
every plugin, not only the slowest.

## Prompt designs

The design is the shape of the prompt; the theme is its colors. Any
design works with any theme.

`hzksh configure` asks step by step: whether your font shows icons, the
design, separators, ends of the lines, one or two lines, line prefixes,
what fills the gap, colors, clock, spacing and past prompts. Each option is
drawn as you would see it. At the end it writes your answers into
`config.toml` and keeps the old file as `config.toml.bak`; comments and
your other settings stay. `hzksh design list` draws every design in your
colors, and `hzksh design show <name>` one of them.

| Design | Shape |
|---|---|
| `lean` | Colored text, no background, two lines (the default). |
| `classic` | One background for the whole line, thin separators. |
| `rainbow` | Each segment on a background of its own color, arrow separators. |
| `minimal` | One line, left side only. |
| `powerline` | Like `rainbow`, with rounded outer ends. |
| `pills` | Each segment in its own rounded capsule. |
| `slanted` | Diagonal cuts between segments. |
| `flames` | Flame-shaped separators. |
| `frame` | `╭─` and `╰─` join the two lines; a line fills the gap to the right side. |
| `brackets` | `[dir] [git]`. |
| `arrows` | `❮` before the segments, wide gaps. |

Pick one with `[prompt] design = "pills"`, then change any part of it:

```toml
[prompt]
design = "rainbow"
separator = "round"   # arrow, round, slant, flame, pixel, none
head = "round"        # outer ends
tail = "arrow"        # inner ends
lines = 2
line1_prefix = "╭─ "
line2_prefix = "╰─"
fill = "·"
```

## Built-in plugins

| Plugin | What it adds |
|---|---|
| `git` | Git aliases: `g`, `gst`, `gco`, `gcm`, `gp`, `gl`, `glog`, and more. `gcob NAME` starts a branch from the up-to-date main branch (fetched first, not tracking it); `gprune` lists the local branches already merged into the main branch and deletes them after you confirm (`-y` does not ask). With no arguments `gsw` picks a branch (newest first, with its last commit), `glog` picks a commit to show and copies its hash, and `gstash` picks a stash to apply, pop, show or drop; with arguments they run `git switch`, `git log --oneline --decorate --graph` and `git stash`. `gadd` picks files to stage and `grestore` files whose changes to throw away (after asking), both with each file's diff beside the list and Tab to mark several; `gfixup` picks the commit the staged changes belong to, with its diff, then runs `git commit --fixup` and an autosquash rebase, asking first when that commit is already pushed. With arguments they run `git add`, `git restore` and `git commit --fixup`. `gconf` lists the files in conflict with their conflicting parts beside them: Enter opens one in the editor at its first marker, Alt+O keeps ours, Alt+T theirs, a solved file is staged after asking, and at the end it names the `--continue` command. `gwt` lists the worktrees with their branch, whether they have changes and their last commit: Enter goes into one, Alt+N makes one from a branch in a folder beside the repository, Del removes one after asking (never one with changes); with arguments it runs `git worktree`. `gbisect GOOD BAD -- COMMAND` finds the first bad commit on its own, running COMMAND on each step (0 good, 125 skip, anything else bad) with the steps left shown, and ends with that commit's diff; without `-- COMMAND` it asks about each commit. It always goes back to the branch it started on, Ctrl+C included. `gblame FILE` lists each line with its author, date and commit, with that commit's diff beside the list: Enter shows the file as it was before that commit, Alt+C copies the hash; with other arguments it runs `git blame`. |
| `common-aliases` | `l`, `la`, `ll`, and interactive `rm` / `cp` / `mv`. |
| `z` | `z foo` jumps to the most frecent directory matching `foo`; `z -c foo` looks only below the current one, `z -` goes back, `z some/dir` just goes there. |
| `notes` | `note TEXT` keeps a note for the project you are in (the nearest folder with `.git` or `.hzksh.toml`), outside the repository in `~/.local/share/hzksh/notes/`; `note` lists the open ones, `note done N` closes one, `note all` shows the closed too and `note clear` forgets them (`note -- done …` writes a note that starts with a keyword). Entering a project with open notes says how many, and the `notes` segment shows the count. |
| `extract` | `extract file.tar.gz` unpacks tar, gz, bz2, xz, zst, zip and more. |
| `fzf` | `Ctrl+R` searches history, `Ctrl+T` picks files, `Alt+C` changes directory: with `fzf` when installed, else with the shell's own picker (filters, a preview that also draws pictures). |
| `sudo` | `Esc Esc` adds or removes `sudo` at the start of the line. |
| `dirhistory` | `Alt+←` / `Alt+→` move back and forward through visited directories, and `Alt+↑` goes to the parent directory. |
| `history-substring-search` | `↑` / `↓` search history for what is typed. |
| `history` | `history [n]` lists numbered entries, `history -d N` deletes one, `history -c` clears it; `hl` alone at the terminal pages through all of it, `hs <text>` searches it, `hsi <text>` ignores case. |
| `per_directory_history` | `Ctrl+G` switches `↑` / `↓` and `Ctrl+R` between all commands and the ones run in this directory. |
| `nvm` | `nvm use`, `nvm ls` and `nvm current` run natively. Other `nvm` commands run through `nvm.sh`. |
| `clipboard` | `copypath`, `copyfile` and `clipcopy` put things on the clipboard; `clippaste` prints it (Windows line endings made Unix ones), Alt+V puts it in the line, and `pasteimg FILE.png` saves the image on it. Under WSL it reads through `win32yank.exe` when installed, else one `powershell.exe` kept open for the session; Alt+Shift+C copies the current folder as Windows writes it. The last 50 texts the shell copied are kept in `~/.local/share/hzksh/cliphist` (readable only by you; anything that looks like a token or password is left out): `cliphist` picks one and copies it again, Alt+Shift+V puts one in the line, `cliphist -l` lists them, `cliphist N` prints one and `cliphist --clear` forgets them. |
| `copybuffer` | `Ctrl+O` copies the line being typed without running it. |
| `bat` | When `bat` (or `batcat` on Debian and Ubuntu) is installed, `cat` runs it for syntax highlighting, line numbers and git marks. Into pipes and files the output stays plain. |
| `jsontools` | `pp_json` prints JSON from stdin indented and colored (`curl -s url \| pp_json`); `json .items[0].name file.json` takes a value out (`-r` raw text, `keys`, `length`, `[]` for every item); `table` lines up text, CSV (`-s ,`) or JSON in columns; also `is_json`, `urlencode_json` and `urldecode_json`. |
| `encode64` | `encode64 text` (`e64`) and `decode64 text` (`d64`), from the arguments or stdin. |
| `urltools` | `urlencode text` and `urldecode text`, from the arguments or stdin. |
| `gitignore` | `gi rust,node > .gitignore` writes rules from templates built into the shell, without the network; `gi list` names them. |
| `git_auto_fetch` | Off by default. Inside a repository, runs `git fetch --all` in the background when the last fetch is older than `interval` minutes (10), so ahead/behind stay current. Never asks for a password. Only repositories you own, that git trusts (`safe.directory`) and whose own config names no program (a credential helper, `core.sshCommand`, a remote's `uploadpack`) are fetched; a fetch runs without hooks, `ext::` remotes or submodules and is stopped after 60 seconds. `git-auto-fetch` turns it off or on for one repository. |
| `tmux` | Off by default. When the shell opens outside tmux, attaches to the `session` (`main`), creating it; the shell ends with tmux unless `exit_with_tmux = false`. Skipped in editors' terminals. |
| `you-should-use` | When you type a command that has a shorter alias or abbreviation, shows it once: `tip: gst for git status`. |
| `tool-aliases` | Short aliases for `kubectl` (`k`, `kgp`, `kctx`, `kns`), `docker` (`dps`, `dex`, `dcup`, `dcdn`), `npm` (`ni`, `nr`, `nrd`), `pnpm` (`pni`, `pnr`), `yarn` (`y`, `yr`), `terraform` (`tf`, `tfp`, `tfa`), `ansible` (`ap`, `apc`), `go` (`gob`, `got`), `cargo` (`cb`, `ct`, `cr`), `rsync` (`rsync-copy`, `rsync-synchronize`), `systemctl` (`scs`, `scr`, `jfu`) and the distro's package manager (`agi` for apt, `dnfi` for dnf, `pacin` for pacman). Each group can be turned off. With no arguments, `dsh` picks a running container (its last log lines beside the list) and opens bash in it, or sh when it has no bash, and `dlogs` follows the logs of the one picked; `kctx` and `kns` pick the kubectl context and namespace with the current one first, and `kpod` picks a pod and then whether to follow its logs, open a shell in it or describe it. With arguments they run `docker exec -it`, `docker logs -f`, `kubectl config use-context`, `kubectl config set-context --current --namespace` and `kubectl get pods`. |
| `venv` | `py` for `python3`; `mkv [dir]` makes a virtual environment (`.venv`) and turns it on, `mkv -r` also installs `requirements.txt`; `pip install` outside a virtual environment warns first. |
| `aliases` | `als` lists every alias grouped by the plugin that defined it; `als text` shows only the ones that match. |
| `magic-enter` | Enter on an empty line runs `git status -sb` inside a repository and `ls` elsewhere. |
| `web-search` | `search text` opens a web search in the browser; `search -e github text` uses another engine. |
| `dotenv` | Entering a directory with a `.env` exports its variables. The first time it asks: yes, no, always or never for that directory. "always" holds while the `.env` stays the same; once it changes, the shell asks again. |
| `direnv-load` | When `direnv` is installed, applies its environment on `cd`, at startup and after `direnv allow`. A `direnv` that takes over 5 seconds is stopped, and the shell says so once. |
| `auto-env` | Entering a project activates its `.venv` and puts its `mise` or `asdf` tool versions on `PATH`; leaving takes them off. No shims. |
| `ssh-agent` | Reuses the running agent or the one it started before, and starts one when `~/.ssh` has keys. Keys listed in `identities` are added to a new agent. |
| `colored-man-pages` | Colors in `man`. |
| `command-not-found` | For a missing command, suggests up to 3 close names (`gti` → `git`), or the package that provides it. |
| `autopair` | Types `(`, `[`, `{` and quotes in pairs; typing the closer moves past it and `Backspace` deletes an empty pair. Not before a word, after `\`, or for a quote after a letter (`don't`). |
| `pr` | `gpr` lists the open pull requests (GitHub, with `gh`) or merge requests (GitLab, with `glab`, picked by the `origin` remote) with the state of their CI and the diff beside the list; Enter checks one out, Alt+O opens it in the browser. `gpr 12` checks out #12. Also the `pr` segment. |
| `ai` | `ai "question"` asks the installed AI tool (Claude Code, Codex, opencode, Kiro or `[ai] command`), `ai cmd "words"` and `Alt+I` put the command for them in the next line, `ai fix` corrects the last failed command. Nothing runs without Enter. See [AI](#ai). |
| `bgnotify` | A desktop notification when a command that ran 30 s or more ends, with its status and duration: Windows notifications under WSL, else `notify-send`. Editors, pagers and `ssh` are left out. Set `threshold`, `ignore` and `method` in `[plugins.bgnotify]`. |
| `completions` | `Tab` completes files and commands, and the arguments of git, docker, npm/bun/pnpm/yarn (with the `package.json` scripts), cargo (`-p`, `--bin`, `--example`...), make targets, ssh/scp/rsync hosts, kill, systemctl units, kubectl resources, gh, helm, apt/dnf/pacman/apk packages, rustup and terraform. Other commands use the bash completion script their package installed, read only when that command is completed, or else their options and subcommands from their man page or `--help` (run only for installed programs), cached in `~/.cache/hzksh/help`. `hzksh <Tab>` offers hzksh's own commands, options, themes and designs. When nothing starts with what was typed, Tab offers what holds it (`out` finds `checkout`), then what holds its letters in order (`chk` finds `checkout`), with the matched letters highlighted. |

## Shell builtins

`cd` (`-L` keeps symbolic links in the path, `CDPATH` is searched for
plain names), `pwd` (`-P`), `echo`, `export`, `unset`, `envs` (the exported variables in a picker, secrets masked: Enter edits with `vared`, Alt+C copies, Del unsets), `alias`, `unalias`, `abbr` (`abbr --suggest`, or `hzksh suggest`, proposes abbreviations for the long lines the history repeats and adds the ones you pick to `~/.hzkshrc`), `bind`, `snip` (saved commands with blanks: Alt+S puts one in the line, Tab goes to its next blank), `cheat` (`cheat tar`: offline examples of about a hundred common commands, described in your language, with your snippets and your own from `~/.config/hzksh/cheats/`; Enter puts one in the next line to edit), `recent` (files named by recent commands in this folder that still exist; Enter opens one in the editor, Alt+R puts one in the line), `profile` (`profile use work` exports the variables of `[profiles.work]`, `profile off` puts them back), `present` (presentation mode for sharing the screen; `present off` ends it), `with` (API keys read from `pass`, `secret-tool` or `op` only for the command that needs them), `otp` (two-factor codes: `otp add github` keeps the secret in `pass` or the keyring, `otp github -c` prints and copies the code), `remind` / `later` (a reminder or a command after a delay), `timer` (`timer 25m 'break'` rings and notifies when it ends; `timer list`, `timer cancel`; the `timer` segment shows the time left), `pomodoro` (focus and break in turn, `25m/5m` by default, a long break after every fourth; `pomodoro stats` counts the cycles of today and of the week; the `pomodoro` segment shows the phase), `notifs` (the notices the shell showed, with when and status; Enter runs the command that made one again), `stopwatch` (counts until Enter, Space notes a lap), `port` (what listens on a port, and an offer to stop it; Tab after `kill` offers processes by name), `ptree` (the processes as a tree with CPU and memory from `/proc`; `ptree node` only their branches; Del stops a process or its whole branch after asking, TERM then KILL, never PID 1 or the shell itself), `whouses` (`whouses FILE|PORT|FOLDER`: which process holds a file open, listens on a port or keeps a folder from being unmounted, from `/proc`; `whouses --deleted` lists deleted files still held open with the space they keep, which `disks` and `hzksh clean` also mention), `logs` (`logs nginx -p err --since 10m timeout` searches journald, or the files of `/var/log` where there is no systemd, as on Alpine and WSL without systemd; painted as `hl -l` paints, `-f` follows), `mark` / `marks` / `unmark` (`cd @name` goes to a marked directory from anywhere; in a terminal `marks` shows names and missing folders in the theme's colors), `explain` (what each option, pipe and redirection of a line does, from the man pages installed; Alt+W shows the summary of the command under the cursor),
`source` / `.`, `test` / `[` (with `-a`, `-o`, `!`, parentheses, `-v name` and `-o option`), `type` (`-a`, `-t`), `command` (`-v`, `-V`),
`hash`, `rehash`, `reload`, `jobs`, `fg`, `bg`, `wait` (`-n` for the
first to end), `kill` (`%1`),
`serve` (shares a folder over HTTP on the local network, with a QR code of the address), `qr` (a QR code of any text), `http` (`http :3000/api`, `http POST :3000/users name=ana age:=30 X-Id:7`: builds the JSON and headers, runs the installed `curl` and shows the colored status, headers and an indented JSON body; piped, only the body; `http --last` repeats the request; secret headers keep the line out of the history), `each` (runs a command for many items in parallel, with `{}`/`{.}`/`{/}` and outputs kept apart), `onchange` (runs a command again when files change, skipping what git ignores), `undo` (puts back the last `mv`, `rm` of a small file, `mkdir`, `chmod`, `chown` or `cp` typed at the prompt, and refuses a file that changed since; `undo list` shows the last 20), `bak` (a dated `FILE.YYYYMMDD-HHMMSS.bak` copy; `bak -r` puts the newest back), `rename` (`rename 's/IMG_/photo-/' *.jpg` or `rename -e` in the editor: shows each `old → new` and asks, refuses two names becoming one, swaps cycles, and `undo` takes it back; other uses run the system's `rename`), `pack` (`pack out.tar.zst dir/`: the other way from `extract`, the format by the name, with `tar`/`zip`/`7z`), `checksum` (SHA-256, or `-a md5|sha1|sha512`, compared with the sum given or a `SHA256SUMS` next to the file), `uuid`, `genpass` (`-n 24`, `--words`, `-c` copies), `codec` (`codec b64|b64url|hex|url TEXT` encodes and `codec -d` decodes, from stdin without TEXT), `jwt` (a token's header and payload with `exp`/`iat`/`nbf` as local dates and "expired 3 h ago"; the signature is never verified, and it says so), `ts` (`ts 1767000000`, milliseconds by their length, `ts now`, `ts '2026-12-26 10:00'`: seconds, local date and UTC), `meter` (`cat big.iso | meter | gzip > x.gz` shows bytes, speed and time on stderr without touching the data; `meter FILE` adds a bar and the time left, `-l` counts lines), `loc` (files and lines of code, comment and blank by language, the files git lists so `.gitignore` is followed, counted in parallel; `--json`), `seek` (`seek PATTERN [FOLDER]` looks for a regex in the project's files, following `.gitignore`: a picker with the lines around each match and Enter to open the editor on that line; piped, `file:line:text`), `replace` (`replace PATTERN REPLACEMENT [PATH...]` swaps a regex in the same files: each file's diff and a question first, piped nothing is written without `-y`, `undo` puts the files back), `hdiff` (`hdiff a b` side by side, or one above the other on a narrow screen, with the changed part of each line in reverse; `git diff | hdiff -u`; `[diff] git_pager = true` pages `git diff` and `git show` through it without touching `~/.gitconfig`), `sql` (`sql sales.csv 'select region, sum(total) from sales group by 1'`: SQL on CSV, JSON and SQLite files with the SQLite inside hzksh, each CSV or JSON a table named after the file, SQLite files read-only; `--json`, `--csv`, or a prompt with Tab on tables and columns), `conv` (`conv config.toml -t json`, `conv -f json -t toml` from a pipe, `conv x.yaml -t json`, `.env` too: the same data in another format with the keys in order; configuration YAML without anchors; errors say the line and column), `color` (`color '#ff8800'`: a swatch and the same color as hex, rgb, hsl, oklch and the nearest of the 256; `color test` shows what the terminal draws; `color theme` the theme's colors by `[colors]` key), `sysinfo` (distribution, kernel, uptime, CPU, memory, the disk of the current folder, terminal, shell, theme and font in the theme's colors, and under WSL the WSL and Windows versions, the GPU from `/sys/class/drm` (or WSL's `/dev/dxg`) and the battery from `/sys/class/power_supply` when there are any; read from `/proc` and `/sys` without running programs; `--json`), `disks` (the mounted disks without memory and kernel file systems, each with a bar of its use in the theme's colors and a warning past 90%; under WSL also the free space of the Windows drive that holds `ext4.vhdx`; `--json`), `net` (interfaces with their addresses, the gateway and the name servers in use from `/sys/class/net`, `/proc/net` and `/etc/resolv.conf`; under WSL whether its network is NAT or mirrored; `--public` asks `[net] public_ip_url` for the public address, the only time it uses the network; `--json`), `t` (the project's tasks from `.hzksh.toml` `[tasks]`, package.json, Makefile, justfile, Taskfile and cargo aliases, run from their folder), `proj` (the git repositories under `[projects] roots`, most used first, with branch, changes and last commit; Enter goes in, Alt+E opens the editor), `standup` (your commits since the last working day, or `standup 7`, in those repositories and the current one, grouped by project; piped, one tab-separated line a commit), `imgcat` (pictures in the terminal: kitty, iTerm2, sixel), `svc` (the system's services and yours in a picker with their log beside; start, stop, restart and enable ask for `sudo` only for system services; OpenRC too), `freq` (`cmd | freq` counts the equal lines of the input, the most frequent first, with a bar in the theme's colors and the share of each; `-n 10` only the first ten; piped, `count<TAB>line`), `nums` (`du -sk * | nums` gives count, sum, min, max, mean, median, p90, p99 and standard deviation of the first field of each line, with a histogram; piped, `name<TAB>value`), `hl` (paints what matches each pattern in a theme color as the lines come, `tail -f` included; `-l` paints log levels and dates), `rx` (`rx '(?<year>\d{4})-(\d\d)' 'on 2026-12'` paints the match and lists each group by number and name, with the engine of `[[ =~ ]]`; `-g` every match, `-i`, `-r '$2'` the line after the replacement; a syntax error gives its column), `cal` (this month with today in the theme's colors and the week starting where the locale starts it; `cal -3`, `cal 2027`, `cal 3 2027`, `-m`/`-s`; other options go to the system's `cal`), `waitfor` (waits for a port, a file, a URL, a process to end or a command to work, then runs what follows `--`; `-t 60s` gives up), `new` (`new deploy.sh Dockerfile` makes files from templates: a script gets its shebang, `set -eu` and the execute bit; your own templates go in `~/.config/hzksh/templates/`; an existing file is never overwritten), `scratch` (a new empty folder under `~/.cache/hzksh/scratch/<date>-<n>` to try something in; `scratch list` shows them, `scratch keep` moves the current one to `~/scratch`; `hzksh clean` lists the ones untouched for 7 days), `up` (`up 3` goes three folders up, `up src` up to the nearest folder named `src`; Tab offers their names), `cron` (your crontab's lines and the systemd timers in a picker, each with its next run, "tomorrow 09:00", and how a timer's last run went; `cron add 'every day 9:00' CMD` shows the next three runs and asks before writing, `cron rm` or Del takes a line out), `ask` / `confirm` / `choose` / `spin` (questions for scripts in the theme's colors: `name=$(ask 'Name?' -d guest)`, `confirm 'Delete?'` exits 0 or 1, `choose a b c` or `ls | choose` opens the picker, `spin 'Building' -- make` shows a spinner until the command ends; with no terminal nothing waits: the default, no, the first item, the plain command), `disown`, `pushd`, `popd`, `dirs` (in a terminal the current directory stands out in the theme's color), `read` (`-r`, `-a`, `-p`, `-d`, `-s`,
`-n`/`-N` characters, `-t` seconds), `mapfile` / `readarray` (`-t`, `-d`), `local`, `declare` / `typeset` (`-a`, `-A`,
`-i`, `-x`, `-r`, `-p` (a name that is not set says "not found" and fails), `-l` / `-u` to lower or upper case values, `-n` for
a reference to another variable), `readonly`, `printf` (`-v name` stores
the text), `let`, `getopts`, `shift`, `return`, `break`,
`continue`, `eval`, `exec`, `trap`, `shopt`, `umask`, `ulimit`, `fc` (`-l`, `-s`,
`-e`), `complete`, `compgen`, `help`, `caller`, `times`, `true`, `false`, `:`,
`exit` and `logout` (login shells only). `export -n` stops exporting a variable.

`complete` gives a command simple completions without a plugin:
`complete -W 'start stop status' svc` offers those words after `svc`,
`complete -d goto` offers directories and `complete -f open` files.
`complete -p` lists the definitions and `complete -r svc` removes one.
`compgen` prints candidates for scripts: `compgen -c gi` (commands), `-b`
builtins, `-a` aliases, `-A function`, `-k` keywords, `-v` variables, `-f`
files, `-d` directories, `-W 'words'`, with `-P`/`-S` for a prefix and suffix.

`Alt+E` opens the line being typed in `$VISUAL` or `$EDITOR` (`vi` when
neither is set) and loads the edited text back. `Alt+H` shows help for the
command under the cursor (`help` for a builtin, the manual page or the start
of `--help` for a program) and keeps the line.
`Alt+P` opens the palette: one list, searched as you type, of the keys, the
builtins, the `hzksh` commands, the plugins to turn on or off, the themes and
the prompt designs. A key runs and says which key it is; the rest goes in the
line.

`exit` (or Ctrl+D) with jobs still stopped or running warns first; a second
`exit` leaves. Closing the terminal sends `SIGHUP` to the jobs, except those
marked with `disown -h`.
`~+` and `~-` expand to the current and previous directory; `$RANDOM`,
`$SECONDS`, `$PPID`, `$LINENO`, `$EPOCHSECONDS`, `$EPOCHREALTIME`,
`${FUNCNAME[@]}`, `$UID`, `$EUID`, `$HOSTNAME`, `$HOSTTYPE`, `$OSTYPE`, `$MACHTYPE`, `$SRANDOM`, `$BASHPID` and
`$COLUMNS` / `$LINES` work as usual (`$HZKSH_PID` is the process running
the command, which differs from `$$` in a subshell); `RANDOM=n` seeds `$RANDOM`. `help` lists
the builtins (`help cd` shows one), `caller` says where the running
function was called from and `times` prints the CPU time used. Arithmetic takes
`0x1f`, octal `017` and any base from 2 to 64 (`2#1010`, `16#ff`,
`10#08`). It is integer arithmetic until a number has a decimal point:
`$((7 / 2))` is 3, `$((7 / 2.))` is 3.5 and `$((1.5 + 1))` is 2.5.

In a pipeline only the last builtin or function runs in the shell itself
(`echo 1 | read x` sets `x`); one before it runs in a subshell, so output of
any size flows from one builtin to the next.

`set` changes options and the positional parameters: `-e` stops a script at
the first failing command, `-u` makes unset variables an error, `-x` prints
each command before it runs, `-o pipefail` fails a pipeline when any of its
commands fails, `-C` keeps `>` from overwriting files (`>|` still does),
`-f` turns globbing off, `-a` exports every variable assigned from then on
(`set -a; . ./.env; set +a`) and `-E` takes the `ERR` trap into functions
and subshells. `set +o` prints the commands that restore the options
(`o=$(set +o); ...; eval "$o"`). `shopt -s` / `-u` sets `nullglob` (a glob
without matches expands to nothing instead of an error), `dotglob`
(wildcards match hidden names), `nocaseglob` and `nocasematch` (`case`,
`[[ == ]]` and `=~` ignore case); `extglob` and `globstar` are always on.
`trap` runs commands on `EXIT`, on `ERR` and on signals such as `INT`,
`TERM`, `PIPE`, `TSTP`, `CONT`, `TTIN`, `TTOU` and `XFSZ`; `trap '' PIPE` ignores
the signal, and the programs started after it keep ignoring it. A subshell starts without
the traps outside, and a trap set inside `( )` runs when that subshell ends.

Globs know `*`, `?`, `**` (any depth: `**/` the folders, `**` everything
below), `[a-z]`, `[!x]`, POSIX classes (`[[:alpha:]]`, `[[:digit:]]`,
`[[:upper:]]`...) and extended groups:
`@(a|b)` one of them, `?(x)` optional, `*(x)` and `+(x)` repeated, `!(x)`
anything but. The same patterns work in `case`, `[[ == ]]` and
`${v%pattern}`. `$'a\tb'` decodes backslash escapes (`\n`, `\e`, `\x41`,
`\u00e9`, `\cA`).

Redirections reach any descriptor: `exec 3>log` opens fd 3 for the rest of
the shell (`echo x >&3`, `exec 3>&-` closes it), `cmd 2>&-`, `read l <&7`,
`<>` opens for reading and writing, `a |& b` pipes stdout and stderr, and
`exec {fd}>file` picks a free descriptor and stores its number in `$fd`.

Words expand braces (`file{1,2}.txt`, `{01..10}`, `{a..e}`) and every
parameter form: `${v:-default}` and `${v-default}`, `${v#prefix}`,
`${v%%suffix}`, `${v/old/new}`, `${v//old/new}`, `${v:1:3}`, `${v^^}`,
`${v,,}`, `${v:?message}`, `${!name}`, `"${@:2}"` and `${v@a}` (the
variable's attributes).

`[[ ... ]]` tests without splitting or globbing: `==` and `!=` match a
pattern, `=~` a regular expression (the match goes to `BASH_REMATCH`),
`<` and `>` compare strings, `-eq`/`-lt`... compare arithmetic values, and
`&&`, `||`, `!` and parentheses combine tests. Here-documents (`<<EOF`,
`<<'EOF'` without expansions, `<<-EOF` without leading tabs) and
here-strings (`<<< "$text"`) feed a command's input.

Arrays: `a=(one "two three")`, `a[5]=x`, `a+=(more)`, `${a[1]}`, `${a[-1]}`,
`"${a[@]}"` (one argument per element), `${#a[@]}`, `${!a[@]}` (the
indexes), `${a[@]:1:2}` and `unset 'a[1]'`. `declare -A m` makes an
associative array (`m[key]=value`). `$PIPESTATUS` holds the status of each
command of the last pipeline, and `BASH_REMATCH` the match of `=~` and its
groups.

`<(cmd)` and `>(cmd)` pass a command's output (or input) as a file name:
`diff <(sort a) <(sort b)`, `while read -r l; do ...; done < <(cmd)`.
`select name in words` shows a numbered menu, and a `case` arm may end in
`;&` (run the next arm too) or `;;&` (keep testing).

In the interactive shell, `!!` repeats the last command (`sudo !!`), `!$`
is its last word, `!^` its first argument and `!*` all of them; `!git`
runs the last command starting with `git`, `!?text?` the last containing
`text`, `!42` and `!-2` a numbered entry, and `:n` picks one word
(`!!:1`). The expanded line is shown before it runs and is what the
history keeps. The [user guide](#documentation) covers the syntax and the
keys.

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
hzksh plugin update           # newer commits of plugins from git, then rebuild
```

`plugin add` refuses a repository that does not exist or a crate that does not
depend on `hzksh-api`. `plugin list` shows the commit each plugin from git was
built at and says when there is a newer one. A plugin that fails to build is
left out of `rebuild` with the reason, and the others still go in.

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

Icons have names: `hzksh_api::icons` holds each one's Nerd Font glyph
(`icons::GIT_STAGED`), and the shell draws it in the user's mode or as their
`[icons]` override. A segment puts the constant in its text or icon, a
completer marks its candidates with `Candidate::new(x).icon(icons::KIND_BRANCH)`,
and a command gets the drawn form with `shell.icon(icons::FOLDER)`.
`hzksh_api::fuzzy` has the matching the shell uses: `rank` (how a candidate
matches what was typed) and `closest` (the name meant by a typo).

Hooks run on `chpwd`, `ready` (once, after the rc files), `precmd`,
`preexec`, `postexec` and Enter on an empty line.

A plugin that panics or fails `init` is turned off with a message, and the
shell keeps running. The API reference is in the doc comments of
`crates/hzksh-api`: run `cargo doc -p hzksh-api --open`.

## Building and testing

```sh
scripts/gate.sh                        # every check a pull request must pass
cargo build --release                  # target/release/hzksh
cargo test --workspace                 # unit, /bin/sh compatibility, fuzzing and pty tests
HZKSH_FUZZ_ROUNDS=400000 cargo test -p hzksh --test fuzz   # fuzz longer
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo bench -p hzksh --bench interactive   # prompt render, highlight, history
./scripts/bench-startup.sh             # startup time (needs hyperfine)
cargo build --release && cargo run -p hzksh-docs -- demo target/release/hzksh docs/demo.svg
                                       # records the animation above again
```

`scripts/gate.sh` runs what CI runs: formatting, clippy, the tests (and fails
when they leave an `hzksh-*` folder in `TMPDIR`), the API docs and
`cargo audit`. It also compares the speed and memory with the last
release: that release is built once in `target/bench-base/<tag>` and kept,
fresh copies of both binaries are timed in turns (a binary the linker just
wrote starts slower than a copy of itself), and the gate fails when the tree is more
than 30% slower in startup or a benchmark, or 10% in a script or the memory of
`hzksh -c true` (the median of 15 runs: one run varies by about 8% with what
the page cache holds). `--slower-ok` reports a slowdown on purpose without failing;
`--no-bench` skips the check while iterating.

The minimum Rust version is 1.95 (`rust-version` in `Cargo.toml`).

The repository has the following layout:

| Path | Contents |
|---|---|
| `crates/hzksh` | The shell: parser, executor, job control, line editor, prompt, plugin host and CLI. |
| `crates/hzksh-api` | The plugin API. |
| `crates/hzksh-docs` | The documentation site generator and the demo recorder. |
| `crates/plugins/*` | The built-in plugins and segments. |
| `packaging/` | Release packaging: nfpm config, `/etc/shells` scripts and the PKGBUILD. |

To release a version, run `scripts/bump.sh X.Y.Z` (the version in
`Cargo.toml`, `Cargo.lock` and the README's install commands), merge that as
`chore: release X.Y.Z`, and tag the merge `vX.Y.Z`. `scripts/release.sh`
also puts the version in the README when it was forgotten, and refuses to
publish until that change is committed. The docs site's "What changed" page
lists each release's pull requests from the merge commits. Then either push the tag and let the `release` workflow build and
publish, or build on your own machine:

```sh
scripts/release.sh             # Linux binaries, packages, SHA256SUMS and signature in dist/
git push origin vX.Y.Z
scripts/release.sh --publish   # the same, then the GitHub release
```

`scripts/release.sh` needs `cargo-zigbuild`, zig 0.13, nfpm, groff, and
`minisign` or `rsign` with the release key (`HZKSH_SIGNING_KEY`, by default
`~/.config/hzksh-release/minisign.key`). macOS builds need a Mac: the
workflow makes them, the script does not.

## Same config everywhere

`hzksh sync init <git-url>` keeps `config.toml`, `~/.hzkshrc`, themes,
snippets, plugins and marks in a git repository; `hzksh sync clone <git-url>`
brings them to another computer and `hzksh sync` keeps both in step. History
and files with secrets never go in, and `[host.<name>]` in `config.toml`
holds what only one computer uses.

## Contributing

Changes reach `main` through one pull request per roadmap step (issue #1),
each passing `scripts/gate.sh` first. Branch names, the commit and
pull-request format, translations, tests and when a pull request is merged
are in [Opening a pull request](docs/pages/contributing.html), also part of
the documentation site.

## License

MIT

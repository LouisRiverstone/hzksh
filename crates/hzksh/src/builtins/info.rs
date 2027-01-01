//! `help`, `caller` and `times`: what the shell is and is doing.

use std::io::Write;
use std::sync::Arc;

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

/// One line of usage and one of description per builtin, for `help`.
pub(crate) const HELP: &[(&str, &str, &str)] = &[
    (":", ":", "Does nothing and succeeds."),
    ("true", "true", "Succeeds."),
    ("false", "false", "Fails (status 1)."),
    (
        "cd",
        "cd [-L|-P] [dir | -]",
        "Changes the directory: home without an argument, the previous one with -, CDPATH for plain names. -L keeps symbolic links in the path.",
    ),
    (
        "pwd",
        "pwd [-P]",
        "Prints the current directory; -P resolves symbolic links.",
    ),
    (
        "echo",
        "echo [-neE] [text...]",
        "Prints its arguments. -n leaves out the newline, -e decodes backslash escapes.",
    ),
    (
        "printf",
        "printf [-v name] format [args...]",
        "Formats and prints its arguments (%s %d %x %f %b %q...); the format repeats while arguments are left. -v stores the text in name.",
    ),
    (
        "exit",
        "exit [n]",
        "Ends the shell with status n (the last status by default).",
    ),
    (
        "logout",
        "logout [n]",
        "Ends a login shell, like exit; elsewhere it is an error.",
    ),
    (
        "export",
        "export [-n] [name[=value]...]",
        "Puts variables in the environment of the commands run; -n takes them out. Without names, lists them.",
    ),
    (
        "unset",
        "unset [-f|-v|-n] name...",
        "Removes variables (or functions with -f). -n removes a reference itself instead of what it names.",
    ),
    (
        "type",
        "type [-a|-t|-p|-P] name...",
        "Says what runs for each name: alias, keyword, function, builtin or file. -a lists every match; -p prints only a file's path, -P searches PATH even for builtins.",
    ),
    (
        "rehash",
        "rehash",
        "Forgets the cached locations of programs.",
    ),
    (
        "reload",
        "reload",
        "Reads config.toml and the rc file again.",
    ),
    (
        "path",
        "path add [-a] DIR... | rm DIR... | list | clean",
        "Changes $PATH without writing a directory twice; list marks missing and repeated ones.",
    ),
    (
        "every",
        "every [-n COUNT] INTERVAL COMMAND",
        "Runs a command every interval, the lines that changed in reverse.",
    ),
    (
        "retry",
        "retry [-n TIMES] [-d DELAY] COMMAND",
        "Runs a command until it works, waiting twice as long each time.",
    ),
    (
        "bench",
        "bench [-n RUNS] [-w WARMUP] COMMAND",
        "Times a command over several runs: mean, deviation, min and max.",
    ),
    (
        "waitfor",
        "waitfor [-t TIME] port N | file PATH | url URL | pid N | cmd CODE [-- COMMAND]",
        "Waits until a port opens, a file appears, a URL answers, a process ends or a command works, then runs the command after --. -t gives up with status 1.",
    ),
    (
        "freq",
        "cmd | freq [-n N]",
        "Counts the equal lines of the input and lists them from the most to the least frequent, ties in the order they came; -n shows only the first N and empty lines do not count. At a terminal each line has its count, a bar against the most frequent and its share; piped, count, tab and line.",
    ),
    (
        "nums",
        "cmd | nums",
        "Summarizes the numbers of the input, one a line (the first field): count, sum, min, max, mean, median, p90, p99 and standard deviation. Lines without a number are skipped. At a terminal the values are lined up with a histogram below; piped, name, tab and value.",
    ),
    (
        "hl",
        "hl [-l] [--color] PATTERN...",
        "Paints what matches each pattern in a color of the theme, line by line as it comes; -l paints log levels and dates.",
    ),
    (
        "cal",
        "cal [-1|-3|-y] [-m|-s] [--color[=WHEN]] [[MONTH] YEAR]",
        "Shows this month with today in the theme's colors, the week starting on the day the locale (LC_TIME) starts it; -m starts it on Monday, -s on Sunday. cal -3 shows the month before and the one after too, cal 2027 or cal -y a whole year, cal 3 2027 one month. Other options, and years before 1753, go to the system's cal.",
    ),
    (
        "rx",
        "rx [-i] [-g] [-r REPLACEMENT] [--color] PATTERN [TEXT...]",
        "Tries a regular expression, with the engine of [[ =~ ]] and hl, on TEXT or on each line of the input: each line that matches is shown with the match painted and, under it, where the match is and every group by number and name. -g shows every match, -i ignores case and -r shows the line after the replacement ($1, ${name}). A syntax error points at its column. Exits 1 when nothing matches.",
    ),
    (
        "svc",
        "svc [ACTION NAME [--user] | list]",
        "Lists the system's services and yours in a picker, the log beside; Enter shows the status and offers start, stop, restart, enable, disable and the log, with sudo only when needed.",
    ),
    (
        "ask",
        "ask QUESTION [-d DEFAULT] [--secret]",
        "Asks QUESTION on the terminal and prints the answer, for $(ask ...) in scripts; Enter alone gives the DEFAULT, --secret hides what is typed. With no terminal it prints the DEFAULT, or fails with status 2 when there is none.",
    ),
    (
        "confirm",
        "confirm QUESTION",
        "Asks a yes or no question on the terminal: status 0 for yes, 1 for anything else. With no terminal the answer is no.",
    ),
    (
        "choose",
        "choose ITEM... | COMMAND | choose",
        "Shows the items (the arguments, or one a line of the input) in the picker and prints the one chosen; status 1 when closed with Esc. With no terminal it prints the first.",
    ),
    (
        "spin",
        "spin LABEL -- COMMAND...",
        "Runs the command with a spinner and LABEL until it ends, then a check mark or a cross; what the command printed shows only when it fails. The status is the command's. With no terminal it only runs the command.",
    ),
    (
        "cron",
        "cron [add [-y] SCHEDULE COMMAND... | rm | list]",
        "Lists your crontab's lines and the timers of systemd, the soonest first, each with when it runs next (tomorrow 09:00) and how the last run of a timer went; Del removes a crontab line after asking. cron add shows the line and its next three runs and writes it only after you agree (-y skips the question); the schedule is five fields, @hourly and the like, or words such as 'every day 9:00' or 'every 15 minutes'. cron rm picks a line to remove. Piped, prints the list.",
    ),
    (
        "new",
        "new FILE... | new --list",
        "Makes each FILE from a template chosen by its name (Dockerfile, Makefile, .editorconfig, .gitignore) or its extension (.sh, .bash, .py, .rs, .go, .html); a script starts with its shebang and set -eu and can run, {{name}} becomes the file's name. Templates in ~/.config/hzksh/templates add to these or replace them: templates/Dockerfile for files named so, templates/sh for every .sh. A file that exists is never touched. new --list shows the templates.",
    ),
    (
        "scratch",
        "scratch [list | keep [DEST]]",
        "Makes a new empty folder in ~/.cache/hzksh/scratch, named by the date and a number, and goes into it. scratch list shows them, the newest first, with size and age; Enter goes into one. scratch keep moves the one you are in to ~/scratch, or to DEST, and follows it. hzksh clean lists the ones untouched for 7 days.",
    ),
    (
        "up",
        "up [N | NAME]",
        "Goes up N folders (one by default), or up to the nearest folder above named NAME; Tab after up offers the names of the folders above.",
    ),
    (
        "sizes",
        "sizes [FOLDER]",
        "Shows what takes the space in FOLDER (the current one by default), biggest first, measured on disk in parallel as hzksh clean measures: links are not followed and another disk is not entered. Enter goes into a folder, Backspace back up, Del moves the selected item to the trash after asking: only below HOME, and never what [clean] keep holds. Piped, prints the sizes.",
    ),
    (
        "dupes",
        "dupes [-m SIZE] [FOLDER]",
        "Lists the files with the same content below FOLDER (the current one by default), the most space wasted first; only files of the same size are read, compared by SHA-256. Links are not followed, another disk and .git are not entered and a file with two hard links counts once. -m SIZE (bytes, K, M or G) skips smaller files; empty ones never count. Piped, prints only the paths, an empty line between groups. Nothing is deleted.",
    ),
    (
        "dirdiff",
        "dirdiff [-q] A B",
        "Lists what differs between the folders A and B: - is only in A, + only in B and ~ a file with other content. Files of the same size are compared byte by byte; of other sizes, not read. Links are not followed (their targets are compared), another disk and .git are not entered and a folder on one side only is listed once. Piped, prints only these lines. -q prints nothing. Exits 0 when the folders are equal, 1 when they differ and 2 when they cannot be compared. Nothing is copied or changed.",
    ),
    (
        "tree",
        "tree [-L N] [-a] [-d] [FOLDER]",
        "Draws the folder as a tree, folders first. In a git repository only what git lists, so .gitignore is followed; elsewhere everything but hidden folders. -L N stops N levels down, -d shows only folders and -a shows everything but .git. Links are not followed and another disk is not entered. Piped, prints only the tree, without color. Stops at 2000 lines. Options it does not know go to the system's tree.",
    ),
    (
        "chars",
        "chars [FILE...] | cmd | chars",
        "Shows what does not show in FILE (or in the piped text) and breaks scripts and configs: \\r line ends, a byte order mark, no-break and zero width spaces, direction marks, control characters, bytes that are not UTF-8, and curly quotes and dashes copied from documents. Only those lines are listed, each mark in color, then the line endings, trailing spaces and a missing final newline. Piped, prints file:line:column: kind. Exits 1 when something suspect is found, 0 when clean and 2 on wrong usage or a file that cannot be read. Nothing is changed.",
    ),
    (
        "trash",
        "trash FILE... | list | restore NAME... | empty",
        "Moves files to the desktop's trash, lists it, puts them back or empties it.",
    ),
    (
        "undo",
        "undo | undo list",
        "Puts back the last mv, rm, mkdir, chmod, chown or cp typed at the prompt; list shows the last 20.",
    ),
    (
        "bak",
        "bak FILE... | bak -r FILE...",
        "Copies a file or folder to FILE.YYYYMMDD-HHMMSS.bak; -r puts the newest copy back.",
    ),
    (
        "rename",
        "rename [-n] [-y] 's/OLD/NEW/[gi]' FILE... | rename -e [FILE...]",
        "Renames many files by an expression or in the editor, showing each change and asking first; undo takes it back.",
    ),
    (
        "pack",
        "pack OUT SOURCE...",
        "Makes an archive (tar.gz, tar.zst, tar.xz, tar.bz2, tar, zip, 7z) chosen by the name, with the programs installed.",
    ),
    (
        "checksum",
        "checksum [-a md5|sha1|sha256|sha512] FILE... [EXPECTED]",
        "Prints a file's sum and compares it with the one given or listed in SHA256SUMS next to it.",
    ),
    (
        "uuid",
        "uuid [-n COUNT]",
        "Prints a random UUID (version 4).",
    ),
    (
        "genpass",
        "genpass [-n LENGTH] [--words] [-c]",
        "Makes a random password, or made-up words with --words; -c copies it instead of printing.",
    ),
    (
        "codec",
        "codec [-d] b64|b64url|hex|url [TEXT...]",
        "Encodes TEXT (the arguments, or standard input) as base64, base64url, hex or URL percent-encoding; -d decodes. Binary input stays whole.",
    ),
    (
        "otp",
        "otp [NAME] [-c] | otp add NAME",
        "Codes of two-factor authentication (TOTP, RFC 6238). otp add NAME asks for the secret, base32 or the otpauth:// URL of the QR code, without showing it, keeps it in pass or the system keyring (secret-tool) and names it under [secrets] as OTP_NAME. otp NAME prints the current code with the seconds it has left; -c also copies it. otp alone opens a picker of the names. SHA-1, SHA-256 and SHA-512, 6 to 10 digits.",
    ),
    (
        "jwt",
        "jwt [TOKEN]",
        "Shows the header and the payload of a JSON Web Token (an argument or standard input), with exp, iat and nbf as local dates, how far they are from now and whether it expired. The signature is not verified, and every output says so.",
    ),
    (
        "ts",
        "ts [SECONDS|MILLISECONDS|now|DATE]",
        "Converts between seconds since 1970 (or milliseconds, told by their length) and dates: ts 1767000000, ts now, ts '2026-12-26 10:00' (read in the local zone unless it has an offset). Prints the seconds, the milliseconds, the local date, UTC and how far it is from now. Piped with no argument, runs an installed ts instead.",
    ),
    (
        "meter",
        "meter [-l] [FILE]",
        "Copies its input (FILE, or standard input) to its output unchanged and shows on stderr how much went through, how fast and for how long; reading a file, also a bar, the share done and the time left. -l counts lines. Away from a terminal it only copies.",
    ),
    (
        "seek",
        "seek [-i] PATTERN [FOLDER]",
        "Looks for the regex PATTERN in the files of FOLDER (the current one by default): in a git repository the files git lists, so .gitignore is followed; elsewhere every file below, hidden folders left out. Binary files are skipped. At a terminal the matches are listed with the lines around each beside them, and Enter opens $VISUAL or $EDITOR on that line; piped, prints file:line:text. -i ignores case. Stops at 2000 matches. Exits 1 with no match and 2 with a bad pattern.",
    ),
    (
        "replace",
        "replace [-i] [-F] [-n] [-y] PATTERN REPLACEMENT [PATH...]",
        "Swaps the regex PATTERN for REPLACEMENT ($1, ${name}, $$) in every file seek looks at, or in the files and folders given. At a terminal it shows what changes in each file and asks; piped, prints file:line:new text and writes nothing without -y. -n only shows, -y does not ask, -F takes both as plain text, -i ignores case. A pattern crosses lines only with a \\n written in it. Binary files, links and files over 10 MiB are left alone. At the prompt, undo puts the files back. Exits 1 with no match or a no, 2 with a bad pattern, saying the column.",
    ),
    (
        "loc",
        "loc [FOLDER] [--json]",
        "Counts files and lines of code, of comment and blank by language in FOLDER (the current one by default), most code first, reading the files side by side and in pieces. In a git repository the files are the ones git lists, so .gitignore is followed; elsewhere every file below, hidden folders left out. --json prints the same for scripts.",
    ),
    (
        "hdiff",
        "hdiff [--color] [-w COLUMNS] OLD NEW | hdiff -u",
        "Shows the differences between two files side by side (one above the other when the screen has fewer than 100 columns), with the part of each changed line that changed in reverse, in the theme's colors. -u reads a unified diff from standard input instead (git diff | hdiff -u); lines that are not part of one pass through. Exits 0 when the files are the same, 1 when they differ. With [diff] git_pager = true, git diff and git show page through it.",
    ),
    (
        "conv",
        "conv [-f json|toml|yaml|env] -t json|toml|yaml|env [FILE]",
        "Converts data between JSON, TOML, YAML and .env, read from FILE or from standard input: conv config.toml -t json, conv -f json -t toml. The input's format comes from -f or the file's name. YAML is the kind configuration files use: mappings, lists, scalars, comments and | or > blocks, without anchors, aliases or tags. A text that does not parse says the line and column. JSON goes out in the theme's colors on a terminal.",
    ),
    (
        "color",
        "color COLOR | test | theme",
        "Shows a color (#rrggbb, #rgb, rgb(R, G, B) or one of the 256 by number) as a swatch and as hex, rgb, hsl, oklch and the nearest of the 256 terminal colors. color test shows what the terminal draws: the 16 and 256 colors, a truecolor ramp and the underline styles. color theme shows each color of the current theme by its [colors] key.",
    ),
    (
        "net",
        "net [--public] [--json]",
        "Shows each network interface with its state, hardware address and addresses, the default gateways, the name servers in use (and the ones systemd-resolved asks) and the search domains, read from /sys/class/net, /proc/net and /etc/resolv.conf; under WSL whether its network is NAT or mirrored. --public also asks [net] public_ip_url (https://api.ipify.org by default) for the public address: the only time net uses the network. --json prints the same as one JSON object.",
    ),
    (
        "disks",
        "disks [--json]",
        "Shows the mounted disks (no memory, kernel or container file systems, each device once) with a bar of their use in the theme's colors, the space used and the device, and warns past 90%. Read from /proc/self/mounts. Under WSL also the free space of the Windows drive that holds ext4.vhdx, with a warning when the virtual disk could grow past it; nothing runs on Windows for it. --json prints the same as one JSON object.",
    ),
    (
        "sysinfo",
        "sysinfo [--json]",
        "Shows the distribution, kernel, uptime, CPU, memory, the disk of the current folder, the terminal, the shell, the theme and the font, in the theme's colors and with its icons; under WSL also the WSL version and Windows'. Read from /proc, /sys and config files without running programs (Windows' version is asked to the registry once and kept). Memory or disk past 90% is painted as an error. --json prints the same as one JSON object. The GPU (from /sys/class/drm, or WSL's /dev/dxg) and the battery (from /sys/class/power_supply) are shown when there are any.",
    ),
    (
        "envs",
        "envs [QUERY]",
        "Lists the exported variables with their values beside them; values that look like secrets (tokens, passwords, keys) are masked by the patterns that keep them out of the history. Enter edits one with vared, Alt+C copies its value and Del unsets it. Piped, prints NAME=value lines, masked the same way.",
    ),
    (
        "vared",
        "vared NAME",
        "Edits the value of a variable in the line editor.",
    ),
    (
        "alias",
        "alias [name[=value]...]",
        "Defines or lists aliases.",
    ),
    (
        "unalias",
        "unalias [-a] name...",
        "Removes aliases (-a: all of them).",
    ),
    (
        "abbr",
        "abbr [-g] [name=expansion] | abbr -e name... | abbr --suggest [--min N] [--top N]",
        "Defines or lists abbreviations, expanded in the line when Space or Enter is pressed. -g expands anywhere in the line; a % marks where the cursor goes. --suggest (hzksh suggest) proposes one for each long line the history repeats; the ones you choose are added to ~/.hzkshrc.",
    ),
    (
        "bind",
        "bind [key command]",
        "Binds a key to a command, or lists the bindings.",
    ),
    (
        "test",
        "test expr / [ expr ]",
        "Checks files (-f -d -e -r -w -x...), strings (-z -n = !=), numbers (-eq -lt...), variables (-v) and set options (-o).",
    ),
    (
        "source",
        "source file [args...] / . file [args...]",
        "Runs a file in this shell; the arguments become $1, $2 while it runs.",
    ),
    (
        "jobs",
        "jobs [-lprs]",
        "Lists background and stopped jobs; -p only their process groups, -l with them, -r running only, -s stopped only.",
    ),
    ("fg", "fg [%n]", "Brings a job to the foreground."),
    ("bg", "bg [%n]", "Resumes a stopped job in the background."),
    (
        "wait",
        "wait [-n] [%n | pid...]",
        "Waits for jobs to end and returns the status of the last; -n returns at the first to end.",
    ),
    (
        "kill",
        "kill [-s sig | -sig] %n|pid... / kill -l [n|name...]",
        "Sends a signal (TERM by default) to jobs or processes; -0 only checks that they exist; -l lists the signals.",
    ),
    (
        "disown",
        "disown [-ahr] [%n...]",
        "Forgets jobs, so they keep running after the terminal closes. -h keeps them listed and only spares them the hangup; -a takes every job, -r the running ones.",
    ),
    (
        "return",
        "return [n]",
        "Leaves a function (or a sourced file) with status n.",
    ),
    (
        "break",
        "break [n]",
        "Leaves the innermost loop (or n loops).",
    ),
    (
        "continue",
        "continue [n]",
        "Goes to the next turn of the innermost loop (or of the n-th).",
    ),
    (
        "local",
        "local [-a|-A|-n|-l|-u...] name[=value]...",
        "Declares variables that exist only while the function runs.",
    ),
    (
        "shift",
        "shift [n]",
        "Drops the first n positional parameters (1 by default).",
    ),
    (
        "read",
        "read [-ers] [-a name] [-d c] [-i text] [-n n|-N n] [-p prompt] [-t secs] [-u fd] [name...]",
        "Reads a line and splits it into the names (REPLY without names). -u reads from another descriptor; -e uses the line editor, with -i text already typed. Status 1 at end of input, 142 when -t runs out.",
    ),
    (
        "mapfile",
        "mapfile [-t] [-d c] [-s skip] [-n max] [-O origin] [-u fd] [-C callback [-c every]] [name]",
        "Reads lines of input into an array (MAPFILE by default). -t drops the newlines, -d splits on another character, -s skips lines, -n stops after max, -O starts at an index and keeps the rest, -C runs a callback every -c lines.",
    ),
    (
        "set",
        "set [-aeuxfCE] [-o option] [--] [args...]",
        "Turns options on (-) or off (+), or sets the positional parameters. -o alone lists the options.",
    ),
    (
        "shopt",
        "shopt [-s|-u|-q|-p] [name...]",
        "Globbing and matching options: nullglob, dotglob, nocaseglob, nocasematch (extglob and globstar are always on).",
    ),
    (
        "let",
        "let expr...",
        "Evaluates arithmetic; status 0 when the last value is not 0.",
    ),
    (
        "trap",
        "trap [command] [signal | EXIT | ERR...]",
        "Runs a command on a signal, on exit or on a failing command. Without arguments, lists the traps.",
    ),
    (
        "eval",
        "eval [args...]",
        "Runs its arguments, joined by spaces, as a command line.",
    ),
    (
        "exec",
        "exec [-c] [-a name] [command [args...]] [redirections]",
        "Replaces the shell with a command, or applies redirections to the shell itself (exec 3>file). -a sets the command's argv[0], -c clears its environment.",
    ),
    (
        "command",
        "command [-p] [-v|-V] name [args...]",
        "Runs a command, skipping functions and aliases; -p looks it up in a standard PATH; -v and -V say what it is.",
    ),
    (
        "builtin",
        "builtin name [args...]",
        "Runs the builtin, even when a function has the same name.",
    ),
    (
        "enable",
        "enable [-n] [name...]",
        "Lists the builtins; -n turns one off so a file or function of that name runs, enable name turns it back on.",
    ),
    (
        "suspend",
        "suspend [-f]",
        "Stops the shell until it gets SIGCONT; a login shell needs -f.",
    ),
    (
        "hash",
        "hash [-r] [name...]",
        "Lists or remembers program locations; -r forgets them.",
    ),
    (
        "pushd",
        "pushd [dir | +n]",
        "Changes directory and keeps the old one on the stack.",
    ),
    (
        "popd",
        "popd [+n]",
        "Goes back to the directory on top of the stack.",
    ),
    ("dirs", "dirs [-c|-v|-p]", "Lists the directory stack."),
    (
        "fix",
        "fix [-y | -p]",
        "Runs the last failed command again, corrected: a mistyped command, a missing sudo, git push without upstream, a branch that does not exist. -y runs without asking, -p only prints it.",
    ),
    (
        "take",
        "take DIR | URL.git | URL.tar.gz",
        "Creates the directory and changes to it; clones a repository or downloads and extracts an archive into it first.",
    ),
    (
        "declare",
        "declare [-aAilnrux] [-p] [-g] [name[=value]...]",
        "Sets variable attributes: array, associative, integer, lower/upper case, reference (-n), read-only, exported. -p prints them.",
    ),
    (
        "readonly",
        "readonly [-p] [name[=value]...]",
        "Makes variables read-only.",
    ),
    (
        "getopts",
        "getopts optstring name [args...]",
        "Parses options in a loop: each call puts the next one in name, its value in OPTARG.",
    ),
    (
        "umask",
        "umask [-S] [mode]",
        "Shows or sets the mask of permissions for new files.",
    ),
    (
        "ulimit",
        "ulimit [-a] [-cdfnstv] [limit]",
        "Shows or sets resource limits.",
    ),
    (
        "fc",
        "fc [-l] [-s] [-e editor] [first [last]]",
        "Lists, edits or runs again commands from history.",
    ),
    (
        "help",
        "help [name]",
        "Shows these lines; for a name that is not a builtin, its manual page.",
    ),
    (
        "caller",
        "caller [n]",
        "Prints the line and file (and with n, the function) of the call to the running function.",
    ),
    (
        "complete",
        "complete [-F func] [-W words] [-d] [-f] name... / complete -r name... / complete -p",
        "Sets what Tab offers after a command: a list of words, directories, files. -r removes it, -p lists the definitions.",
    ),
    (
        "compgen",
        "compgen [-abcdefkv] [-A action] [-W words] [-P prefix] [-S suffix] [word]",
        "Prints the candidates of each kind that start with word: commands, builtins, aliases, functions, keywords, variables, files, directories or the given words.",
    ),
    (
        "present",
        "present [off]",
        "Turns on presentation mode, for sharing the screen: the prompt hides the user, the host and the start of paths, history suggestions stop, env and export -p mask values that look like secrets, and the lines run are not saved to the history file. A small mark in the prompt shows it is on; present off ends it. hzksh present does the same, and outside hzksh opens a shell in that mode. [present] auto = true turns it on in a shell hzksh record is recording.",
    ),
    (
        "profile",
        "profile [use NAME | off]",
        "Lists the environment profiles of config.toml, the one on marked with *: each [profiles.NAME] holds variables (AWS_PROFILE, KUBECONFIG, GIT_AUTHOR_EMAIL...). use NAME exports them, off puts every variable back as it was. A profile with dirs = [\"~/work/**\"] turns on by itself inside those folders and off on leaving them; one turned on by hand stays. The profile segment shows the one on, and git commit asks first when the commit email is not the one the profile or [git] identity expects.",
    ),
    (
        "recent",
        "recent [QUERY]",
        "Lists the files that were arguments of the recent commands run in this folder and still exist (vim src/main.rs, cat .env), newest first, with the start of each beside the list. Enter opens one in $VISUAL or $EDITOR; Alt+R at the prompt picks one and puts it in the line. Piped, prints them.",
    ),
    (
        "snip",
        "snip add NAME TEMPLATE | snip list | snip rm NAME...",
        "Saves commands with blanks ({{name}} or {{name:default}}), lists them with the project's, or removes them. Alt+S puts one in the line; Tab goes to its next blank.",
    ),
    (
        "cheat",
        "cheat [COMMAND]",
        "Shows practical examples of about a hundred common commands (tar, git, docker, find, ssh...), described in your language, with your snip snippets for the same command and your own examples from ~/.config/hzksh/cheats/ (a file per command, or # COMMAND lines; each line an example, then a tab or a spaced # and what it does). Enter puts the example in the next line to edit; piped, prints them, or the commands without COMMAND. With an option, an installed cheat program runs instead.",
    ),
    (
        "explain",
        "explain COMMAND...",
        "Says what each part of a command line does: options from the man pages and --help installed, pipes, redirections, and why the shell would ask before running it. Alt+W shows the summary of the command under the cursor.",
    ),
    (
        "mark",
        "mark [name]",
        "Marks the current directory (named after it by default), so cd @name goes back to it from anywhere; cd @name/sub goes inside it.",
    ),
    ("marks", "marks", "Lists the marks and their directories."),
    ("unmark", "unmark name...", "Removes marks."),
    (
        "with",
        "with NAME... -- command [args...]",
        "Runs the command with the secrets named in [secrets] of config.toml, read when needed and kept in memory only: the session's variables, env, set and the history never see them.",
    ),
    (
        "sshp",
        "sshp [QUERY]",
        "Lists the ssh hosts, the ones connected to most first: Host lines of ~/.ssh/config and the files its Include lines name, the names in ~/.ssh/known_hosts (hashed ones have none) and the hosts the history connected to. Enter runs ssh HOST, Alt+S runs hzksh ssh HOST. Tab after ssh, scp and rsync offers the same hosts. Piped, prints them.",
    ),
    (
        "tunnel",
        "tunnel [LOCAL:]PORT[@HOST] [--keep] | tunnel list | tunnel close [N]",
        "Opens ssh -N -L LOCAL:localhost:PORT HOST in the background: tunnel 5432@db makes db's port 5432 localhost:5432 here. A taken local port gives way to a free one; without @HOST, the hosts of sshp are offered. ssh needs a key or ssh-agent for the host. tunnel list shows the open ones with their ports and age, tunnel close N closes one and tunnel close all of them. They close with the shell, unless opened with --keep.",
    ),
    (
        "port",
        "port number [--kill] [--udp]",
        "Shows what listens on the port: command, pid and folder, and asks whether to stop it; --kill stops it without asking.",
    ),
    (
        "ptree",
        "ptree [NAME|PID]",
        "Shows the processes as a tree with CPU and memory, read from /proc: all of them without kernel threads, the branch of PID, or the branches of the processes whose name or command line holds NAME. Enter prints the pid, Del stops the process or its whole branch (TERM, then KILL after 3 s) after asking. PID 1, this shell and the processes it runs under are never stopped. Piped, prints the tree.",
    ),
    (
        "whouses",
        "whouses FILE|PORT|FOLDER | whouses --deleted",
        "Says which process holds FILE open, listens on PORT (a number that names no file here, or :N) or keeps FOLDER from being unmounted (an open file, its current folder, its program or a mapped file below it), with pid, name and how, read from /proc/*/fd and /proc/net. Other users' processes need root to be read. --deleted lists the deleted files still held open, biggest first, and the space they keep taking until those processes close them or end; disks and hzksh clean mention it too.",
    ),
    (
        "logs",
        "logs [UNIT] [-p LEVEL] [--since TIME] [-n LINES] [-f] [PATTERN]",
        "Searches the system's logs: journald where systemd runs, else the files of /var/log (the unit's own, or syslog, messages and the others), as on Alpine or WSL without systemd. UNIT is a systemd unit or a program that logs to syslog; a single word that names no unit is the PATTERN, a regular expression that ignores case when it has no capital letter. -p LEVEL keeps that level and the more severe ones (emerg, alert, crit, err, warning, notice, info, debug), --since 10m only what is newer (s, m, h, d), -n the last LINES (200 without --since). Lines are painted as hl -l paints them, with the pattern in the error color; -f follows the logs until Ctrl+C.",
    ),
    (
        "remind",
        "remind delay text...",
        "Reminds you after the delay (10m, 1h, 90s), in the terminal and on the desktop; later list shows the reminders waiting.",
    ),
    (
        "timer",
        "timer delay [text...] | timer list | timer cancel [n...]",
        "Starts a timer of the delay (25m, 1h, 90s) in the background; when it ends it rings the bell and says so at the prompt and on the desktop, with the text (time is up by default). list shows the timers, cancel stops the one that ends first or the numbers given. The timer segment shows the time left on the nearest one.",
    ),
    (
        "pomodoro",
        "pomodoro [focus/break[/long]] | pomodoro stop | pomodoro stats",
        "Focus and break in turn (25m/5m by default) in the background, with a long break after every fourth focus (three breaks long unless given); each change rings the bell and says the new phase at the prompt and on the desktop. Run again, it shows the phase and the time left; stop ends it, stats shows the cycles of today and of this week. The pomodoro segment shows the phase and the time left.",
    ),
    (
        "notifs",
        "notifs [query]",
        "Lists the notices the shell showed, newest first: timer, remind, later, waitfor, pomodoro and the end of a long command, each with when, what made it and its status. Enter runs again the command that made the notice; piped, prints them. The last 200 are kept.",
    ),
    (
        "stopwatch",
        "stopwatch",
        "Counts the time on one line until Enter (or Esc, q); each Space notes a lap with its own time and the total so far.",
    ),
    (
        "later",
        "later delay command... | later list | later cancel n...",
        "Runs the command after the delay (10m, 1h, 90s) as a background job; list shows what is waiting, cancel stops it.",
    ),
    (
        "winpath",
        "winpath [path...]",
        "Under WSL, the Windows form of each path (the current folder when none is given): C:\\... or \\\\wsl.localhost\\....",
    ),
    (
        "linpath",
        "linpath windows-path...",
        "Under WSL, the Linux form of each Windows path: C:\\Users is /mnt/c/Users.",
    ),
    (
        "wtsplit",
        "wtsplit [-H | -V]",
        "Under WSL, splits the Windows Terminal window and opens hzksh in the current folder; -H one above the other, -V side by side.",
    ),
    (
        "wttab",
        "wttab",
        "Under WSL, opens a Windows Terminal tab with hzksh in the current folder.",
    ),
    (
        "winhost",
        "winhost [port...]",
        "Under WSL, prints the address of Windows as seen from Linux ($WINHOST); with ports, says whether something on Windows answers on each.",
    ),
    (
        "out",
        "out [N]",
        "With [terminal] keep_output on, prints what the Nth last command line wrote (1 = the last) as plain text, to pipe it on without running the command again: out | grep error.",
    ),
    (
        "http",
        "http [METHOD] URL [name=text name:=json name==query Header:value]... | http --last",
        "Sends a request with the installed curl: :3000/api is localhost, name=text and name:=json fill a JSON body (which makes it a POST), name==query adds to the query string, Header:value sets a header. At a terminal it shows the status and headers colored and a JSON body indented; piped, only the body. Fails on 4xx and 5xx. http --last sends the last request of this shell again. A line with Authorization, Cookie or a header named like a token or key stays out of the history; headers and body reach curl on its input, out of the process list. With an option it does not know, an installed http program runs instead.",
    ),
    (
        "sql",
        "sql FILE... ['QUERY'] [--json | --csv]",
        "Runs SQL on CSV, TSV, JSON and SQLite files with the SQLite inside hzksh: each CSV or JSON file becomes a table in memory named after it (sales.csv is sales), numbers typed as numbers and empty cells NULL; SQLite files are opened read-only, the first as main and the others by their names. JSON is an array of objects, an object holding one, or one object a line; nested values are JSON text for json_extract. The answer is a table, --json or --csv. Without a query, a prompt with Tab on the tables and columns.",
    ),
    (
        "serve",
        "serve [FOLDER] [--port N] [--local]",
        "Serves FOLDER (the current one by default) over HTTP until Ctrl+C, on port 8000 or the next free one. It prints the local address, the network address and a QR code of it for a phone. A folder answers with its index.html, or a listing. Read-only, and nothing outside the folder; --local answers this machine only.",
    ),
    (
        "qr",
        "qr TEXT",
        "Draws the QR code of TEXT in the terminal.",
    ),
    (
        "each",
        "each [-jN] TEMPLATE [ITEM...]",
        "Runs TEMPLATE once for each item, N at a time (the number of CPUs by default); without items, one per line of stdin. {} is the item, {.} the item without its extension, {/} its name without the folder and {//} its folder; with none of them the item goes at the end. Each run's output is printed whole when it ends, and at the end what failed, with its exit status.",
    ),
    (
        "onchange",
        "onchange [--no-clear] [PATTERN...] -- COMMAND...",
        "Runs COMMAND, then again each time a file it watches changes, until Ctrl+C: every file under the current folder, or those matching the patterns (src/**/*.rs). Files git ignores are not watched. A change while COMMAND runs stops it and starts again.",
    ),
    (
        "t",
        "t [NAME [ARGS...]] | t -l",
        "Runs one of the project's tasks from the folder of the file that defines it: [tasks] of .hzksh.toml, the scripts of package.json, the Makefile's targets, the justfile's recipes, the Taskfile's tasks and the aliases of .cargo/config.toml. Without a name, a list to pick from, with how long each one took last time and whether it failed.",
    ),
    (
        "proj",
        "proj [QUERY] | proj -l | proj --refresh",
        "Lists the git repositories under [projects] roots (~/projects by default), most used first, with their branch, a * when they have changes, and their last commit. Enter goes into one, Alt+E opens it in $VISUAL or $EDITOR. The list comes from a cache refreshed in the background; --refresh walks the folders now and -l prints the list.",
    ),
    (
        "standup",
        "standup [DAYS]",
        "Lists your commits (those of each repository's git user.email) since the last working day, in the repositories of proj and the one you are in, grouped by project. standup 7 looks at the last 7 days. Piped, one commit a line: project, hash, date and subject, separated by tabs.",
    ),
    (
        "imgcat",
        "imgcat FILE... [--width N]",
        "Draws pictures in the terminal (kitty, iTerm2 and WezTerm, or sixel in Windows Terminal, foot and xterm). Where the terminal cannot draw them, or piped, prints one line instead: [image 800×600, PNG, 120 KB]. HZKSH_IMAGES=kitty, iterm, sixel or off picks the way by hand.",
    ),
    (
        "wslenv",
        "wslenv [list | add NAME[/FLAGS]... | rm NAME...]",
        "Under WSL, lists or changes WSLENV, the variables passed between Linux and Windows programs. Flags: p converts a path, l a list of paths, u only to Windows, w only from Windows. Put the line in .hzkshrc to keep it.",
    ),
    (
        "times",
        "times",
        "Prints the user and system time used by the shell and by the commands it ran.",
    ),
];

/// Commands of bundled plugins that `help` explains like a builtin, while the
/// plugin is on.
const PLUGIN_HELP: &[(&str, &str, &str)] = &[(
    "ai",
    "ai QUESTION | ai cmd DESCRIPTION | ai fix",
    "Asks the AI tool already installed (claude, codex, opencode or kiro-cli, or [ai] command) in its non-interactive, read-only mode: hzksh holds no API key. ai QUESTION answers in the terminal; ai cmd DESCRIPTION, or Alt+I on words typed in the line, puts the command in the next line, which only runs with Enter; ai fix explains the last command that failed and puts a correction there, sending what it wrote when [terminal] keep_output is on. Sent: the folder, the system, the last command and its status, never environment variables, and what looks like a secret is masked.",
)];

/// The first sentence of a description, without its full stop (`。` too).
fn first_sentence(description: &str) -> &str {
    let end = [". ", "。"]
        .iter()
        .filter_map(|stop| description.find(stop))
        .min()
        .unwrap_or(description.len());
    description[..end].trim_end_matches(['.', '。'])
}

/// Names that are the same builtin as another entry.
pub(crate) fn canonical(name: &str) -> &str {
    match name {
        "[" => "test",
        "." => "source",
        "readarray" => "mapfile",
        "typeset" => "declare",
        other => other,
    }
}

/// A usage line in color: the name stands out, the rest is quieter in the
/// list and painted as options in `help NAME`. Padding stays with the caller,
/// outside the escapes.
fn usage_line(usage: &str, colors: &Colors, list: bool) -> String {
    if !colors.enabled() {
        return usage.to_owned();
    }
    let role = if list { Role::Muted } else { Role::Option };
    match usage.split_once(' ') {
        Some((name, rest)) => format!(
            "{} {}",
            colors.strong(Some(Role::Command), name),
            colors.paint(role, rest)
        ),
        None => colors.strong(Some(Role::Command), usage),
    }
}

/// `help [name...]`: the usage of builtins, or every builtin listed.
/// A name that is not a builtin opens its manual page.
pub fn help(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // A script loads plugins only when something needs them.
    let asks = |name: &String| PLUGIN_HELP.iter().any(|(n, _, _)| n == name);
    if args.len() == 1 || args[1..].iter().any(asks) {
        crate::startup::load_deferred_plugins(shell);
    }
    let plugins = Arc::clone(&shell.plugins);
    let entries = HELP.iter().chain(
        PLUGIN_HELP
            .iter()
            .filter(|(name, _, _)| plugins.registry.commands.contains_key(*name)),
    );
    let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    if args.len() == 1 {
        let width = entries
            .clone()
            .map(|(_, usage, _)| usage.len())
            .max()
            .unwrap_or(0)
            .min(44);
        for (_, usage, description) in entries {
            let description = crate::i18n::tr(description);
            let pad = width.saturating_sub(usage.chars().count());
            writeln!(
                io.stdout,
                "{}{:pad$}  {}",
                usage_line(usage, &colors, true),
                "",
                first_sentence(&description)
            )
            .map_err(io_error)?;
        }
        return Ok(0);
    }
    let mut status = 0;
    for name in &args[1..] {
        let Some((_, usage, description)) = entries.clone().find(|(n, _, _)| *n == canonical(name))
        else {
            let line = format!("man {}", super::quote(name));
            let aliases = &shell.aliases;
            let program = crate::parse::parse(&line, &|n: &str| aliases.get(n).cloned())?;
            io.stdout.flush().map_err(io_error)?;
            status = crate::exec::run_program(shell, &program, &io.streams);
            continue;
        };
        let description = crate::i18n::tr(description);
        let usage = usage_line(usage, &colors, false);
        writeln!(io.stdout, "{usage}\n    {description}").map_err(io_error)?;
    }
    Ok(status)
}

/// `caller [n]`: where the running function (or the n-th one out) was
/// called from: `line file`, or `line function file` with `n`. Status 1
/// outside functions.
pub fn caller(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let depth = match args.get(1) {
        Some(text) => Some(text.parse::<usize>().map_err(|_| {
            ShellError::new("BUILTIN_USAGE", format!("caller: {text}: invalid number"))
        })?),
        None => None,
    };
    let frames = shell.calls.len();
    let Some(frame) = frames.checked_sub(depth.unwrap_or(0).saturating_add(1)) else {
        return Ok(1);
    };
    let line = shell.calls[frame].1;
    let file = shell.arg0.clone();
    let Some(_) = depth else {
        writeln!(io.stdout, "{line} {file}").map_err(io_error)?;
        return Ok(0);
    };
    let outer = match frame.checked_sub(1) {
        Some(index) => shell.calls[index].0.clone(),
        None => "main".to_owned(),
    };
    writeln!(io.stdout, "{line} {outer} {file}").map_err(io_error)?;
    Ok(0)
}

fn minutes(time: nix::sys::time::TimeVal) -> String {
    let total = time.tv_sec() as f64 + time.tv_usec() as f64 / 1_000_000.0;
    let whole = (total / 60.0).floor();
    format!("{}m{:.3}s", whole as i64, total - whole * 60.0)
}

/// `times`: user and system time of the shell, then of its children.
pub fn times(_: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    use nix::sys::resource::{UsageWho, getrusage};
    for who in [UsageWho::RUSAGE_SELF, UsageWho::RUSAGE_CHILDREN] {
        let usage = getrusage(who).map_err(|errno| ShellError::new("BUILTIN_IO", errno.desc()))?;
        writeln!(
            io.stdout,
            "{} {}",
            minutes(usage.user_time()),
            minutes(usage.system_time())
        )
        .map_err(io_error)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_description_can_be_translated() {
        let english: toml::Table = include_str!("../../assets/i18n/en.toml").parse().unwrap();
        let whole: Vec<&str> = english["whole"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(toml::Value::as_str)
            .collect();
        for (name, _, description) in HELP.iter().chain(PLUGIN_HELP) {
            assert!(
                whole.contains(description),
                "{name}: add its description to en.toml `whole`"
            );
        }
        assert_eq!(first_sentence("Prints. More."), "Prints");
        assert_eq!(first_sentence("表示する。-P は"), "表示する");
    }

    #[test]
    fn help_usage_takes_the_theme_colors() {
        let usage = "cd [-L|-P] [dir | -]";
        assert_eq!(usage_line(usage, &Colors::default(), true), usage);
        let colors = Colors::fallback();
        let name = colors.strong(Some(Role::Command), "cd");
        let rest = "[-L|-P] [dir | -]";
        for (list, role) in [(true, Role::Muted), (false, Role::Option)] {
            let line = usage_line(usage, &colors, list);
            assert_eq!(line, format!("{name} {}", colors.paint(role, rest)));
            // Without the escapes the text is the same, so columns line up.
            assert_eq!(crate::prompt::strip_sgr(&line), usage);
        }
        let alone = usage_line("times", &colors, true);
        assert_eq!(alone, colors.strong(Some(Role::Command), "times"));
    }

    #[test]
    fn every_builtin_has_help() {
        let mut shell = Shell::new(crate::shell::Vars::default(), std::path::PathBuf::from("/"));
        crate::builtins::install(&mut shell);
        for name in shell.builtins.keys() {
            assert!(
                HELP.iter().any(|(n, _, _)| *n == canonical(name)),
                "no help for {name}"
            );
        }
        for (name, _, _) in HELP {
            assert!(shell.builtins.contains_key(name), "help for unknown {name}");
        }
    }
}

use std::{
    env,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const FLINT: &str = env!("CARGO_BIN_EXE_flint");
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn script(shell: &str) -> String {
    let output = Command::new(FLINT)
        .args(["completions", shell])
        .output()
        .expect("CLI process");
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).expect("UTF-8 script");
    assert!(text.is_ascii() && text.ends_with('\n'));
    assert!(!text.contains("@rules@") && !text.contains("@emit@"));
    text
}

#[test]
fn all_shells_cover_the_same_commands_and_values() -> Result {
    let help = Command::new(FLINT).arg("--help").output()?;
    let help = String::from_utf8(help.stdout)?;
    for (shell, registration) in [
        ("bash", "complete -o default -F _flint flint"),
        ("zsh", "compdef _flint flint"),
        ("fish", "complete -c flint"),
        (
            "powershell",
            "Register-ArgumentCompleter -Native -CommandName flint",
        ),
    ] {
        let text = script(shell);
        assert!(text.contains(registration));
        let directories = match shell {
            "bash" => "compopt +o default -o dirnames",
            "zsh" => "_files -/",
            "fish" => "__fish_complete_directories",
            _ => "ProviderContainer",
        };
        assert!(
            text.contains(directories),
            "{shell} lacks directory completion"
        );
        let root = text
            .rsplit_once("'root'")
            .expect("root rule")
            .1
            .split_once("'daemon'")
            .expect("end of root rule")
            .0;
        for command in help
            .lines()
            .filter_map(|line| line.strip_prefix("  flint "))
            .filter_map(|line| line.split_whitespace().next())
        {
            assert!(
                root.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .any(|word| word == command),
                "{shell} lacks {command}"
            );
        }
        // Check exact tokens, so e.g. --cli cannot be supplied by a longer flag.
        let words = |c: char| !c.is_ascii_alphanumeric() && c != '-';
        let vocabulary = text.split(words).collect::<std::collections::HashSet<_>>();
        for flag in help
            .split(words)
            .filter(|s| s.starts_with("--") && s.len() > 2)
        {
            assert!(vocabulary.contains(flag), "{shell} lacks {flag}");
        }
        for fragment in [
            "list search tag show fork export --archived --before",
            "list create preflight merge prune",
            "sessions fork",
            "--turn --title --json",
            "worktrees create",
            "--workspace --base --title --json",
            "worktrees merge",
            "--workspace --strategy --apply --json",
            "worktrees merge --strategy",
            "merge squash",
            "worktrees list",
            "worktrees preflight",
            "worktrees prune",
            "--workspace --apply --json",
            "memory list",
            "list add pin unpin enable disable remove",
            "memory add",
            "--content --pinned --disabled --workspace --json",
            "memory pin",
            "memory unpin",
            "memory enable",
            "memory disable",
            "memory remove",
            "list enable disable reset init",
            "plugins list",
            "plugins enable",
            "plugins disable",
            "plugins reset",
            "plugins init --scope",
            "--scope --workspace --force",
            "workspace global",
            "branches remotes summary switch commit merge discard push",
            "list register remove",
            "set reset",
            "--workspace --read-only --arg --approve --deny",
            "sessions list",
            "sessions search",
            "sessions tag",
            "--tag --workspace --archived --limit --json",
            "--add --remove --clear --json",
            "sessions show",
            "sessions export --format",
            "--workspace --limit --archived --json",
            "--json --strict",
            "check gc",
            "storage check",
            "storage gc",
            "--apply --grace-minutes --json",
            "--include-tools --include-thinking",
            "ask plan sandbox-auto full-auto",
            "bash zsh fish powershell",
        ] {
            assert!(text.contains(fragment), "{shell} lacks {fragment}");
        }
        if shell == "fish" {
            let opened = text
                .lines()
                .filter(|line| {
                    matches!(
                        line.split_whitespace().next(),
                        Some("function" | "for" | "switch" | "if")
                    )
                })
                .count();
            assert_eq!(
                opened,
                text.lines().filter(|line| line.trim() == "end").count()
            );
        } else {
            // Shell case arms use an unmatched closing parenthesis.
            if shell == "powershell" {
                assert_eq!(text.matches('(').count(), text.matches(')').count());
            } else {
                let count = |token| {
                    text.lines()
                        .filter(|line| line.split_whitespace().next() == Some(token))
                        .count()
                };
                assert_eq!(count("case"), count("esac"));
                assert_eq!(count("if"), count("fi"));
                assert_eq!(count("for"), count("done"));
            }
            for (open, close) in [('{', '}'), ('[', ']')] {
                assert_eq!(
                    text.matches(open).count(),
                    text.matches(close).count(),
                    "{shell}"
                );
            }
        }
    }
    Ok(())
}

fn executable(name: &str) -> Option<PathBuf> {
    let search = env::var_os("PATH")?;
    let path = env::split_paths(&search)
        .map(|dir| dir.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())?;
    // On Windows bash.exe in the system directory is a WSL launcher.
    // Use the native Git Bash interpreter instead, without starting WSL.
    #[cfg(windows)]
    if name == "bash" && path.parent()?.file_name()?.eq_ignore_ascii_case("System32") {
        let git_bash = executable("git")?.parent()?.parent()?.join("bin/bash.exe");
        return git_bash.is_file().then_some(git_bash);
    }
    Some(path)
}

fn run(program: &Path, args: &[&str], input: &str) -> Result {
    let paths = env::var_os("PATH").ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let bin = Path::new(FLINT).parent().expect("binary directory");
    let mut child = Command::new(program)
        .args(args)
        .env(
            "PATH",
            env::join_paths(std::iter::once(bin.to_owned()).chain(env::split_paths(&paths)))?,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())?;
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{:?} {} {}",
        program.file_name(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn installed_shells_parse_their_scripts() -> Result {
    for (name, args) in [
        ("bash", &["--noprofile", "--norc", "-n"][..]),
        ("zsh", &["-f", "-n"]),
        ("fish", &["--no-config", "--no-execute"]),
    ] {
        if let Some(program) = executable(name) {
            run(&program, args, &script(name))?;
        }
    }
    Ok(())
}

#[test]
fn zsh_offers_contextual_choices_when_installed() -> Result {
    let Some(program) = executable("zsh") else {
        return Ok(());
    };
    let mut body = String::from("compdef() { :; }\ncompadd() { results+=(\"$2\"); }\n");
    body.push_str(&script("zsh"));
    body.push_str(
        r#"
check() {
    local expected=$1
    shift
    local -a words results
    words=(flint "$@" '')
    local CURRENT=${#words}
    _flint
    [[ "${(j: :)results}" == "$expected" ]] || exit 1
}
check '--strict' doctor --json
check 'check gc' storage
check '--json' storage check
check '--apply --grace-minutes --json' storage gc
check '' storage gc --grace-minutes
check '--apply' storage gc --grace-minutes 30 --json
check 'list create preflight merge prune' worktrees
check '--workspace --json' worktrees list
check '--turn --title --json' sessions fork chat-1
check '--turn --json' sessions fork chat-1 --title 'use --turn here'
check '--base --title --json' worktrees create --workspace .
check '--workspace --strategy --apply --json' worktrees merge 1:chat-2:t
check 'merge squash' worktrees merge 1:chat-2:t --strategy
check '--workspace --json' worktrees merge 1:chat-2:t --strategy squash --apply
check '--json' worktrees preflight 1:chat-2:t
check '--apply --json' worktrees prune --workspace 3
check 'list add pin unpin enable disable remove' memory
check '--workspace' memory list --json
check '--content --pinned --disabled --workspace --json' memory add title
check '' memory add title --content
check '--disabled --workspace --json' memory add title --content body --pinned
check '--pinned --disabled --workspace --json' memory add title --content 'use --pinned here'
check '--json' memory unpin 2 --workspace 1
check 'list enable disable reset init' plugins
check '--workspace --json' plugins list
check '--json' plugins disable sample --workspace .
check '--scope --workspace --force' plugins init sample
check 'workspace global' plugins init sample --scope
check '--tag --workspace --limit --archived' sessions list --json
check '--workspace --archived --limit --json' sessions search query --tag sprint
check '--tag --workspace --archived --limit --json' sessions search 'use --tag here'
check '--add --remove --json' sessions tag chat-1 --add 'use --clear here'
check '--add --remove --json' sessions tag chat-1 --remove old
check '--json' sessions tag chat-1 --clear
check '--json' sessions show chat-1
check 'md txt markdown json' sessions export chat-1 --format
check '--detach --text' send chat-1 --cli
check '--workspace --read-only --arg --approve --deny' mcp register tool /bin/tool --arg --mode
"#,
    );
    run(&program, &["-f"], &body)
}

#[test]
fn fish_offers_contextual_choices_when_installed() -> Result {
    let Some(program) = executable("fish") else {
        return Ok(());
    };
    let mut body = script("fish");
    body.push_str(
        r#"
function check
    set -l actual (complete -C "$argv[1]" | string split -f 1 \t)
    contains -- "$argv[2]" $actual; or exit 1
    contains -- "$argv[3]" $actual; and exit 1
    return 0
end
check 'flint doctor --json --' --strict --json
check 'flint storage g' gc check
check 'flint storage check --' --json --apply
check 'flint storage gc --' --grace-minutes --strict
check 'flint storage gc --grace-minutes 30 --' --apply --grace-minutes
check 'flint sessions fork chat-1 --' --turn --apply
check 'flint worktrees create --' --base --apply
check 'flint worktrees merge 1:chat-2:t --' --strategy --title
check 'flint worktrees merge 1:chat-2:t --strategy s' squash merge
check 'flint worktrees merge 1:chat-2:t --strategy squash --' --apply --strategy
check 'flint worktrees pr' preflight list
check 'flint worktrees list --' --workspace --apply
check 'flint worktrees preflight 1:chat-2:t --' --json --workspace
check 'flint worktrees prune --json --' --apply --json
check 'flint memory ' list prune
check 'flint memory list --' --workspace --apply
check 'flint memory a' add list
check 'flint memory add title --' --content --apply
check 'flint memory add title --content body --' --pinned --content
check 'flint memory add title --content "use --pinned here" --' --pinned --content
check 'flint memory disable 2 --' --json --disabled
check 'flint plugins ' init prune
check 'flint plugins list --' --json --force
check 'flint plugins enable sample --json --' --workspace --json
check 'flint plugins init sample --scope g' global workspace
check 'flint plugins init sample --' --force --json
check 'flint sessions list --' --tag --add
check 'flint sessions search query --' --tag --text
check 'flint sessions search "use --tag here" --' --tag --text
check 'flint sessions tag chat-1 --add "use --clear here" --' --remove --clear
check 'flint sessions tag chat-1 --add sprint --' --add --clear
check 'flint sessions tag chat-1 --clear --' --json --remove
check 'flint sessions show chat-1 --' --json --limit
check 'flint sessions export chat-1 --format m' md txt
check 'flint send chat-1 --cli --' --text --planner
check 'flint mcp register tool /bin/tool --arg --mode --' --arg --mode
"#,
    );
    run(&program, &["--no-config"], &body)
}

#[test]
fn bash_completes_subcommands_values_and_mutually_exclusive_flags() -> Result {
    let Some(program) = executable("bash") else {
        return Ok(());
    };
    let mut body = script("bash");
    body.push_str(
        r#"
check() {
    local expected=$1
    shift
    COMP_WORDS=(flint "$@")
    COMP_CWORD=$#
    _flint
    [[ "${COMPREPLY[*]}" == "$expected" ]] || exit 1
}
check 'list search tag show fork export --archived --before' sessions ''
check 'list create preflight merge prune' worktrees ''
check '--workspace --json' worktrees list ''
check '--turn --title --json' sessions fork chat-1 ''
check '--turn --json' sessions fork chat-1 --title 'use --turn here' ''
check '--base --title --json' worktrees create --workspace . ''
check '--workspace --strategy --apply --json' worktrees merge 1:chat-2:t ''
check 'merge squash' worktrees merge 1:chat-2:t --strategy ''
check '--workspace --json' worktrees merge 1:chat-2:t --strategy squash --apply ''
check '--json' worktrees preflight 1:chat-2:t ''
check '--workspace --json' worktrees prune --apply ''
check 'list add pin unpin enable disable remove' memory ''
check '--json' memory list --workspace 1 ''
check '' memory add ''
check '--content --pinned --disabled --workspace --json' memory add title ''
check '' memory add title --content ''
check '--pinned --workspace --json' memory add title --disabled --content body ''
check '--pinned --disabled --workspace --json' memory add title --content 'use --pinned here' ''
check '' memory remove ''
check '--workspace' memory pin 2 --json ''
check '--workspace --json' memory enable 2 ''
check 'list enable disable reset init' plugins ''
check '--workspace --json' plugins list ''
check '' plugins enable ''
check '--json' plugins disable sample --workspace . ''
check '--workspace' plugins reset sample --json ''
check '--scope --workspace --force' plugins init sample ''
check 'workspace global' plugins init sample --force --scope ''
check '--workspace' plugins init sample --scope global --force ''
compopt() { opts="$*"; }
check '' plugins init sample --workspace ''
[[ "$opts" == '+o default -o dirnames' ]] || exit 1
check '--json --strict' doctor ''
check '--strict' doctor --json ''
check 'check gc' storage ''
check '--json' storage check ''
check '--apply --grace-minutes --json' storage gc ''
check '' storage gc --grace-minutes ''
check '--json' storage gc --grace-minutes 30 --apply ''
check '--json' doctor --strict ''
check '' doctor --strict --json ''
check 'stop' daemon s
check '--force' daemon stop ''
check '--arg' mcp register tool /bin/tool --arg --mode --ar
check '--approve --deny' git commit chat-1 t --message 'test message' ''
check '--follow' events chat-1 --after 1 ''
check '' usage chat-1 ''
check '--limit' sessions list --l
check '--json' sessions show chat-1 --j
check 'md markdown' sessions export chat-1 --format m
check 'markdown' export chat-1 --format m
check '--tag --workspace --limit --archived' sessions list --json ''
check '' sessions search ''
check '--tag --workspace --archived --limit --json' sessions search query ''
check '--tag --workspace --archived --limit --json' sessions search 'use --tag here' ''
check '--add --remove --json' sessions tag chat-1 --add 'use --clear here' ''
check '' sessions search query --tag ''
check '--add --remove --json' sessions tag chat-1 --add one two ''
check '--json' sessions tag chat-1 --clear ''
check '' sessions tag chat-1 --remove ''
check '--detach --text' send chat-1 --cli ''
check 'ask plan sandbox-auto full-auto' send chat-1 --mode ''
check '--approve --deny' git discard chat-1 t --confirm ''
check 'powershell' completions p
check '' sessions list --limit ''
"#,
    );
    run(&program, &["--noprofile", "--norc"], &body)
}

#[test]
fn powershell_registers_native_completions_for_partial_tokens() -> Result {
    let Some(program) = executable("pwsh").or_else(|| executable("powershell")) else {
        return Ok(());
    };
    let driver = r#"
$ErrorActionPreference = 'Stop'
. ([ScriptBlock]::Create([Console]::In.ReadToEnd()))
$line = 'flint plugins list --workspace ./'
$paths = (TabExpansion2 $line $line.Length).CompletionMatches
if (!$paths.Count -or ($paths | Where-Object { $_.ResultType -ne 'ProviderContainer' })) {
    throw 'expected workspace directories only'
}
foreach ($sample in @(
    @('flint sessions list --w', '--workspace'),
    @('flint sessions list --t', '--tag'),
    @('flint sessions search query --tag sprint --', '--workspace --archived --limit --json'),
    @('flint sessions search "use --tag here" --', '--tag --workspace --archived --limit --json'),
    @('flint sessions tag chat-1 --add "use --clear here" --', '--add --remove --json'),
    @('flint sessions tag chat-1 --remove sprint --', '--add --remove --json'),
    @('flint sessions tag chat-1 --clear --', '--json'),
    @('flint sessions fork chat-1 --', '--turn --title --json'),
    @('flint worktrees create --workspace . --', '--base --title --json'),
    @('flint worktrees merge 1:chat-2:t --', '--workspace --strategy --apply --json'),
    @('flint worktrees merge 1:chat-2:t --strategy s', 'squash'),
    @('flint worktrees merge 1:chat-2:t --strategy merge --', '--workspace --apply --json'),
    @('flint worktrees pr', 'preflight prune'),
    @('flint worktrees prune --workspace 1 --', '--apply --json'),
    @('flint worktrees list --j', '--json'),
    @('flint worktrees preflight 1:chat-2:t --j', '--json'),
    @('flint memory list --json --', '--workspace'),
    @('flint memory un', 'unpin'),
    @('flint memory add title --', '--content --pinned --disabled --workspace --json'),
    @('flint memory add title --content "body text" --disabled --', '--pinned --workspace --json'),
    @('flint memory add title --content "use --pinned here" --', '--pinned --disabled --workspace --json'),
    @('flint memory remove 2 --json --', '--workspace'),
    @('flint plugins d', 'disable'),
    @('flint plugins list --', '--workspace --json'),
    @('flint plugins reset sample --workspace . --', '--json'),
    @('flint plugins init sample --scope g', 'global'),
    @('flint plugins init sample --scope workspace --', '--workspace --force'),
    @('flint doctor --js', '--json'),
    @('flint doctor --json --', '--strict'),
    @('flint doctor --strict --', '--json'),
    @('flint storage g', 'gc'),
    @('flint storage check --', '--json'),
    @('flint storage gc --', '--apply --grace-minutes --json'),
    @('flint storage gc --grace-minutes 30 --', '--apply --json'),
    @('flint mcp register tool /bin/tool --arg --mode --ar', '--arg'),
    @('flint git commit chat-1 t --message "test message" --', '--approve --deny'),
    @('flint daemon stop --f', '--force'),
    @('flint sessions show chat-1 --j', '--json'),
    @('flint sessions export chat-1 --format m', 'md markdown'),
    @('flint send chat-1 --cli --', '--detach --text'),
    @('flint completions po', 'powershell')
)) {
    $line = $sample[0]
    $actual = (TabExpansion2 $line $line.Length).CompletionMatches.CompletionText -join ' '
    if ($actual -ne $sample[1]) { throw "unexpected completion for $line ($actual)" }
}
"#;
    run(
        &program,
        &["-NoProfile", "-NonInteractive", "-Command", driver],
        &script("powershell"),
    )
}

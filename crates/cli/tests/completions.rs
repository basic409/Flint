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
        for fragment in [
            "sessions list",
            "sessions show",
            "sessions export --format",
            "--workspace --limit --archived --json",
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
check 'list show export --archived --before' sessions ''
check '--limit' sessions list --l
check '--json' sessions show chat-1 --j
check 'md markdown' sessions export chat-1 --format m
check 'markdown' export chat-1 --format m
check '--workspace --limit --archived' sessions list --json ''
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
foreach ($sample in @(
    @('flint sessions list --w', '--workspace'),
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

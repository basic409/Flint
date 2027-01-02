//! Self-contained shell completions. Only static CLI vocabulary is emitted.
use std::io::{self, Write};

// Completed words after "flint" required before offering each set of choices.
// The group names and flags are literals, never paths or local catalog entries.
const RULES: &[(&str, usize, &str)] = &[
    (
        "root",
        0,
        "status server-info daemon-stop daemon workspaces add-workspace worktrees memory plugins sessions search rename archive pin delete remove-workspace export new history changes undo approve check-worktree git prompts shortcuts mcp terminal usage stats doctor storage events send cancel completions --help -h --version",
    ),
    ("daemon", 1, "stop"),
    ("daemon stop", 2, "--force"),
    ("daemon-stop", 1, "--force"),
    ("worktrees", 1, "list create preflight merge prune"),
    ("worktrees list", 2, "--workspace --json"),
    ("worktrees create", 2, "--workspace --base --title --json"),
    (
        "worktrees merge",
        3,
        "--workspace --strategy --apply --json",
    ),
    ("worktrees merge --strategy", 4, "merge squash"),
    ("worktrees preflight", 3, "--json"),
    ("worktrees prune", 2, "--workspace --apply --json"),
    ("memory", 1, "list add pin unpin enable disable remove"),
    ("memory list", 2, "--workspace --json"),
    (
        "memory add",
        3,
        "--content --pinned --disabled --workspace --json",
    ),
    ("memory pin", 3, "--workspace --json"),
    ("memory unpin", 3, "--workspace --json"),
    ("memory enable", 3, "--workspace --json"),
    ("memory disable", 3, "--workspace --json"),
    ("memory remove", 3, "--workspace --json"),
    ("plugins", 1, "list enable disable reset init"),
    ("plugins list", 2, "--workspace --json"),
    ("plugins enable", 3, "--workspace --json"),
    ("plugins disable", 3, "--workspace --json"),
    ("plugins reset", 3, "--workspace --json"),
    ("plugins init", 3, "--scope --workspace --force"),
    ("plugins init --scope", 4, "workspace global"),
    (
        "sessions",
        1,
        "list search tag show fork export --archived --before",
    ),
    ("sessions --archived", 2, "--before"),
    (
        "sessions list",
        2,
        "--tag --workspace --limit --archived --json",
    ),
    (
        "sessions search",
        3,
        "--tag --workspace --archived --limit --json",
    ),
    ("sessions tag", 3, "--add --remove --clear --json"),
    ("sessions fork", 3, "--turn --title --json"),
    ("sessions show", 3, "--json"),
    (
        "sessions export",
        3,
        "--format --output --force --include-tools --include-thinking",
    ),
    ("export", 2, "--format --output"),
    ("search", 2, "--workspace --limit --text"),
    ("archive", 2, "--undo"),
    ("pin", 2, "--undo"),
    ("delete", 2, "--confirm"),
    ("remove-workspace", 2, "--confirm"),
    ("history", 2, "--before"),
    ("changes", 2, "--before"),
    ("undo", 3, "--confirm"),
    ("approve", 4, "--allow-once --deny"),
    (
        "git",
        1,
        "branches remotes summary switch commit merge discard push",
    ),
    ("git switch", 4, "--create --approve --deny"),
    ("git commit", 4, "--message"),
    ("git commit reviewed", 6, "--approve --deny"),
    ("git merge", 5, "--approve --deny"),
    ("git discard", 4, "--confirm"),
    ("git discard reviewed", 5, "--approve --deny"),
    ("git push", 6, "--approve --deny"),
    ("prompts", 1, "--workspace"),
    ("shortcuts", 1, "set reset"),
    ("mcp", 1, "list register remove"),
    (
        "mcp register",
        4,
        "--workspace --read-only --arg --approve --deny",
    ),
    ("mcp remove", 3, "--confirm"),
    ("terminal", 3, "--follow"),
    ("usage", 1, "--days --json"),
    ("stats", 1, "--days --json"),
    ("doctor", 1, "--json --strict"),
    ("storage", 1, "check gc"),
    ("storage check", 2, "--json"),
    ("storage gc", 2, "--apply --grace-minutes --json"),
    ("events", 2, "--after --follow"),
    (
        "send",
        2,
        "--planner --cli --mode --full-auto --detach --text",
    ),
    ("completions", 1, "bash zsh fish powershell"),
    ("sessions export --format", 4, "md txt markdown json"),
    ("export --format", 3, "markdown json"),
    ("send --mode", 3, "ask plan sandbox-auto full-auto"),
];

pub(super) fn generate(shell: &str, out: &mut dyn Write) -> Option<io::Result<()>> {
    let template = match shell {
        "bash" | "zsh" => {
            let (head, emit, end) = if shell == "bash" {
                (
                    BASH,
                    r#"[[ $word == "$cur"* ]] && COMPREPLY+=("$word")"#,
                    "complete -o default -F _flint flint",
                )
            } else {
                (
                    ZSH,
                    r#"compadd -- "$word""#,
                    r#"if [[ $funcstack[1] == _flint ]]; then
    _flint "$@"
else
    compdef _flint flint
fi"#,
                )
            };
            format!("{head}{}\n{end}\n", SHARED.replace("@emit@", emit))
        }
        "fish" => FISH.to_owned(),
        "powershell" => POWERSHELL.to_owned(),
        _ => return None,
    };
    let mut cases = String::new();
    for &(key, min, words) in RULES {
        cases.push_str(&match shell {
            "fish" => format!(
                "        case '{key}'\n            test $n -ge {min}; and set choices {words}\n"
            ),
            "powershell" => format!(
                "        '{key}' {{ if ($n -ge {min}) {{ $choices = '{words}'.Split(' ') }} }}\n"
            ),
            _ => format!("        '{key}') (( n >= {min} )) && choices=({words}) ;;\n"),
        });
    }
    Some(out.write_all(template.replace("@rules@", cases.trim_end()).as_bytes()))
}

const BASH: &str = r#"_flint() {
    local n=$((COMP_CWORD - 1)) cur="${COMP_WORDS[COMP_CWORD]}"
    local first="${COMP_WORDS[1]-}" second="${COMP_WORDS[2]-}"
    local prev="${COMP_WORDS[COMP_CWORD-1]}"
    local -a prior=("${COMP_WORDS[@]:0:COMP_CWORD}")
    if (( n >= 6 )) && [[ $first == mcp && ${COMP_WORDS[COMP_CWORD-2]} == --arg ]]; then
        prev=
    fi
    COMPREPLY=()
    if [[ ( $first == plugins || $first == worktrees || $first == memory ) && $prev == --workspace ]]; then
        compopt +o default -o dirnames 2>/dev/null
        return 0
    fi
"#;

const ZSH: &str = r#"#compdef flint
_flint() {
    emulate -L zsh
    local n=$((CURRENT - 2)) first="${words[2]-}" second="${words[3]-}"
    local prev="${words[CURRENT-1]}"
    local -a prior=("${(@)words[1,CURRENT-1]}")
    if (( n >= 6 )) && [[ $first == mcp && $words[CURRENT-2] == --arg ]]; then
        prev=
    fi
    if [[ ( $first == plugins || $first == worktrees || $first == memory ) && $prev == --workspace ]]; then
        _files -/
        return
    fi
    if [[ $prev == --output || $first == add-workspace ]]; then
        _files
        return
    fi
    if [[ $prev == --workspace && $first == sessions && $second == search ]]; then
        _files -/
        return
    fi
"#;

const SHARED: &str = r#"    local key="$first" word used=" "
    local -a choices
    # Quoted text may mention a flag without setting it.
    for word in "${prior[@]}"; do
        [[ $word == --* && $word != *' '* ]] && used+="$word "
    done
    if (( n == 0 )); then
        key=root
    elif (( n >= 2 )); then
        case "$first" in
            sessions|git|mcp|shortcuts|daemon|worktrees|memory|plugins|storage) key="$first $second" ;;
            usage) [[ $second == --* ]] || return 0 ;;
            completions) return 0 ;;
        esac
    fi
    case "$prev" in
        --mode|--format|--scope|--strategy) key="$key $prev" ;;
        --base|--turn|--title|--content|--message|--arg|--days|--grace-minutes|--before|--after|--limit|--tag|--add|--remove|--workspace|--output|--approve|--deny|--allow-once|--follow) return 0 ;;
    esac
    if [[ $key == 'git commit' && $used == *' --message '* ]] ||
       [[ $key == 'git discard' && $used == *' --confirm '* ]]; then
        key="$key reviewed"
    fi
    case "$key" in
@rules@
    esac
    for word in "${choices[@]}"; do
        [[ $word == --* && $word != --arg && $word != --add && $word != --remove && $used == *" $word "* ]] && continue
        case "$word" in
            --add|--remove) [[ $used == *' --clear '* ]] && continue ;;
            --clear) [[ $used == *' --add '* || $used == *' --remove '* ]] && continue ;;
            --cli) [[ $used == *' --planner '* || $used == *' --mode '* || $used == *' --full-auto '* ]] && continue ;;
            --planner) [[ $used == *' --cli '* ]] && continue ;;
            --mode|--full-auto) [[ $used == *' --cli '* || $used == *' --mode '* || $used == *' --full-auto '* ]] && continue ;;
        esac
        @emit@
    done
    return 0
}"#;

const FISH: &str = r#"function __flint_candidates
    set -l words (commandline -opc)
    set -e words[1]
    set -l n (count $words)
    set -l key root
    if test $n -gt 0
        set key $words[1]
    end
    if test $n -ge 2
        switch $key
            case sessions git mcp shortcuts daemon worktrees memory plugins storage
                set key "$key $words[2]"
            case usage
                string match -q -- '--*' $words[2]; or return
            case completions
                return
        end
    end
    if test $n -gt 0
        set -l prev $words[-1]
        if test "$key" = 'mcp register'; and test $n -ge 6; and test "$words[-2]" = --arg
            set prev ''
        end
        switch "$prev"
            case --mode --format --scope --strategy
                set key "$key $words[-1]"
            case --workspace
                if test "$key" = 'sessions search'; or test "$words[1]" = worktrees
                    __fish_complete_directories (commandline -ct)
                end
                return
            case --base --turn --title --content --message --arg --days --grace-minutes --before --after --limit --tag --add --remove --output --approve --deny --allow-once --follow
                return
        end
    end
    if test "$key" = 'git commit'; and contains -- --message $words
        set key "$key reviewed"
    else if test "$key" = 'git discard'; and contains -- --confirm $words
        set key "$key reviewed"
    end
    set -l choices
    switch "$key"
@rules@
    end
    for word in $choices
        if string match -q -- '--*' $word; and not contains -- $word --arg --add --remove; and contains -- $word $words
            continue
        end
        switch $word
            case --add --remove
                contains -- --clear $words; and continue
            case --clear
                contains -- --add $words; and continue
                contains -- --remove $words; and continue
            case --cli
                contains -- --planner $words; and continue
                contains -- --mode $words; and continue
                contains -- --full-auto $words; and continue
            case --planner
                contains -- --cli $words; and continue
            case --mode --full-auto
                contains -- --cli $words; and continue
                contains -- --mode $words; and continue
                contains -- --full-auto $words; and continue
        end
        printf '%s\n' "$word"
    end
end
complete -c flint -f -a '(__flint_candidates)'
complete -c flint -f -n '__fish_seen_subcommand_from plugins memory; and string match -q -- --workspace (commandline -opc)[-1]' -a '(__fish_complete_directories)'
complete -c flint -F -n 'string match -q -- --output (commandline -opc)[-1]; or __fish_seen_subcommand_from add-workspace'
"#;

const POWERSHELL: &str = r#"Register-ArgumentCompleter -Native -CommandName flint -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $words = @($commandAst.CommandElements | Select-Object -Skip 1 |
        Where-Object { $_.Extent.EndOffset -lt $cursorPosition } |
        ForEach-Object { $_.Extent.Text })
    $n = $words.Count
    $key = 'root'
    if ($n -gt 0) { $key = $words[0] }
    if ($n -ge 2) {
        if ($key -in 'sessions','git','mcp','shortcuts','daemon','worktrees','memory','plugins','storage') { $key += ' ' + $words[1] }
        elseif ($key -eq 'completions' -or ($key -eq 'usage' -and $words[1] -notlike '--*')) { return }
    }
    if ($n -gt 0 -and -not ($key -eq 'mcp register' -and $n -ge 6 -and $words[-2] -eq '--arg')) {
        $prev = $words[-1]
        if ($words[0] -in 'plugins','worktrees','memory' -and $prev -eq '--workspace') {
            [System.Management.Automation.CompletionCompleters]::CompleteFilename($wordToComplete) |
                Where-Object { $_.ResultType -eq 'ProviderContainer' }
            return
        }
        if ($prev -in '--mode','--format','--scope','--strategy') { $key += ' ' + $prev }
        elseif ($prev -in '--base','--turn','--title','--content','--message','--arg','--days','--grace-minutes','--before','--after','--limit','--tag','--add','--remove','--workspace','--output','--approve','--deny','--allow-once','--follow') { return }
    }
    if (($key -eq 'git commit' -and $words -contains '--message') -or
        ($key -eq 'git discard' -and $words -contains '--confirm')) { $key += ' reviewed' }
    $choices = @()
    switch ($key) {
@rules@
    }
    foreach ($word in $choices) {
        if ($word -like '--*' -and $word -notin '--arg','--add','--remove' -and $words -contains $word) { continue }
        if ($word -in '--add','--remove' -and $words -contains '--clear') { continue }
        if ($word -eq '--clear' -and ($words -contains '--add' -or $words -contains '--remove')) { continue }
        if ($word -eq '--cli' -and $words -contains '--planner') { continue }
        if ($word -in '--planner','--mode','--full-auto' -and $words -contains '--cli') { continue }
        if ($word -in '--cli','--mode','--full-auto' -and
            ($words -contains '--mode' -or $words -contains '--full-auto')) { continue }
        if ($word.StartsWith($wordToComplete, [StringComparison]::OrdinalIgnoreCase)) {
            [System.Management.Automation.CompletionResult]::new($word, $word, 'ParameterValue', $word)
        }
    }
}
"#;

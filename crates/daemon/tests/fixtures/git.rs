use std::{error::Error, path::Path, process::Command};

/// Keep fixture commits, indexes and checkout bytes independent of the host's
/// Git configuration, including when cargo is launched from a Git hook.
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .as_encoded_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
        {
            command.env_remove(name);
        }
    }
    let output = command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(dunce::simplified(root))
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Flint Dev",
            "-c",
            "user.email=flint-dev@local.invalid",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        let action = args.first().copied().unwrap_or("command");
        return Err(format!("fixture git {action} exited with {}", output.status).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

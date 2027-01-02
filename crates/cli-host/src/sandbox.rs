//! Plan a trusted invocation without executing it or interpreting shell syntax.
use crate::{SandboxCapability, process_group::BWRAP};
use serde::{Deserialize, Serialize};
use std::{io, path::Path, process::Command};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    #[default]
    Direct,
    Bubblewrap,
}

/// Trusted host policy. The network switch only applies inside Bubblewrap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxConfig {
    pub mode: SandboxMode,
    pub allow_network: bool,
    pub allow_fallback_to_direct: bool,
}

/// Output only. Rebuild from the policy and local capabilities before launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxPlan {
    mode: SandboxMode,
    fell_back: bool,
    workspace: String,
    program: String,
    args: Vec<String>,
}

impl SandboxConfig {
    /// Pure planning accepts Linux paths on every host. The caller supplies a
    /// trusted capability snapshot and an already approved executable and argv.
    pub fn plan(
        &self,
        capability: &SandboxCapability,
        workspace: &str,
        program: &str,
        args: &[String],
    ) -> io::Result<SandboxPlan> {
        let linux = capability.os == "linux";
        let requested = self.mode == SandboxMode::Bubblewrap;
        let use_bwrap = requested && linux && capability.bwrap_available;
        if !valid_path(workspace, linux)
            || !valid_path(program, linux)
            || args.iter().any(|arg| arg.contains('\0'))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if requested && linux {
            check_mount(workspace)?;
        }
        if requested && !use_bwrap && !self.allow_fallback_to_direct {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Bubblewrap is unavailable on this host",
            ));
        }
        if !use_bwrap {
            return Ok(SandboxPlan {
                mode: SandboxMode::Direct,
                fell_back: requested,
                workspace: workspace.to_owned(),
                program: program.to_owned(),
                args: args.to_vec(),
            });
        }

        let mut argv = Vec::new();
        let mut push = |values: &[&str]| argv.extend(values.iter().map(|s| (*s).to_owned()));
        push(&[
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--die-with-parent",
            "--new-session",
        ]);
        if !self.allow_network {
            push(&["--unshare-net"]);
        }
        for root in ["/usr", "/bin", "/lib"] {
            push(&["--ro-bind", root, root]);
        }
        if capability.has_lib64 {
            push(&["--ro-bind", "/lib64", "/lib64"]);
        }
        if self.allow_network {
            push(&["--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf"]);
        }
        // Mount /tmp first so that workspaces below it remain visible.
        push(&["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
        push(&[
            "--bind", workspace, workspace, "--chdir", workspace, "--", program,
        ]);
        argv.extend_from_slice(args);
        Ok(SandboxPlan {
            mode: SandboxMode::Bubblewrap,
            fell_back: false,
            workspace: workspace.to_owned(),
            program: BWRAP.to_owned(),
            args: argv,
        })
    }
}

fn valid_path(path: &str, linux: bool) -> bool {
    if path.chars().any(char::is_control) {
        return false;
    }
    if let Some(rest) = path.strip_prefix('/') {
        return rest.split('/').all(|part| !matches!(part, "" | "." | ".."));
    }
    let native = Path::new(path);
    !linux
        && native.is_absolute()
        && native.file_name().is_some()
        && !native
            .components()
            .any(|p| p == std::path::Component::ParentDir)
}

fn check_mount(workspace: &str) -> io::Result<()> {
    // A writable bind must never cover a system mount or replace the tmpfs.
    let first = workspace.split('/').nth(1);
    if workspace == "/tmp"
        || matches!(
            first,
            Some("usr" | "bin" | "lib" | "lib64" | "etc" | "proc" | "dev")
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reserved mount",
        ));
    }
    Ok(())
}

impl SandboxPlan {
    pub fn mode(&self) -> SandboxMode {
        self.mode
    }

    pub fn fell_back(&self) -> bool {
        self.fell_back
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Prepare for a local, supervised launch (for example via StdioPeer).
    /// Do not silently retry an unsuccessful Bubblewrap launch in Direct mode.
    pub fn command(&self) -> io::Result<Command> {
        if self.mode == SandboxMode::Bubblewrap && !cfg!(target_os = "linux") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let workspace = Path::new(&self.workspace);
        if !workspace.is_absolute() || !Path::new(&self.program).is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // A Linux fallback changes the launcher, not the approved directory.
        // Check the local filesystem only here, after portable planning.
        #[cfg(target_os = "linux")]
        if (self.mode == SandboxMode::Bubblewrap || self.fell_back)
            && (workspace.canonicalize()? != workspace || !workspace.is_dir())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut command = Command::new(&self.program);
        command.env_clear().args(&self.args).current_dir(workspace);
        Ok(command)
    }
}

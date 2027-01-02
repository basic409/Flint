pub use flint_protocol::WorkspaceRuntimeEnv;
use std::path::Path;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuntimeEnvError {
    #[error("invalid WSL2 distribution name")]
    InvalidDistro,
    #[error("invalid Docker image name")]
    InvalidImage,
    #[error("invalid workspace path")]
    InvalidPath,
    #[error("invalid command argument")]
    InvalidArgument,
    #[error("runtime environment does not support this wrapper")]
    UnsupportedEnvironment,
}

pub fn validate_workspace_runtime_env(env: &WorkspaceRuntimeEnv) -> Result<(), RuntimeEnvError> {
    match env {
        WorkspaceRuntimeEnv::Native => Ok(()),
        WorkspaceRuntimeEnv::Wsl2 { distro } => validate_distro(distro),
        WorkspaceRuntimeEnv::Docker { image, .. } => validate_image(image),
    }
}

/// Check the same host path constraints as the argv builders before saving.
/// The workspace owner supplies the verified, non-verbatim directory path.
pub fn validate_workspace_runtime_path(
    env: &WorkspaceRuntimeEnv,
    root: &Path,
) -> Result<(), RuntimeEnvError> {
    match env {
        WorkspaceRuntimeEnv::Native => Ok(()),
        WorkspaceRuntimeEnv::Wsl2 { .. } => {
            windows_path_to_wsl(root.to_str().ok_or(RuntimeEnvError::InvalidPath)?)?;
            Ok(())
        }
        WorkspaceRuntimeEnv::Docker { .. } => validate_bind_source(root),
    }
}

fn validate_distro(distro: &str) -> Result<(), RuntimeEnvError> {
    if !(1..=64).contains(&distro.len())
        || distro.starts_with('-')
        || matches!(distro, "." | "..")
        || !distro
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return Err(RuntimeEnvError::InvalidDistro);
    }
    Ok(())
}

fn validate_image(image: &str) -> Result<(), RuntimeEnvError> {
    if image.is_empty()
        || image.len() > 512
        || !image
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@".contains(&b))
        || image.split('/').any(|part| {
            !part.starts_with(|c: char| c.is_ascii_alphanumeric())
                || part.ends_with(['.', ':', '@'])
        })
        || image.contains("::")
        || image.matches('@').count() > 1
    {
        return Err(RuntimeEnvError::InvalidImage);
    }
    Ok(())
}

fn validate_command(program: &str, args: &[String]) -> Result<(), RuntimeEnvError> {
    if program.trim().is_empty()
        || program.contains('\0')
        || args.iter().any(|arg| arg.contains('\0'))
    {
        return Err(RuntimeEnvError::InvalidArgument);
    }
    Ok(())
}

/// Convert an absolute Windows drive path to the stable WSL mount path.
/// UNC, relative, verbatim, and ambiguous paths are rejected before mapping.
pub fn windows_path_to_wsl(path: &str) -> Result<String, RuntimeEnvError> {
    if !is_windows_absolute(path)
        || path
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(RuntimeEnvError::InvalidPath);
    }

    let drive = path.as_bytes()[0].to_ascii_lowercase() as char;
    let mut mapped = format!("/mnt/{drive}");
    for component in path[3..].split(['\\', '/']) {
        if component.is_empty() {
            continue;
        }
        if component.ends_with(['.', ' ']) || component.contains(':') {
            return Err(RuntimeEnvError::InvalidPath);
        }
        mapped.push('/');
        mapped.push_str(component);
    }
    Ok(mapped)
}

pub fn build_wsl_argv(
    distro: &str,
    workdir: &str,
    program: &str,
    args: &[String],
) -> Result<Vec<String>, RuntimeEnvError> {
    validate_distro(distro)?;
    let wsl_dir = windows_path_to_wsl(workdir)?;
    validate_command(program, args)?;
    let mut argv = vec![
        "wsl.exe".to_owned(),
        "-d".to_owned(),
        distro.to_owned(),
        "--cd".to_owned(),
        wsl_dir,
        "--exec".to_owned(),
        program.to_owned(),
    ];
    argv.extend(args.iter().cloned());
    Ok(argv)
}

/// Bind only a verified workspace directory. This pure builder checks path
/// syntax and known socket locations. Before launching, the host must verify
/// the resolved directory and ensure its contents are safe to share.
pub fn build_docker_argv<P: AsRef<Path>>(
    config: &WorkspaceRuntimeEnv,
    workspace_host_dir: P,
    program: &str,
    args: &[String],
) -> Result<Vec<String>, RuntimeEnvError> {
    let WorkspaceRuntimeEnv::Docker {
        image,
        network_disabled,
        read_only_rootfs,
    } = config
    else {
        return Err(RuntimeEnvError::UnsupportedEnvironment);
    };
    validate_image(image)?;
    validate_command(program, args)?;

    let root = workspace_host_dir.as_ref();
    validate_bind_source(root)?;
    let source = root.display();

    let mount = format!("type=bind,source={source},target=/workspace");
    let mut argv = vec![
        "docker".to_owned(),
        "run".to_owned(),
        "--rm".to_owned(),
        "--init".to_owned(),
        "--workdir".to_owned(),
        "/workspace".to_owned(),
        "--mount".to_owned(),
        mount,
    ];
    if *network_disabled {
        argv.extend(["--network".to_owned(), "none".to_owned()]);
    }
    if *read_only_rootfs {
        argv.push("--read-only".to_owned());
    }
    argv.push("--".to_owned());
    argv.push(image.clone());
    argv.push(program.to_owned());
    argv.extend(args.iter().cloned());
    Ok(argv)
}

fn validate_bind_source(root: &Path) -> Result<(), RuntimeEnvError> {
    let source = root.to_str().ok_or(RuntimeEnvError::InvalidPath)?;
    // --mount parses its value as CSV even when it is a single argv entry.
    if source.contains([',', '"']) || source.chars().any(char::is_control) {
        return Err(RuntimeEnvError::InvalidPath);
    }
    let path = if is_windows_absolute(source) {
        windows_path_to_wsl(source)?;
        &source[3..]
    } else if source.starts_with('/') && !source.starts_with("//") && cfg!(unix) {
        &source[1..]
    } else {
        return Err(RuntimeEnvError::InvalidPath);
    };
    // Compare components without case, but preserve the original bind source.
    // macOS resolves /var to /private/var, and rootless Docker uses /run/user/<uid>.
    let folded = path.to_ascii_lowercase();
    let parts: Vec<_> = folded
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    let system_path = if source.starts_with('/') {
        parts.strip_prefix(&["private"]).unwrap_or(&parts)
    } else {
        parts.as_slice()
    };
    let runtime_path = system_path.strip_prefix(&["var"]).unwrap_or(system_path);
    if matches!(
        runtime_path,
        [] | ["run"] | ["run", "user"] | ["run", "user", _]
    ) || matches!(
        parts.as_slice(),
        [.., ".docker"] | [.., ".docker", "run" | "desktop"]
    ) || parts
        .iter()
        .any(|part| matches!(*part, "." | ".." | "docker.sock" | "docker_engine"))
    {
        return Err(RuntimeEnvError::InvalidPath);
    }
    Ok(())
}

fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn docker(network_disabled: bool, read_only_rootfs: bool) -> WorkspaceRuntimeEnv {
        WorkspaceRuntimeEnv::Docker {
            image: "ubuntu:24.04".into(),
            network_disabled,
            read_only_rootfs,
        }
    }

    #[test]
    fn native_is_valid() {
        assert!(validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Native).is_ok());
    }

    #[test]
    fn distro_accepts_normal_name() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "Ubuntu-24.04_dev".into(),
            })
            .is_ok()
        );
    }

    #[test]
    fn distro_rejects_empty_name() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: String::new(),
            })
            .is_err()
        );
    }

    #[test]
    fn distro_rejects_long_name() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "a".repeat(65),
            })
            .is_err()
        );
    }

    #[test]
    fn distro_accepts_maximum_length() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "a".repeat(64),
            })
            .is_ok()
        );
    }

    #[test]
    fn distro_rejects_space() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "Ubuntu 24".into(),
            })
            .is_err()
        );
    }

    #[test]
    fn distro_rejects_control_character() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "Ubuntu\n".into(),
            })
            .is_err()
        );
    }

    #[test]
    fn distro_rejects_shell_prefix() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Wsl2 {
                distro: "Ubuntu;id".into(),
            })
            .is_err()
        );
    }

    #[test]
    fn image_accepts_registry_tag() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "registry.example/team/app:v2".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_ok()
        );
    }

    #[test]
    fn image_accepts_digest_reference() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "registry.example/team/app@sha256:abc123".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_ok()
        );
    }

    #[test]
    fn image_rejects_empty() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: String::new(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_option_prefix() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "--privileged".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_whitespace() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "ubuntu latest".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_control_character() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "ubuntu\nlatest".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_shell_separator() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "ubuntu;echo".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_empty_repository_component() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "registry//app".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn image_rejects_dot_component() {
        assert!(
            validate_workspace_runtime_env(&WorkspaceRuntimeEnv::Docker {
                image: "registry/./app".into(),
                network_disabled: true,
                read_only_rootfs: false,
            })
            .is_err()
        );
    }

    #[test]
    fn windows_path_maps_drive_and_slashes() -> Result<(), RuntimeEnvError> {
        assert_eq!(windows_path_to_wsl(r"D:\foo\bar")?, "/mnt/d/foo/bar");
        Ok(())
    }

    #[test]
    fn windows_path_accepts_forward_slashes() -> Result<(), RuntimeEnvError> {
        assert_eq!(
            windows_path_to_wsl("E:/work/project")?,
            "/mnt/e/work/project"
        );
        Ok(())
    }

    #[test]
    fn windows_path_maps_drive_root() -> Result<(), RuntimeEnvError> {
        assert_eq!(windows_path_to_wsl(r"C:\")?, "/mnt/c");
        Ok(())
    }

    #[test]
    fn windows_path_rejects_unc() {
        assert!(windows_path_to_wsl(r"\\server\share\project").is_err());
    }

    #[test]
    fn windows_path_rejects_relative_drive_path() {
        assert!(windows_path_to_wsl(r"D:folder\project").is_err());
    }

    #[test]
    fn windows_path_rejects_invalid_drive() {
        assert!(windows_path_to_wsl(r"1:\project").is_err());
    }

    #[test]
    fn windows_path_rejects_parent_component() {
        assert!(windows_path_to_wsl(r"D:\work\..\secret").is_err());
    }

    #[test]
    fn windows_path_rejects_control_character() {
        assert!(windows_path_to_wsl("D:\\work\nproject").is_err());
    }

    #[test]
    fn wsl_rejects_ambiguous_paths_before_building_argv() {
        for source in [
            r"\\?\D:\work",
            "//server/share",
            "project",
            r"\project",
            r"D:/work\../other",
            "D:/work/./project",
            "D:/work./project",
            "D:/work /project",
            "D:/work:stream",
            "D:/work\u{85}project",
        ] {
            assert_eq!(
                build_wsl_argv("Ubuntu", source, "cargo", &[]),
                Err(RuntimeEnvError::InvalidPath),
                "{source:?}"
            );
        }
    }

    #[test]
    fn wsl_argv_has_fixed_structural_prefix() -> Result<(), RuntimeEnvError> {
        let argv = build_wsl_argv(
            "Ubuntu",
            r"D:\work\project",
            "cargo",
            &args(&["test", "--", "package"]),
        )?;
        assert_eq!(
            argv,
            [
                "wsl.exe",
                "-d",
                "Ubuntu",
                "--cd",
                "/mnt/d/work/project",
                "--exec",
                "cargo",
                "test",
                "--",
                "package"
            ]
        );
        Ok(())
    }

    #[test]
    fn wsl_argv_rejects_distro_injection() {
        assert!(build_wsl_argv("Ubuntu;id", r"D:\work", "cargo", &[]).is_err());
        assert!(build_wsl_argv("--help", r"D:\work", "cargo", &[]).is_err());
    }

    #[test]
    fn wsl_argv_rejects_program_nul() {
        assert!(build_wsl_argv("Ubuntu", r"D:\work", "cargo\0x", &[]).is_err());
    }

    #[test]
    fn wsl_argv_keeps_shell_metacharacters_as_one_argument() -> Result<(), RuntimeEnvError> {
        let argv = build_wsl_argv("Ubuntu", r"D:\work", "printf", &args(&["a;b"]))?;
        assert_eq!(argv.last().map(String::as_str), Some("a;b"));
        Ok(())
    }

    #[test]
    fn docker_argv_has_bind_mount_and_container_separator() -> Result<(), RuntimeEnvError> {
        let argv = build_docker_argv(
            &docker(true, false),
            Path::new(r"D:\workspace\project"),
            "cargo",
            &args(&["test"]),
        )?;
        assert_eq!(
            argv[0..8],
            [
                "docker",
                "run",
                "--rm",
                "--init",
                "--workdir",
                "/workspace",
                "--mount",
                r"type=bind,source=D:\workspace\project,target=/workspace",
            ]
        );
        assert_eq!(
            argv[8..],
            ["--network", "none", "--", "ubuntu:24.04", "cargo", "test"]
        );
        Ok(())
    }

    #[test]
    fn docker_argv_can_disable_optional_network_flag() -> Result<(), RuntimeEnvError> {
        let argv = build_docker_argv(&docker(false, false), r"D:\workspace\project", "sh", &[])?;
        assert!(!argv.contains(&"--network".into()));
        assert!(argv.contains(&"--".into()));
        Ok(())
    }

    #[test]
    fn docker_argv_can_enable_read_only_rootfs() -> Result<(), RuntimeEnvError> {
        let argv = build_docker_argv(&docker(false, true), r"D:\workspace\project", "sh", &[])?;
        assert!(argv.contains(&"--read-only".into()));
        Ok(())
    }

    #[test]
    fn docker_argv_never_adds_privileged_or_socket_mount() -> Result<(), RuntimeEnvError> {
        let argv = build_docker_argv(&docker(true, true), r"D:\workspace\project", "sh", &[])?;
        assert!(
            !argv
                .iter()
                .any(|arg| arg == "--privileged" || arg.contains("docker.sock"))
        );
        Ok(())
    }

    #[test]
    fn docker_argv_accepts_windows_host_directory() -> Result<(), RuntimeEnvError> {
        build_docker_argv(&docker(true, false), r"D:\private", "cargo", &[])?;
        let argv = build_docker_argv(&docker(true, false), r"D:\work\project", "cargo", &[])?;
        assert_eq!(
            argv.iter()
                .find(|arg| arg.starts_with("type=bind"))
                .map(String::as_str),
            Some(r"type=bind,source=D:\work\project,target=/workspace")
        );
        Ok(())
    }

    #[test]
    fn docker_argv_rejects_relative_host_directory() {
        assert!(build_docker_argv(&docker(true, false), "workspace", "sh", &[]).is_err());
    }

    #[test]
    fn docker_argv_rejects_mount_option_injection() {
        for source in [
            r"D:\work,a",
            r#"D:\work"a"#,
            r"D:\work\..\other",
            r"\\server\share",
            r"D:\",
            r"D:\work\docker.sock",
            r"D:\VAR\Run",
            r"D:\work\Docker_Engine",
            r"D:\Users\dev\.docker\run",
            r"D:\work\DOCKER.SOCK\project",
            r"\\.\pipe\docker_engine",
            "/var/run/docker.sock",
            "/run",
            "/var//run/",
        ] {
            assert_eq!(
                build_docker_argv(&docker(true, false), source, "cargo", &[]),
                Err(RuntimeEnvError::InvalidPath),
                "{source}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn docker_checks_unix_socket_directories_without_changing_project_paths()
    -> Result<(), RuntimeEnvError> {
        let env = docker(true, true);
        for source in [
            "/private/var/run",
            "/run/user",
            "/run/user/1000",
            "/var/run/user/1000",
            "/home/dev/.docker/desktop",
            "/Users/dev/.docker/run",
        ] {
            assert_eq!(
                build_docker_argv(&env, source, "cargo", &[]),
                Err(RuntimeEnvError::InvalidPath),
                "{source}"
            );
        }
        let argv = build_docker_argv(&env, "/home/dev/My Project", "cargo", &[])?;
        assert_eq!(
            argv[7],
            "type=bind,source=/home/dev/My Project,target=/workspace"
        );
        Ok(())
    }

    #[test]
    fn docker_preserves_argument_boundaries_and_rejects_nul() -> Result<(), RuntimeEnvError> {
        let config = docker(true, true);
        let root = r"D:\workspace\示例 project";
        let input = args(&["", "a b", "x;y", "$(echo text)", "--network=host"]);
        let argv = build_docker_argv(&config, root, "printf", &input)?;
        assert_eq!(&argv[argv.len() - input.len()..], input);
        assert_eq!(
            build_docker_argv(&config, root, "printf", &args(&["a\0b"])),
            Err(RuntimeEnvError::InvalidArgument)
        );
        Ok(())
    }

    #[test]
    fn docker_argv_rejects_non_docker_environment() {
        assert!(build_docker_argv(&WorkspaceRuntimeEnv::Native, "/workspace", "sh", &[]).is_err());
    }

    #[test]
    fn docker_argv_rejects_image_option_prefix() {
        let config = WorkspaceRuntimeEnv::Docker {
            image: "-image".into(),
            network_disabled: true,
            read_only_rootfs: false,
        };
        assert_eq!(
            build_docker_argv(&config, r"D:\workspace", "sh", &[]),
            Err(RuntimeEnvError::InvalidImage)
        );
    }
}

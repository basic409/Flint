//! Only fixed synthetic workloads. No shell, project directory, or arbitrary arguments.
#[cfg(any(windows, unix))]
mod flood;
#[cfg(any(windows, unix))]
#[path = "../../gate.rs"]
mod gate;
#[cfg(any(windows, unix))]
mod verify;
#[cfg(any(windows, unix))]
mod workload;

#[cfg(any(windows, unix))]
fn main() -> std::io::Result<std::process::ExitCode> {
    workload::main()
}

#[cfg(not(any(windows, unix)))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::other("unsupported PTY platform"))
}

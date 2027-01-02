use std::{
    env,
    io::{self, IsTerminal},
    process::ExitCode,
};

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let Some(args) = args.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>() else {
        eprintln!("参数需要有效的 Unicode 字符，请运行 flint --help");
        return ExitCode::from(2);
    };
    let stdin = io::stdin();
    flint_cli::run_cli(
        &args,
        None,
        &mut stdin.lock(),
        stdin.is_terminal(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

use lens_desktop::prefs::LaunchConfig;
use lens_desktop::self_test::{run_all_self_tests, run_smoke_test};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if args.iter().any(|a| a == "--smoke-test") {
        return match run_smoke_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Context Lens smoke test failed: {err}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--self-test") {
        return match run_all_self_tests() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Context Lens self-test failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let launch = LaunchConfig::resolve(&args);
    let result = {
        #[cfg(target_os = "macos")]
        {
            lens_desktop::platform::macos::run_desktop(launch, &args)
        }
        #[cfg(windows)]
        {
            lens_desktop::platform::windows::run_desktop(launch, &args)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            lens_desktop::platform::unsupported::run_desktop(launch, &args)
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Context Lens desktop error: {err}");
            ExitCode::FAILURE
        }
    }
}

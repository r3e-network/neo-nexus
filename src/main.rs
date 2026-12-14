use neo_nexus::manager::ManagerAction;

fn main() {
    #[cfg(windows)]
    {
        detach_inherited_stdio();
        if let Ok(path) = std::env::current_exe() {
            neo_nexus::supervisor::configure_console_shutdown(path);
        }
    }
    match neo_nexus::manager::action_from_args(std::env::args()) {
        Ok(ManagerAction::ServeWeb(launch)) => {
            if let Err(error) = neo_nexus::web::run_web_server(launch) {
                eprintln!("NeoNexus web server failed: {error:#}");
                std::process::exit(1);
            }
        }
        Ok(action) => {
            if let Some(output) = action.into_cli_output() {
                use std::io::Write;
                let text = output.text_with_trailing_newline();
                let mut stdout = std::io::stdout();
                if stdout
                    .write_all(text.as_bytes())
                    .and_then(|()| stdout.flush())
                    .is_err()
                {
                    // The reader closed the pipe (for example `neo-nexus --help |
                    // head`); exit quietly like a standard CLI tool rather than
                    // panicking on the broken pipe. The exit code still belongs to
                    // the command: a check that failed and lost its output must not
                    // become a success because nobody was left to read it.
                    std::process::exit(output.exit_code());
                }
                if output.should_exit_process() {
                    std::process::exit(output.exit_code());
                }
            }
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}

/// A CLI launched by a pipe reader (for example a CI worker) can inherit
/// inheritable handles. A long-lived node would keep the reader waiting for
/// EOF even after the CLI returned. Do this before starting any threads.
#[cfg(windows)]
fn detach_inherited_stdio() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        // SAFETY: these standard handles remain owned by the process. Only
        // change the inheritance flag. Missing console handles are harmless.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

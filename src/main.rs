mod control;
mod domain;
mod ipc;
mod store;
#[cfg(test)]
mod tests;
mod view;

use std::process::{Command, ExitCode};

fn launch() -> std::io::Result<std::process::ExitStatus> {
    let root = std::env::home_dir()
        .ok_or(std::io::ErrorKind::NotFound)?
        .join(".fencel-alpha");
    let mut child = Command::new(std::env::current_exe()?);
    child
        .arg("--view")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/");
    ipc::serve(root, child)
}

fn main() -> ExitCode {
    let connection = match std::env::args_os().nth(1) {
        Some(arg) if arg == "--view" => ipc::Client::inherited(),
        Some(_) => return ExitCode::FAILURE,
        None => match launch() {
            Ok(status) => {
                return if status.success() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Err(_) => Err(domain::Code::Unavailable),
        },
    };
    let options = cpui::Options::new("Fencel · Local sandbox")
        .size(940, 700)
        .min_size(800, 640)
        .theme(view::theme());
    match cpui::run(options, view::Dashboard::new(connection)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

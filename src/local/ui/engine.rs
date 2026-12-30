//! Explicit engine selection for a local launch without shell configuration.
use super::*;
use objc2::{MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertThirdButtonReturn, NSApplication,
    NSApplicationActivationPolicy,
};
use objc2_foundation::NSString;
use std::{env, os::unix::process::CommandExt};

const BIN: &str = "FENCEL_DOCKER_BIN";
const SOCKET: &str = "FENCEL_DOCKER_SOCKET";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Preset {
    name: &'static str,
    binary: &'static str,
    socket: &'static str,
}

const KIRI: Preset = Preset {
    name: "Kiri",
    binary: "/Applications/Kiri.app/Contents/Resources/bin/docker",
    socket: ".kiri/run/docker.sock",
};
const DESKTOP: Preset = Preset {
    name: "Docker Desktop",
    binary: "/Applications/Docker.app/Contents/Resources/bin/docker",
    socket: ".docker/run/docker.sock",
};

impl Preset {
    fn command(self, exe: &Path, home: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("--local")
            .env(BIN, self.binary)
            .env(SOCKET, home.join(self.socket));
        cmd
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Start {
    Current,
    Cancel,
    Selected(Preset),
}

fn start(bin: bool, socket: bool, choose: impl FnOnce() -> Option<Preset>) -> Start {
    if bin || socket {
        // Let the existing diagnostics handle incomplete or invalid overrides.
        return Start::Current;
    }
    choose().map_or(Start::Cancel, Start::Selected)
}

fn choose() -> Option<Preset> {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("Choose a local engine for this launch"));
        let explain = |p: Preset| format!("{}\n{}\n~/{}", p.name, p.binary, p.socket);
        let detail = format!(
            "Fencel will run this Docker CLI and control its engine. Choose only paths you trust. Existing sandboxes stay on their original engine.\n\n{}\n\n{}",
            explain(KIRI),
            explain(DESKTOP)
        );
        alert.setInformativeText(&NSString::from_str(&detail));
        for label in ["Cancel", KIRI.name, DESKTOP.name] {
            alert.addButtonWithTitle(&NSString::from_str(label));
        }
        app.activate();
        response(alert.runModal())
    })
}

fn response(value: isize) -> Option<Preset> {
    match value {
        v if v == NSAlertSecondButtonReturn => Some(KIRI),
        v if v == NSAlertThirdButtonReturn => Some(DESKTOP),
        _ => None,
    }
}

pub(super) fn launch() -> Result<(), Code> {
    match start(
        env::var_os(BIN).is_some(),
        env::var_os(SOCKET).is_some(),
        choose,
    ) {
        Start::Current => controller(),
        Start::Cancel => Ok(()),
        Start::Selected(preset) => {
            // Reuse the same selector checks for local, SSH and diagnostic
            // workers without mutating a running process's environment.
            let exe = env::current_exe().map_err(|_| Code::Unavailable)?;
            let home = env::home_dir().ok_or(Code::InvalidConfig)?;
            let _ = preset.command(&exe, &home).exec();
            Err(Code::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_or_partial_selection_never_falls_back() {
        assert_eq!(response(objc2_app_kit::NSAlertFirstButtonReturn), None);
        assert_eq!(response(0), None);
        assert_eq!(response(NSAlertSecondButtonReturn), Some(KIRI));
        assert_eq!(response(NSAlertThirdButtonReturn), Some(DESKTOP));
        for (bin, socket) in [(true, true), (true, false), (false, true)] {
            assert_eq!(start(bin, socket, || panic!()), Start::Current);
        }
        assert_eq!(start(false, false, || None), Start::Cancel);
        assert_eq!(start(false, false, || Some(KIRI)), Start::Selected(KIRI));
    }

    #[test]
    fn a_preset_names_only_the_reviewed_application_and_socket() {
        for preset in [KIRI, DESKTOP] {
            let home = Path::new("/Users/Example Studio");
            let command = preset.command(Path::new("/opt/fencel"), home);
            assert_eq!(command.get_program(), "/opt/fencel");
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["--local"]);
            assert!(preset.binary.starts_with("/Applications/"));
            assert_eq!(
                command.get_envs().collect::<Vec<_>>(),
                [
                    (std::ffi::OsStr::new(BIN), Some(preset.binary.as_ref())),
                    (
                        std::ffi::OsStr::new(SOCKET),
                        Some(home.join(preset.socket).as_os_str())
                    )
                ]
            );
        }
    }
}

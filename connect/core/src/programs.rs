use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use common::programs::{Program, ProgramStatus};
use thiserror::Error;
use uuid::Uuid;

use crate::supervisor::{self, SupervisorError};
use crate::{config::HostPlatform, relay::PcObsState};

#[derive(Debug, Error)]
pub enum ProgramError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("Program is already running")]
    AlreadyRunning,
    #[error("Could not start program: {0}")]
    Start(#[from] io::Error),
    #[error("Could not start program: {0}")]
    LaunchFailed(String),
    #[error("Could not stop program: {0}")]
    Stop(#[from] SupervisorError),
}

pub const DASHBOARD_PROGRAM_EDITING_DISABLED: &str =
    "Program editing from the dashboard is turned off on this PC";

pub fn require_dashboard_edits_allowed(allow: bool) -> Result<(), &'static str> {
    if allow {
        Ok(())
    } else {
        Err(DASHBOARD_PROGRAM_EDITING_DISABLED)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObsLifecycleAction {
    Start,
    Stop,
}

pub fn obs_is_running(state: &PcObsState) -> bool {
    matches!(
        state,
        PcObsState::Starting
            | PcObsState::Connected
            | PcObsState::NotResponding
            | PcObsState::WaitingForInput
            | PcObsState::SafeMode
    )
}

pub fn lifecycle_for_transition(
    previous: Option<bool>,
    current: &PcObsState,
    watchdog_restarts: bool,
) -> Option<ObsLifecycleAction> {
    if *current == PcObsState::Unknown {
        return None;
    }
    let running = obs_is_running(current);
    match (previous, running) {
        (None, true) | (Some(false), true) => Some(ObsLifecycleAction::Start),
        (Some(true), false) if *current == PcObsState::Crashed && watchdog_restarts => None,
        (Some(true), false) => Some(ObsLifecycleAction::Stop),
        _ => None,
    }
}

pub fn validate(program: &Program) -> Result<(), &'static str> {
    validate_for_platform(program, HostPlatform::current())
}

fn validate_for_platform(program: &Program, platform: HostPlatform) -> Result<(), &'static str> {
    let name_len = program.name.chars().count();
    if name_len == 0 || name_len > 64 {
        return Err("Program name must be between 1 and 64 characters");
    }
    if !program.path.is_absolute() {
        return Err("Program path must be absolute");
    }
    let metadata = std::fs::metadata(&program.path).map_err(|_| "Program path does not exist")?;
    let is_app_bundle =
        platform == HostPlatform::MacOS && metadata.is_dir() && is_app_bundle_path(&program.path);
    if !metadata.is_file() && !is_app_bundle {
        return Err("Program path must be a file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.is_file() && metadata.permissions().mode() & 0o111 == 0 {
            return Err("Program file is not executable");
        }
    }
    if program.args.len() > 32 {
        return Err("Program can have at most 32 arguments");
    }
    Ok(())
}

pub fn status(programs: &[Program]) -> Vec<ProgramStatus> {
    let system = supervisor::process_snapshot();
    status_with(programs, &system)
}

pub fn status_with(programs: &[Program], system: &sysinfo::System) -> Vec<ProgramStatus> {
    programs
        .iter()
        .cloned()
        .map(|program| ProgramStatus {
            running: is_running_with(&program, system),
            program,
        })
        .collect()
}

pub fn is_running(program: &Program) -> bool {
    let system = supervisor::process_snapshot();
    is_running_with(program, &system)
}

fn is_running_with(program: &Program, system: &sysinfo::System) -> bool {
    let path = resolved_program_path(&program.path, HostPlatform::current());
    let Ok(expected) = path.canonicalize() else {
        return false;
    };
    supervisor::non_thread_processes(system).any(|(_, process)| {
        supervisor::process_executable_matches(process, &path, &expected)
            || runs_batch_file(process, &path)
    }) || batch_file_left_open(program, system)
}

/// Whether something this batch file opened is still open, even once the file
/// itself is done. A browser doesn't count: people keep using it, and that would
/// keep the file from starting with OBS again.
#[cfg(windows)]
fn batch_file_left_open(program: &Program, system: &sysinfo::System) -> bool {
    let mut opened = opened_by_batch_file(program, system);
    leave_out(system, &mut opened, |name| {
        stays_open(name) || is_browser(name)
    });
    !opened.is_empty()
}

#[cfg(not(windows))]
fn batch_file_left_open(_program: &Program, _system: &sysinfo::System) -> bool {
    false
}

#[cfg(windows)]
fn opened_by_batch_file(program: &Program, system: &sysinfo::System) -> Vec<sysinfo::Pid> {
    crate::batch_jobs::processes(program.id)
        .into_iter()
        .map(sysinfo::Pid::from_u32)
        .filter(|pid| system.process(*pid).is_some())
        .collect()
}

/// Takes out Connect itself and the processes with a matching name, along with
/// everything those started.
#[cfg(any(windows, all(test, unix)))]
fn leave_out(
    system: &sysinfo::System,
    pids: &mut Vec<sysinfo::Pid>,
    matches: impl Fn(&str) -> bool,
) {
    let left_out = pids
        .iter()
        .copied()
        .filter(|pid| {
            pid.as_u32() == std::process::id()
                || system
                    .process(*pid)
                    .is_some_and(|process| matches(&process.name().to_string_lossy()))
        })
        .flat_map(|pid| std::iter::once(pid).chain(descendants(system, pid)))
        .collect::<Vec<_>>();
    pids.retain(|pid| !left_out.contains(pid));
}

/// The desktop and OBS stay open when the program that started them stops.
#[cfg(any(windows, test))]
fn stays_open(name: &str) -> bool {
    matches!(without_exe(name).as_str(), "explorer" | "obs64" | "obs32")
}

#[cfg(any(windows, test))]
fn is_browser(name: &str) -> bool {
    matches!(
        without_exe(name).as_str(),
        "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "opera"
            | "vivaldi"
            | "arc"
            | "zen"
            | "chromium"
            | "librewolf"
            | "waterfox"
    )
}

#[cfg(any(windows, test))]
fn without_exe(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// Whether this is the `cmd.exe` running a batch file. A batch file has no
/// process of its own, so its path only shows up on the command line.
#[cfg(windows)]
fn runs_batch_file(process: &sysinfo::Process, path: &Path) -> bool {
    process.name().eq_ignore_ascii_case("cmd.exe") && batch_command_matches(process.cmd(), path)
}

#[cfg(not(windows))]
fn runs_batch_file(_process: &sysinfo::Process, _path: &Path) -> bool {
    false
}

#[cfg(any(windows, test))]
fn is_batch_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
    })
}

/// Whether a `cmd.exe` command line has `path` as the batch file it runs:
/// `cmd.exe /e:ON /v:OFF /d /c ""C:\dir\file.bat" args"`. The quotes don't
/// follow the usual rules, so they are ignored.
#[cfg(any(windows, test))]
fn batch_command_matches(command: &[OsString], path: &Path) -> bool {
    let normalize = |text: &str| text.replace('"', "").replace('/', "\\").to_lowercase();
    let path = normalize(&path.to_string_lossy());
    if !is_batch_file(Path::new(&path)) {
        return false;
    }
    let command = command
        .iter()
        .map(|arg| normalize(&arg.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    [" \\c ", " \\k "]
        .iter()
        .filter_map(|switch| command.split_once(switch))
        .filter_map(|(_, run)| run.trim_start().strip_prefix(&path))
        .any(|rest| rest.is_empty() || rest.starts_with(' '))
}

pub fn start(program: &Program) -> Result<(), ProgramError> {
    validate(program).map_err(ProgramError::Invalid)?;
    if is_running(program) {
        return Err(ProgramError::AlreadyRunning);
    }

    let launch = command_for_program(&program.path, &program.args, HostPlatform::current());
    let mut command = Command::new(&launch.executable);
    command.args(&launch.args);
    if launch.wait_for_exit {
        supervisor::apply_child_env(&mut command);
        let output = command.stdin(Stdio::null()).output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let message = if stderr.is_empty() {
                format!("launcher exited with {}", output.status)
            } else {
                stderr
            };
            return Err(ProgramError::LaunchFailed(message));
        }
        return Ok(());
    }
    // A double-clicked windowed program has no standard handles. Given the null
    // device instead, a packaged Python app takes it for real output, encodes
    // text for it in the ANSI code page and crashes on what doesn't fit.
    // Connect is windowed too, so there is nothing to inherit.
    #[cfg(windows)]
    let discard_stdio = !is_windowed_exe(&launch.executable);
    #[cfg(not(windows))]
    let discard_stdio = true;
    if discard_stdio {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    if let Some(parent) = launch.current_dir {
        command.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00000008 | 0x08000000);
    }
    supervisor::apply_child_env(&mut command);
    let mut child = command.spawn()?;
    #[cfg(windows)]
    if is_batch_file(&program.path)
        && let Err(error) = crate::batch_jobs::track(program.id, &child)
    {
        tracing::warn!(program = %program.name, %error, "Can't follow what this batch file opens");
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Whether a Windows executable is built for the GUI subsystem, read from its
/// PE header. Anything unreadable or not an executable counts as not windowed.
#[cfg(any(windows, test))]
fn is_windowed_exe(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};

    const PE_OFFSET_AT: u64 = 0x3c;
    // Signature (4), COFF header (20), then the subsystem 68 bytes into the
    // optional header, for 32-bit and 64-bit executables alike.
    const SUBSYSTEM_AT: usize = 4 + 20 + 68;
    const SUBSYSTEM_WINDOWS_GUI: u16 = 2;

    let read = || -> io::Result<bool> {
        let mut file = std::fs::File::open(path)?;
        let mut magic = [0; 2];
        file.read_exact(&mut magic)?;
        if &magic != b"MZ" {
            return Ok(false);
        }
        let mut offset = [0; 4];
        file.seek(SeekFrom::Start(PE_OFFSET_AT))?;
        file.read_exact(&mut offset)?;
        let mut header = [0; SUBSYSTEM_AT + 2];
        file.seek(SeekFrom::Start(u32::from_le_bytes(offset).into()))?;
        file.read_exact(&mut header)?;
        let subsystem = u16::from_le_bytes([header[SUBSYSTEM_AT], header[SUBSYSTEM_AT + 1]]);
        Ok(header.starts_with(b"PE\0\0") && subsystem == SUBSYSTEM_WINDOWS_GUI)
    };
    read().unwrap_or(false)
}

pub const PROGRAM_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Closes the program. On Windows also what it started, browsers included, since
/// an app's window can belong to a process of its own. Not what `stays_open`.
pub fn stop(program: &Program, shutdown_grace: Duration) -> Result<(), ProgramError> {
    let path = resolved_program_path(&program.path, HostPlatform::current());
    let Ok(expected) = path.canonicalize() else {
        return Ok(());
    };
    let system = supervisor::process_snapshot();
    let pids = supervisor::non_thread_processes(&system)
        .filter(|(_, process)| {
            process
                .exe()
                .is_some_and(|exe| supervisor::process_path_matches(exe, &path, &expected))
        })
        .map(|(pid, _)| *pid)
        .collect::<Vec<_>>();
    #[cfg(windows)]
    let pids = with_started(program, &path, &system, pids)?;
    let pids = pids.iter().map(|pid| pid.as_u32()).collect::<Vec<_>>();
    supervisor::terminate_processes(&pids, shutdown_grace)?;
    Ok(())
}

/// Adds what the program started. A batch file itself is ended right away: it
/// has nothing to save, and given time it would go on to its next line once the
/// program it waits for closes.
#[cfg(windows)]
fn with_started(
    program: &Program,
    path: &Path,
    system: &sysinfo::System,
    mut pids: Vec<sysinfo::Pid>,
) -> Result<Vec<sysinfo::Pid>, ProgramError> {
    let scripts = supervisor::non_thread_processes(system)
        .filter(|(_, process)| runs_batch_file(process, path))
        .map(|(pid, _)| *pid)
        .collect::<Vec<_>>();
    let mut started = pids
        .iter()
        .chain(&scripts)
        .flat_map(|pid| descendants(system, *pid))
        .filter(|pid| !pids.contains(pid) && !scripts.contains(pid))
        .collect::<Vec<_>>();
    leave_out(system, &mut started, stays_open);
    let scripts = scripts.iter().map(|pid| pid.as_u32()).collect::<Vec<_>>();
    supervisor::terminate_processes(&scripts, Duration::ZERO)?;
    if is_batch_file(path) {
        let system = supervisor::process_snapshot();
        let mut opened = opened_by_batch_file(program, &system);
        leave_out(&system, &mut opened, stays_open);
        started.extend(opened);
    }
    for pid in started {
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }
    Ok(pids)
}

#[cfg(any(windows, all(test, unix)))]
fn descendants(system: &sysinfo::System, root: sysinfo::Pid) -> Vec<sysinfo::Pid> {
    let mut found = vec![root];
    let mut next = 0;
    while let Some(parent) = found.get(next).copied() {
        next += 1;
        let Some(started) = system.process(parent).map(|parent| parent.start_time()) else {
            continue;
        };
        for (pid, process) in supervisor::non_thread_processes(system) {
            // Windows reuses ids, so an older process isn't really its child.
            if process.parent() == Some(parent)
                && process.start_time() >= started
                && !found.contains(pid)
            {
                found.push(*pid);
            }
        }
    }
    found.remove(0);
    found
}

#[derive(Debug, PartialEq, Eq)]
struct ProgramCommand {
    executable: PathBuf,
    args: Vec<OsString>,
    current_dir: Option<PathBuf>,
    wait_for_exit: bool,
}

fn command_for_program(path: &Path, args: &[String], platform: HostPlatform) -> ProgramCommand {
    if platform == HostPlatform::MacOS
        && let Some(bundle) = app_bundle_ancestor(path)
    {
        let mut command_args = vec![
            OsString::from("-a"),
            bundle.as_os_str().to_os_string(),
            OsString::from("--args"),
        ];
        command_args.extend(args.iter().map(OsString::from));
        return ProgramCommand {
            executable: PathBuf::from("/usr/bin/open"),
            args: command_args,
            current_dir: None,
            wait_for_exit: true,
        };
    }
    ProgramCommand {
        executable: path.to_path_buf(),
        args: args.iter().map(OsString::from).collect(),
        current_dir: path.parent().map(Path::to_path_buf),
        wait_for_exit: false,
    }
}

fn is_app_bundle_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("app"))
}

fn app_bundle_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|ancestor| is_app_bundle_path(ancestor))
}

fn resolved_program_path(path: &Path, platform: HostPlatform) -> PathBuf {
    if platform != HostPlatform::MacOS {
        return path.to_path_buf();
    }
    let Some(bundle) = app_bundle_ancestor(path) else {
        return path.to_path_buf();
    };
    let fallback = bundle.file_stem().unwrap_or_default().to_os_string();
    let executable = plist::Value::from_file(bundle.join("Contents/Info.plist"))
        .ok()
        .and_then(|value| {
            value
                .as_dictionary()?
                .get("CFBundleExecutable")?
                .as_string()
                .map(OsString::from)
        })
        .unwrap_or(fallback);
    bundle.join("Contents/MacOS").join(executable)
}

pub fn find(programs: &[Program], id: Uuid) -> Option<&Program> {
    programs.iter().find(|program| program.id == id)
}

pub fn add(programs: &mut Vec<Program>, program: Program) -> Result<(), &'static str> {
    if find(programs, program.id).is_some() {
        return Err("Program already exists");
    }
    programs.push(program);
    Ok(())
}

pub fn replace(programs: &mut [Program], program: Program) -> Result<Program, &'static str> {
    let Some(existing) = programs.iter_mut().find(|item| item.id == program.id) else {
        return Err("Program not found");
    };
    Ok(std::mem::replace(existing, program))
}

pub fn require_stopped_for_path_change(
    existing: &Program,
    replacement: &Program,
    running: bool,
) -> Result<(), &'static str> {
    if running && existing.path != replacement.path {
        Err("Stop the program before changing its executable")
    } else {
        Ok(())
    }
}

pub fn for_obs_action(programs: &[Program], action: ObsLifecycleAction) -> Vec<&Program> {
    programs
        .iter()
        .filter(|program| match action {
            ObsLifecycleAction::Start => program.start_with_obs,
            ObsLifecycleAction::Stop => program.stop_with_obs,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::time::Duration;
    use std::{fs, path::PathBuf};

    use super::*;
    fn program(path: PathBuf) -> Program {
        Program {
            id: Uuid::new_v4(),
            name: "test program".into(),
            path,
            args: Vec::new(),
            start_with_obs: false,
            stop_with_obs: false,
            close_when_idle: false,
            added_from_dashboard_by: None,
        }
    }

    #[test]
    fn validation_rejects_relative_paths_missing_files_and_too_many_arguments() {
        let mut relative = program(PathBuf::from("relative"));
        assert_eq!(validate(&relative), Err("Program path must be absolute"));

        let mut missing = program(std::env::temp_dir().join(Uuid::new_v4().to_string()));
        assert_eq!(validate(&missing), Err("Program path does not exist"));

        let executable = std::env::current_exe().unwrap();
        let mut too_many = program(executable);
        too_many.args = vec!["arg".into(); 33];
        assert_eq!(
            validate(&too_many),
            Err("Program can have at most 32 arguments")
        );

        relative.args.clear();
        missing.args.clear();
    }

    #[cfg(unix)]
    #[test]
    fn validation_rejects_non_executable_files() {
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!("program-{}", Uuid::new_v4()));
        fs::write(&path, b"not executable").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            validate(&program(path.clone())),
            Err("Program file is not executable")
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn lifecycle_selects_programs_in_configuration_order() {
        let path = std::env::current_exe().unwrap();
        let mut start = program(path.clone());
        start.name = "start".into();
        start.start_with_obs = true;
        let mut stop = program(path.clone());
        stop.name = "stop".into();
        stop.stop_with_obs = true;
        let mut both = program(path);
        both.name = "both".into();
        both.start_with_obs = true;
        both.stop_with_obs = true;
        let programs = vec![start, stop, both];

        assert_eq!(
            for_obs_action(&programs, ObsLifecycleAction::Start)
                .into_iter()
                .map(|program| program.name.as_str())
                .collect::<Vec<_>>(),
            ["start", "both"]
        );
        assert_eq!(
            for_obs_action(&programs, ObsLifecycleAction::Stop)
                .into_iter()
                .map(|program| program.name.as_str())
                .collect::<Vec<_>>(),
            ["stop", "both"]
        );
    }

    #[test]
    fn lifecycle_for_transition_handles_obs_state_changes() {
        let cases = [
            (
                None,
                PcObsState::Connected,
                false,
                Some(ObsLifecycleAction::Start),
            ),
            (None, PcObsState::NotRunning, false, None),
            (
                Some(false),
                PcObsState::WaitingForInput,
                false,
                Some(ObsLifecycleAction::Start),
            ),
            (Some(true), PcObsState::NotResponding, false, None),
            (
                Some(true),
                PcObsState::NotRunning,
                false,
                Some(ObsLifecycleAction::Stop),
            ),
            (Some(true), PcObsState::Crashed, true, None),
            (
                Some(true),
                PcObsState::Crashed,
                false,
                Some(ObsLifecycleAction::Stop),
            ),
            (Some(false), PcObsState::NotRunning, false, None),
            (None, PcObsState::Unknown, false, None),
        ];

        for (previous, current, watchdog_restarts, expected) in cases {
            assert_eq!(
                lifecycle_for_transition(previous, &current, watchdog_restarts),
                expected,
                "previous={previous:?}, current={current:?}, watchdog_restarts={watchdog_restarts}"
            );
        }
    }

    #[test]
    fn dashboard_edits_can_be_refused_per_setup() {
        assert!(require_dashboard_edits_allowed(true).is_ok());
        assert_eq!(
            require_dashboard_edits_allowed(false),
            Err(DASHBOARD_PROGRAM_EDITING_DISABLED)
        );
    }

    #[test]
    fn add_and_edit_distinguish_duplicate_and_missing_programs() {
        let existing = program(PathBuf::from("/tmp/existing"));
        let id = existing.id;
        let mut programs = vec![existing];
        let duplicate = programs[0].clone();
        assert_eq!(add(&mut programs, duplicate), Err("Program already exists"));
        assert_eq!(
            replace(&mut programs, program(PathBuf::from("/tmp/missing"))),
            Err("Program not found")
        );

        let mut edited = programs[0].clone();
        edited.name = "renamed".into();
        let previous = programs[0].clone();
        assert_eq!(replace(&mut programs, edited.clone()), Ok(previous));
        assert_eq!(find(&programs, id).unwrap().name, "renamed");
    }

    #[test]
    fn a_running_program_must_be_stopped_before_its_path_changes() {
        let existing = program(PathBuf::from("/tmp/original"));
        let mut replacement = existing.clone();
        replacement.path = PathBuf::from("/tmp/new");
        assert_eq!(
            require_stopped_for_path_change(&existing, &replacement, true),
            Err("Stop the program before changing its executable")
        );
        assert!(require_stopped_for_path_change(&existing, &replacement, false).is_ok());
        assert!(require_stopped_for_path_change(&existing, &existing, true).is_ok());
    }

    #[test]
    fn windowed_executables_are_told_apart_by_their_pe_header() {
        let exe = |subsystem: u16| {
            let mut bytes = vec![0; 0x80 + 24 + 70];
            bytes[..2].copy_from_slice(b"MZ");
            bytes[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
            bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
            bytes[0x80 + 24 + 68..].copy_from_slice(&subsystem.to_le_bytes());
            bytes
        };
        let mut wrong_signature = exe(2);
        wrong_signature[0x80] = 0;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("program.exe");
        for (name, bytes, expected) in [
            ("windowed", exe(2), true),
            ("console", exe(3), false),
            ("wrong signature", wrong_signature, false),
            ("truncated", exe(2)[..0x90].to_vec(), false),
            ("script", b"@echo off".to_vec(), false),
            ("empty", Vec::new(), false),
        ] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(is_windowed_exe(&path), expected, "{name}");
        }
        assert!(!is_windowed_exe(&temp.path().join("missing.exe")));
    }

    #[test]
    fn batch_files_are_recognised_on_cmds_command_line() {
        let path = Path::new(r"C:\My Tools\chat.bat");
        let matches = |command: &[&str]| {
            let command = command.iter().map(OsString::from).collect::<Vec<_>>();
            batch_command_matches(&command, path)
        };
        assert!(matches(&[
            "cmd.exe",
            "/e:ON",
            "/v:OFF",
            "/d",
            "/c",
            r#""C:\My"#,
            r#"Tools\chat.bat" --port 1"#,
        ]));
        assert!(matches(&[
            r"C:\WINDOWS\system32\cmd.exe",
            "/c",
            r#""c:\my tools\CHAT.bat" "#
        ]));
        assert!(matches(&["cmd.exe", "/K", r"C:/My Tools/chat.bat"]));
        assert!(!matches(&["cmd.exe", "/c", r"C:\My Tools\chat.bat.bat"]));
        assert!(!matches(&["cmd.exe", "/c", r"copy C:\My Tools\chat.bat x"]));
        assert!(!matches(&["cmd.exe"]));
        assert!(!batch_command_matches(
            &["cmd.exe", "/c", r"C:\tool.exe"].map(OsString::from),
            Path::new(r"C:\tool.exe")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn descendants_include_grandchildren_only_of_the_root() {
        let mut root = Command::new("sh")
            .args(["-c", "sh -c 'sleep 600; :' ; :"])
            .spawn()
            .unwrap();
        let mut found = Vec::new();
        for _ in 0..100 {
            found = descendants(
                &supervisor::process_snapshot(),
                sysinfo::Pid::from_u32(root.id()),
            );
            if found.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        root.kill().unwrap();
        root.wait().unwrap();
        for pid in &found {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid.as_u32() as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        assert_eq!(found.len(), 2);
        assert!(!found.contains(&sysinfo::Pid::from_u32(root.id())));
        assert!(!found.contains(&sysinfo::Pid::from_u32(std::process::id())));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_is_left_out_with_all_it_started() {
        let (dir, _) = copied_sleep();
        let browser = dir.join("chrome");
        fs::write(&browser, "#!/bin/sh\nsleep 600; :\n").unwrap();
        fs::set_permissions(&browser, fs::metadata("/bin/sh").unwrap().permissions()).unwrap();
        let mut root = Command::new("sh")
            .args(["-c", "\"$0\" & sleep 600; :"])
            .arg(&browser)
            .spawn()
            .unwrap();
        let mut found = Vec::new();
        let mut system = supervisor::process_snapshot();
        for _ in 0..100 {
            system = supervisor::process_snapshot();
            found = descendants(&system, sysinfo::Pid::from_u32(root.id()));
            if found.len() == 3
                && found
                    .iter()
                    .any(|pid| system.process(*pid).unwrap().name() == "chrome")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut closing = found.clone();
        leave_out(&system, &mut closing, is_browser);
        root.kill().unwrap();
        root.wait().unwrap();
        for pid in &found {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid.as_u32() as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(closing.len(), 1);
        assert_eq!(system.process(closing[0]).unwrap().name(), "sleep");
    }

    #[test]
    fn the_desktop_and_obs_stay_open() {
        for name in ["explorer.exe", "OBS64.exe", "obs32.exe"] {
            assert!(stays_open(name), "{name}");
        }
        for name in ["chrome.exe", "flet.exe", "obs-helper.exe"] {
            assert!(!stays_open(name), "{name}");
        }
    }

    #[test]
    fn browsers_are_told_apart_from_apps() {
        for name in ["chrome.exe", "MSEdge.exe", "firefox"] {
            assert!(is_browser(name), "{name}");
        }
        for name in ["flet.exe", "msedgewebview2.exe", "python.exe"] {
            assert!(!is_browser(name), "{name}");
        }
    }

    #[cfg(windows)]
    fn copied_ping(dir: &Path, name: &str) -> Program {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let path = dir.join(name);
        fs::copy(system.join("PING.EXE"), &path).unwrap();
        program(path)
    }

    #[cfg(windows)]
    fn wait_until_running(program: &Program) {
        for _ in 0..100 {
            if is_running(program) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{} did not start", program.path.display());
    }

    #[cfg(windows)]
    #[test]
    fn stopping_a_finished_batch_file_closes_what_it_opened() {
        let temp = tempfile::tempdir().unwrap();
        let opened = copied_ping(temp.path(), "opened.exe");
        let browser = copied_ping(temp.path(), "chrome.exe");
        let path = temp.path().join("open.bat");
        fs::write(
            &path,
            "@echo off\r\nstart \"\" /b \"%~dp0opened.exe\" -n 30 127.0.0.1\r\nstart \"\" /b \"%~dp0chrome.exe\" -n 30 127.0.0.1\r\n",
        )
        .unwrap();
        let batch = program(path.clone());

        start(&batch).unwrap();
        wait_until_running(&opened);
        wait_until_running(&browser);
        for _ in 0..100 {
            let system = supervisor::process_snapshot();
            if !supervisor::non_thread_processes(&system).any(|(_, p)| runs_batch_file(p, &path)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(is_running(&batch));
        assert!(matches!(start(&batch), Err(ProgramError::AlreadyRunning)));

        // With only its browser left it can start again, and stopping still finds that browser.
        stop(&opened, Duration::ZERO).unwrap();
        assert!(is_running(&browser));
        assert!(!is_running(&batch));
        start(&batch).unwrap();
        wait_until_running(&opened);

        stop(&batch, Duration::from_millis(100)).unwrap();
        assert!(!is_running(&opened));
        assert!(!is_running(&browser));
        assert!(!is_running(&batch));
    }

    #[cfg(windows)]
    #[test]
    fn stopping_a_program_closes_the_process_that_has_its_window() {
        let temp = tempfile::tempdir().unwrap();
        let window = copied_ping(temp.path(), "window.exe");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let path = temp.path().join("app.exe");
        fs::copy(system.join("cmd.exe"), &path).unwrap();
        let mut app = program(path);
        app.args = ["/d", "/c", "window.exe", "-n", "30", "127.0.0.1"]
            .map(str::to_owned)
            .to_vec();

        start(&app).unwrap();
        wait_until_running(&window);
        stop(&app, Duration::from_millis(100)).unwrap();
        assert!(!is_running(&app));
        assert!(!is_running(&window));
    }

    #[cfg(windows)]
    #[test]
    fn a_running_batch_file_is_not_started_again_and_stops_with_its_program() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("batch files");
        fs::create_dir(&dir).unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let sidecar = dir.join("sidecar.exe");
        fs::copy(system.join("PING.EXE"), &sidecar).unwrap();
        let path = dir.join("start sidecar.bat");
        fs::write(
            &path,
            "@echo off\r\n\"%~dp0sidecar.exe\" -n 30 127.0.0.1\r\necho done> \"%~dp0went-on\"\r\n",
        )
        .unwrap();
        let mut batch = program(path);
        batch.args = vec!["an argument".into()];
        let sidecar = program(sidecar);

        start(&batch).unwrap();
        for _ in 0..100 {
            if is_running(&sidecar) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(is_running(&sidecar));
        assert!(is_running(&batch));
        assert!(matches!(start(&batch), Err(ProgramError::AlreadyRunning)));

        stop(&batch, Duration::from_millis(100)).unwrap();
        assert!(!is_running(&batch));
        assert!(!is_running(&sidecar));
        assert!(!dir.join("went-on").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_own_programs_are_told_apart() {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        assert!(is_windowed_exe(&system.join("explorer.exe")));
        assert!(!is_windowed_exe(&system.join("System32").join("cmd.exe")));
    }

    #[test]
    fn macos_app_commands_use_open_and_non_bundle_paths_remain_direct() {
        let bundle = PathBuf::from("/Applications/TextEdit.app");
        let args = vec!["--example".to_owned()];
        let inside = command_for_program(
            &bundle.join("Contents/MacOS/TextEdit"),
            &args,
            HostPlatform::MacOS,
        );
        assert_eq!(inside.executable, PathBuf::from("/usr/bin/open"));
        assert_eq!(
            inside.args,
            [
                OsString::from("-a"),
                bundle.as_os_str().to_os_string(),
                OsString::from("--args"),
                OsString::from("--example"),
            ]
        );
        assert!(inside.wait_for_exit);

        let selected_bundle = command_for_program(&bundle, &[], HostPlatform::MacOS);
        assert_eq!(selected_bundle.executable, PathBuf::from("/usr/bin/open"));
        assert_eq!(selected_bundle.args[1], bundle.as_os_str());

        let direct =
            command_for_program(Path::new("/usr/local/bin/tool"), &args, HostPlatform::MacOS);
        assert_eq!(direct.executable, PathBuf::from("/usr/local/bin/tool"));
        assert_eq!(direct.args, [OsString::from("--example")]);
        assert!(!direct.wait_for_exit);
    }

    #[test]
    fn macos_bundle_executable_uses_info_plist() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Sample.app");
        let contents = bundle.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>SampleBinary</string></dict></plist>"#,
        )
        .unwrap();
        assert_eq!(
            resolved_program_path(&bundle.join("Contents/MacOS/Other"), HostPlatform::MacOS),
            bundle.join("Contents/MacOS/SampleBinary")
        );
    }

    #[test]
    fn macos_validation_accepts_existing_app_bundle_directories() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Sample.app");
        fs::create_dir_all(&bundle).unwrap();
        let mut app = program(bundle);
        app.path = app.path.canonicalize().unwrap();
        assert!(validate_for_platform(&app, HostPlatform::MacOS).is_ok());
        assert_eq!(
            validate_for_platform(&app, HostPlatform::Linux),
            Err("Program path must be a file")
        );
    }

    #[cfg(unix)]
    fn copied_sleep() -> (PathBuf, Program) {
        use std::os::unix::fs::PermissionsExt;

        let source = ["/usr/bin/sleep", "/bin/sleep"]
            .into_iter()
            .map(PathBuf::from)
            .find(|path| path.is_file() && !path.is_symlink())
            .expect("a system sleep binary is required for process tests");
        let dir = std::env::temp_dir().join(format!("program-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sleep");
        fs::copy(source, &path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let mut program = program(path.clone());
        program.args = vec!["600".into()];
        (dir, program)
    }

    #[cfg(unix)]
    #[test]
    fn start_refuses_an_already_running_program_and_stop_terminates_it() {
        let (dir, program) = copied_sleep();
        start(&program).unwrap();
        for _ in 0..50 {
            if is_running(&program) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(is_running(&program));
        assert!(matches!(start(&program), Err(ProgramError::AlreadyRunning)));

        stop(&program, Duration::from_secs(1)).unwrap();
        assert!(!is_running(&program));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn program_shutdown_grace_is_five_seconds() {
        assert_eq!(PROGRAM_SHUTDOWN_GRACE, Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn stop_terminates_copied_sleep_with_short_grace() {
        let (dir, program) = copied_sleep();
        start(&program).unwrap();
        for _ in 0..50 {
            if is_running(&program) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(is_running(&program));

        stop(&program, Duration::from_millis(100)).unwrap();

        assert!(!is_running(&program));
        fs::remove_dir_all(dir).unwrap();
    }
}

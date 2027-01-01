//! Installs an update that was downloaded, and starts the program again.
//!
//! Windows cannot replace a program while it runs, so the installer may only start after the end of this one.
//! On the other hand, the user has to be asked for the permission of an administrator before that: if they say
//! no, the program goes on as if nothing had happened. So something has to wait in between, and that is a copy
//! of the program itself, the *helper*. The order is:
//!
//! 1. [`install`] copies the program next to the installer. The original could not be replaced while it
//!    waits.
//! 2. It starts the copy with `ShellExecuteExW` and the verb `runas`. Windows asks for the permission.
//!    Without it, this is an [error](UpdateError::NotPermitted), and that was all.
//! 3. It starts the copy a second time, without any special rights, to look after the first one. The program
//!    then ends in the usual way: it closes the windows of plugins, stops the audio and unloads everything.
//! 4. The first copy ([`run_installer`]) waits for the end of the program, however long that takes, up to
//!    [`EXIT_TIMEOUT`]. It verifies the checksum once more while nobody can change the file any longer, and
//!    runs `msiexec /i "<installer>" /passive /norestart`.
//! 5. The second copy ([`run_restart`]) waits for the first one, and starts the new version, or the old one
//!    again if the installation has failed. It does so with the rights of the user. The first one would start it
//!    as an administrator.
//!
//! A command line with a fixed delay, such as `timeout /t 2 & msiexec …`, would be shorter. But some plugins
//! take longer than that to unload, and it cannot tell whether the installation has worked.
//!
//! All waiting is limited, so no process stays behind.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Downloaded, UpdateError};

/// Waits for the end of the program and installs: `<process> <checksum> <installer>`.
pub const INSTALL_ARGUMENT: &str = "--install-update";
/// Waits for the end of that and starts the program: `<handle> <program>`.
pub const RESTART_ARGUMENT: &str = "--restart-after-update";
/// Opens the window and tells why there was no update: `<code>`.
pub const UPDATE_FAILED_ARGUMENT: &str = "--update-failed";

/// The name of the copy of the program.
pub(super) const HELPER: &str = "rustystudio-helper.exe";

/// How long the program may take to end.
#[cfg_attr(not(windows), expect(dead_code))]
const EXIT_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// How long all of it may take. The user may leave the question of Windows Installer on the screen.
#[cfg_attr(not(windows), expect(dead_code))]
const INSTALL_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// What the first copy ends with if it does not even get to the installer. Windows Installer uses the
/// numbers up to 3010 or so.
const STILL_RUNNING: u32 = 0x5452_0001;
const CHANGED: u32 = 0x5452_0002;
const NO_INSTALLER: u32 = 0x5452_0003;
const WRONG_ARGUMENTS: u32 = 0x5452_0004;

/// The user has stopped the installer.
const INSTALL_USER_EXIT: u32 = 1602;
/// Another program is being installed.
const INSTALL_ALREADY_RUNNING: u32 = 1618;

/// The arguments for `msiexec.exe`: it shows its progress without any questions, and never restarts the
/// computer.
#[cfg_attr(not(any(windows, test)), expect(dead_code))]
fn msiexec_arguments(installer: &Path) -> OsString {
    [
        OsStr::new("/i \""),
        installer.as_os_str(),
        OsStr::new("\" /passive /norestart"),
    ]
    .into_iter()
    .collect()
}

/// A program that is started with the rights of an administrator.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Elevated {
    program: PathBuf,
    /// As a single text, as Windows wants it.
    arguments: OsString,
    /// Not the one of this program, which could not be deleted then.
    folder: PathBuf,
}

/// A process that can be waited for. The number of a handle, which processes started from here inherit.
type ProcessHandle = u64;

/// What installing needs of the system. The tests have one that does nothing.
trait System {
    /// Asks the user for the permission and starts the program. Returns `None` for the handle if there is
    /// none, although the program was started.
    fn start_elevated(&self, start: &Elevated) -> Result<Option<ProcessHandle>, UpdateError>;

    fn start(&self, program: &Path, arguments: &[OsString], folder: &Path) -> std::io::Result<()>;
}

/// See [`UpdateService::install`](super::UpdateService::install).
pub(super) fn install(update: &Downloaded) -> Result<(), UpdateError> {
    #[cfg(windows)]
    {
        let program =
            std::env::current_exe().map_err(|error| UpdateError::NotStarted(error.to_string()))?;
        hand_over(&windows::Windows, &program, std::process::id(), update)
    }
    #[cfg(not(windows))]
    {
        let _ = update;
        Err(UpdateError::NoInstaller)
    }
}

/// The first three steps. `process` is this one, and `program` its file.
#[cfg_attr(not(any(windows, test)), expect(dead_code))]
fn hand_over(
    system: &impl System,
    program: &Path,
    process: u32,
    update: &Downloaded,
) -> Result<(), UpdateError> {
    let not_started = |error: std::io::Error| UpdateError::NotStarted(error.to_string());
    let folder = update.path.parent().unwrap_or(Path::new("."));
    let helper = folder.join(HELPER);
    fs::copy(program, &helper).map_err(not_started)?;

    let mut arguments =
        OsString::from(format!("{INSTALL_ARGUMENT} {process} {} \"", update.sha256));
    arguments.push(&update.path);
    arguments.push("\"");
    let installer = system.start_elevated(&Elevated {
        program: helper.clone(),
        arguments,
        folder: folder.to_owned(),
    })?;

    // From here on, the update is on its way. Without the second copy, the user has to start the new version.
    if let Some(installer) = installer {
        let arguments = [
            RESTART_ARGUMENT.into(),
            installer.to_string().into(),
            program.into(),
        ];
        if let Err(error) = system.start(&helper, &arguments, folder) {
            eprintln!("RustyStudio will not start again after the update: {error}");
        }
    }
    Ok(())
}

/// Whether an exit code of `msiexec` means success. The last two only want a restart of the computer.
fn is_success(code: u32) -> bool {
    matches!(code, 0 | 3010 | 1641)
}

/// Why there was no update, for the exit code of the first copy.
pub fn describe_failure(code: u32) -> String {
    let reason = match code {
        INSTALL_USER_EXIT => "it was cancelled".to_owned(),
        INSTALL_ALREADY_RUNNING => "another program is being installed".into(),
        STILL_RUNNING => "RustyStudio did not close in time".into(),
        CHANGED => "the installer was changed after the download, or is gone".into(),
        NO_INSTALLER => "Windows Installer could not be started".into(),
        _ => format!("Windows Installer has reported the error {code}"),
    };
    format!("The update was not installed: {reason}. This is still the old version")
}

/// What to start after the installation, with its arguments. `program` is the one that has started the
/// update, and `installed` where the installer puts the new version. These differ if the old one was never
/// installed, or in another folder.
#[cfg_attr(not(any(windows, test)), expect(dead_code))]
fn next_program(
    code: u32,
    program: &Path,
    installed: Option<PathBuf>,
) -> Option<(PathBuf, Vec<OsString>)> {
    if is_success(code) {
        let installed = installed.filter(|installed| installed.is_file());
        return Some((installed.unwrap_or(program.to_owned()), Vec::new()));
    }
    // A second one would not help.
    if code == STILL_RUNNING {
        return None;
    }
    let arguments = vec![UPDATE_FAILED_ARGUMENT.into(), code.to_string().into()];
    Some((program.to_owned(), arguments))
}

/// The fourth step, with the arguments after [`INSTALL_ARGUMENT`]. Returns the code to exit with.
pub fn run_installer(arguments: &[OsString]) -> u32 {
    let parsed = match arguments {
        [process, sha256, installer] => {
            let process = process.to_str().and_then(|text| text.parse::<u32>().ok());
            process.zip(sha256.to_str()).zip(Some(installer))
        }
        _ => None,
    };
    let Some(((process, sha256), installer)) = parsed else {
        return WRONG_ARGUMENTS;
    };
    #[cfg(windows)]
    {
        windows::install_after(process, sha256, Path::new(installer))
    }
    #[cfg(not(windows))]
    {
        let _ = (process, sha256, installer);
        NO_INSTALLER
    }
}

/// The fifth step, with the arguments after [`RESTART_ARGUMENT`].
pub fn run_restart(arguments: &[OsString]) {
    let [installer, program] = arguments else {
        return;
    };
    let installer = installer.to_str().and_then(|text| text.parse().ok());
    let Some(installer): Option<ProcessHandle> = installer else {
        return;
    };
    #[cfg(windows)]
    windows::restart_after(installer, Path::new(program));
    #[cfg(not(windows))]
    let _ = (installer, program);
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_CANCELLED, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
        WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use super::super::download::hash;
    use super::*;

    pub(super) struct Windows;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    impl System for Windows {
        fn start_elevated(&self, start: &Elevated) -> Result<Option<ProcessHandle>, UpdateError> {
            let verb = wide(OsStr::new("runas"));
            let file = wide(start.program.as_os_str());
            let parameters = wide(&start.arguments);
            let folder = wide(start.folder.as_os_str());
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                // The process is needed, errors are shown in the window of the program, and this thread
                // may end at once.
                fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
                lpVerb: verb.as_ptr(),
                lpFile: file.as_ptr(),
                lpParameters: parameters.as_ptr(),
                lpDirectory: folder.as_ptr(),
                nShow: SW_SHOWNORMAL,
                ..Default::default()
            };
            // SAFETY: The texts end with 0 and live until the end of this function, and `info` has the size
            // that it claims. COM is initialized for this thread as the function wants it, and only
            // uninitialized if that has worked. The last error is read before anything else can change it.
            let (started, error) = unsafe {
                let flags = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
                let com = CoInitializeEx(std::ptr::null(), flags as u32);
                let started = ShellExecuteExW(&mut info) != 0;
                let error = io::Error::last_os_error();
                if com >= 0 {
                    CoUninitialize();
                }
                (started, error)
            };
            if !started {
                return Err(match error.raw_os_error() {
                    Some(code) if code as u32 == ERROR_CANCELLED => UpdateError::NotPermitted,
                    _ => UpdateError::NotStarted(error.to_string()),
                });
            }
            if info.hProcess.is_null() {
                return Ok(None);
            }
            // SAFETY: The handle is valid. It stays open until this process ends, which is soon.
            let inherited = unsafe {
                SetHandleInformation(info.hProcess, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            };
            Ok((inherited != 0).then_some(info.hProcess as ProcessHandle))
        }

        fn start(&self, program: &Path, arguments: &[OsString], folder: &Path) -> io::Result<()> {
            // Rust lets processes inherit all handles that are marked for it.
            let mut command = Command::new(program);
            command.args(arguments).current_dir(folder).spawn()?;
            Ok(())
        }
    }

    /// Waits for the end of a process. False if that does not come in time.
    fn has_ended(process: HANDLE, timeout: Duration) -> bool {
        let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: Fails if the handle is not valid.
        unsafe { WaitForSingleObject(process, milliseconds) == WAIT_OBJECT_0 }
    }

    pub(super) fn install_after(process: u32, sha256: &str, installer: &Path) -> u32 {
        // SAFETY: The handle is only used while it is open. Without one, the process has ended already.
        let has_ended = unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, process);
            handle.is_null() || {
                let has_ended = has_ended(handle, EXIT_TIMEOUT);
                CloseHandle(handle);
                has_ended
            }
        };
        if !has_ended {
            return STILL_RUNNING;
        }
        // Until this is closed, everybody can read the file, but nobody can write, replace or delete it.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(installer);
        let is_right = |file: &File| hash(file.try_clone()?).map(|hash| hash == sha256);
        let Ok(file) = file else {
            return CHANGED;
        };
        if !is_right(&file).unwrap_or(false) {
            return CHANGED;
        }
        let Some(system) = system_folder() else {
            return NO_INSTALLER;
        };
        // With the full path, because this has the rights of an administrator.
        let mut command = Command::new(system.join("msiexec.exe"));
        command.raw_arg(msiexec_arguments(installer));
        match command.status() {
            Ok(status) => status.code().map_or(NO_INSTALLER, |code| code as u32),
            Err(_) => NO_INSTALLER,
        }
    }

    pub(super) fn restart_after(installer: ProcessHandle, program: &Path) {
        let handle = installer as HANDLE;
        if !has_ended(handle, INSTALL_TIMEOUT) {
            return;
        }
        let mut code = NO_INSTALLER;
        // SAFETY: `code` is valid for writes. The process has ended.
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            // Unknown, so look for the new version, and be content with the old one.
            code = 0;
        }
        let installed = std::env::var_os("ProgramW6432").or(std::env::var_os("ProgramFiles"));
        let installed = installed.map(|folder| {
            let folder = PathBuf::from(folder).join("RustyStudio");
            folder.join("rustystudio.exe")
        });
        if let Some((program, arguments)) = next_program(code, program, installed) {
            let folder = program.parent().unwrap_or(Path::new("."));
            let _ = Windows.start(&program, &arguments, folder);
        }
    }

    /// Usually `C:\Windows\System32`.
    fn system_folder() -> Option<PathBuf> {
        let mut path = [0; 512];
        // SAFETY: The function writes at most as many characters as there is room for.
        let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
        let path = path.get(..length).filter(|path| !path.is_empty())?;
        Some(OsString::from_wide(path).into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nothing_is_installed_that_was_changed() {
            let folder = tempfile::tempdir().unwrap();
            let installer = folder.path().join("a.msi");
            // A process that has ended.
            let mut ended = Command::new(system_folder().unwrap().join("whoami.exe"));
            let mut ended = ended.stdout(std::process::Stdio::null()).spawn().unwrap();
            ended.wait().unwrap();
            let run = |sha256: &str| {
                run_installer(&[
                    ended.id().to_string().into(),
                    sha256.into(),
                    installer.clone().into(),
                ])
            };
            assert_eq!(run(&"0".repeat(64)), CHANGED);
            fs::write(&installer, "something else").unwrap();
            assert_eq!(run(&"0".repeat(64)), CHANGED);
        }

        #[test]
        fn a_process_that_goes_on_is_noticed() {
            let command = system_folder().unwrap().join("cmd.exe");
            let mut child = Command::new(command)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            // SAFETY: As in `install_after`.
            unsafe {
                let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, child.id());
                assert!(!has_ended(handle, Duration::from_millis(50)));
                child.kill().unwrap();
                child.wait().unwrap();
                assert!(has_ended(handle, Duration::from_secs(10)));
                CloseHandle(handle);
            }
        }

        #[test]
        fn windows_installer_is_where_it_is_looked_for() {
            assert!(system_folder().unwrap().join("msiexec.exe").is_file());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io;

    use super::*;

    /// Only takes note of what would be started.
    struct Spy {
        answer: Result<Option<ProcessHandle>, UpdateError>,
        elevated: RefCell<Vec<Elevated>>,
        started: RefCell<Vec<(PathBuf, Vec<OsString>)>>,
        can_start: bool,
    }

    impl Spy {
        fn new(answer: Result<Option<ProcessHandle>, UpdateError>) -> Self {
            Self {
                answer,
                elevated: RefCell::default(),
                started: RefCell::default(),
                can_start: true,
            }
        }
    }

    impl System for Spy {
        fn start_elevated(&self, start: &Elevated) -> Result<Option<ProcessHandle>, UpdateError> {
            self.elevated.borrow_mut().push(start.clone());
            self.answer.clone()
        }

        fn start(&self, program: &Path, arguments: &[OsString], _: &Path) -> io::Result<()> {
            let start = (program.to_owned(), arguments.to_vec());
            self.started.borrow_mut().push(start);
            match self.can_start {
                true => Ok(()),
                false => Err(io::ErrorKind::NotFound.into()),
            }
        }
    }

    /// A folder with a program and an installer.
    fn update() -> (tempfile::TempDir, PathBuf, Downloaded) {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("rustystudio.exe");
        fs::write(&program, "program").unwrap();
        let updates = folder.path().join("updates of Zoë");
        fs::create_dir(&updates).unwrap();
        let update = Downloaded {
            path: updates.join("a b.msi"),
            version: "0.5.0".into(),
            sha256: "ab".repeat(32),
            verified: true,
        };
        (folder, program, update)
    }

    #[test]
    fn windows_installer_gets_the_right_arguments() {
        let arguments = msiexec_arguments(Path::new(r"C:\Users\Zoë B\RustyStudio-0.5.0.msi"));
        let expected = r#"/i "C:\Users\Zoë B\RustyStudio-0.5.0.msi" /passive /norestart"#;
        assert_eq!(arguments, expected);
    }

    #[test]
    fn a_copy_of_the_program_takes_over() {
        let (_folder, program, update) = update();
        let system = Spy::new(Ok(Some(456)));
        assert_eq!(hand_over(&system, &program, 123, &update), Ok(()));

        let updates = update.path.parent().unwrap();
        let helper = updates.join(HELPER);
        assert_eq!(fs::read(&helper).unwrap(), b"program");
        let (sha256, installer) = (&update.sha256, update.path.display());
        let expected = Elevated {
            program: helper.clone(),
            arguments: format!("--install-update 123 {sha256} \"{installer}\"").into(),
            folder: updates.to_owned(),
        };
        assert_eq!(*system.elevated.borrow(), [expected]);
        let arguments = vec![
            "--restart-after-update".into(),
            "456".into(),
            program.into(),
        ];
        assert_eq!(*system.started.borrow(), [(helper, arguments)]);
    }

    #[test]
    fn without_permission_nothing_happens() {
        let reason = || UpdateError::NotStarted("oh".into());
        for error in [UpdateError::NotPermitted, reason()] {
            let (_folder, program, update) = update();
            let system = Spy::new(Err(error.clone()));
            assert_eq!(hand_over(&system, &program, 1, &update), Err(error.clone()));
            assert!(system.started.borrow().is_empty());
            assert!(error.to_string().contains("Nothing has changed"));
        }
        // The program cannot be copied, so the user is not even asked.
        let (_folder, program, update) = update();
        fs::remove_file(&program).unwrap();
        let system = Spy::new(Ok(None));
        let result = hand_over(&system, &program, 1, &update);
        assert!(matches!(result, Err(UpdateError::NotStarted(_))));
        assert!(system.elevated.borrow().is_empty());
    }

    #[test]
    fn an_update_goes_on_without_the_restart() {
        // The installer waits already, so the program has to end.
        let (_folder, program, update) = update();
        let system = Spy::new(Ok(None));
        assert_eq!(hand_over(&system, &program, 1, &update), Ok(()));
        assert!(system.started.borrow().is_empty());
        let system = Spy {
            can_start: false,
            ..Spy::new(Ok(Some(1)))
        };
        assert_eq!(hand_over(&system, &program, 1, &update), Ok(()));
    }

    #[test]
    fn the_right_version_starts_afterwards() {
        let (folder, program, _) = update();
        let installed = folder.path().join("installed.exe");
        let next = |code| next_program(code, &program, Some(installed.clone()));
        // Success, but the new version is somewhere else.
        assert_eq!(next(0), Some((program.clone(), Vec::new())));
        fs::write(&installed, "").unwrap();
        for code in [0, 3010, 1641] {
            assert_eq!(next(code), Some((installed.clone(), Vec::new())));
        }
        assert_eq!(
            next_program(0, &program, None),
            Some((program.clone(), Vec::new()))
        );
        // The old one is still there, and tells what has happened.
        for code in [INSTALL_USER_EXIT, 1603, CHANGED] {
            let arguments = vec!["--update-failed".into(), code.to_string().into()];
            assert_eq!(next(code), Some((program.clone(), arguments)));
            assert!(describe_failure(code).contains("not installed"));
        }
        assert_eq!(next(STILL_RUNNING), None);
    }

    #[test]
    fn wrong_arguments_do_nothing() {
        let wrong: [&[&str]; 4] = [
            &[],
            &["1", "ab"],
            &["x", "ab", "a.msi"],
            &["1", "a", "b", "c"],
        ];
        for arguments in wrong {
            let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
            assert_eq!(run_installer(&arguments), WRONG_ARGUMENTS);
        }
        run_restart(&[]);
        run_restart(&["x".into(), "a.exe".into()]);
    }
}

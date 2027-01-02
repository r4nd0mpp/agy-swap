use std::env;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use rustix::fs::{FlockOperation, fcntl_lock};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::process::{
    Pid, Signal, getpid, getppid, kill_process_group, set_parent_process_death_signal,
};

use crate::account::SavedLogin;
use crate::store::{Profile, ProfileSource, Store, private_dir};

#[derive(Debug)]
pub enum NativeFailure {
    Busy,
    Timeout,
    SavedSignIn,
}

impl std::fmt::Display for NativeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "busy with another agy invocation",
            Self::Timeout => "agy usage timed out",
            Self::SavedSignIn => {
                "saved agy sign-in needs attention. Sign in with `command agy`, then run `agyswap add`"
            }
        })
    }
}

impl std::error::Error for NativeFailure {}

fn executable() -> OsString {
    env::var_os("AGY_SWAP_BIN").unwrap_or_else(|| OsString::from("agy"))
}

struct NativeCommand<'a> {
    command: Command,
    name: &'a str,
}

impl<'a> NativeCommand<'a> {
    fn new(name: &'a str) -> Self {
        Self {
            command: Command::new(executable()),
            name,
        }
    }

    fn exec(mut self) -> Result<()> {
        let error = self.command.exec();
        Err(self.launch_error(error))
    }

    fn output_before(mut self, deadline: Instant) -> Result<Output> {
        ensure!(Instant::now() < deadline, NativeFailure::Timeout);
        // Files let us wait for the child without draining pipes, including
        // when a descendant keeps a redirected stream open.
        let stdout = tempfile::tempfile().context("creating agy usage stdout capture")?;
        let stderr = tempfile::tempfile().context("creating agy usage stderr capture")?;
        let parent = getpid();
        // SAFETY: These Linux syscalls and the OS error conversion do not
        // allocate. Checking the PID closes the race before signal setup.
        unsafe {
            self.command.pre_exec(move || {
                set_parent_process_death_signal(Some(Signal::KILL)).map_err(io::Error::from)?;
                if getppid() != Some(parent) {
                    return Err(io::Error::from(Errno::SRCH));
                }
                Ok(())
            });
        }
        let mut child = self
            .command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()
            .map_err(|error| self.launch_error(error))?;
        let wait = wait_until(&mut child, deadline);
        if let Ok(Some(status)) = wait {
            return Ok(Output {
                status,
                stdout: captured_bytes(&stdout, 1024 * 1024, "agy usage output exceeded 1 MiB")?,
                stderr: captured_bytes(&stderr, 1024 * 1024, "agy usage output exceeded 1 MiB")?,
            });
        }

        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        let _ = wait_until(&mut child, Instant::now() + Duration::from_millis(100));
        wait.context("waiting for agy usage")?;
        bail!(NativeFailure::Timeout)
    }

    fn launch_error(&self, error: io::Error) -> anyhow::Error {
        let program = self.command.get_program();
        if error.raw_os_error() == Some(Errno::BUSY.raw_os_error()) {
            return anyhow!(NativeFailure::Busy).context(format!("profile {:?}", self.name));
        }
        if error.raw_os_error() == Some(Errno::STALE.raw_os_error()) {
            return anyhow!(
                "saved agy sign-in changed during launch for profile {:?}. Retry the command",
                self.name
            );
        }
        anyhow::Error::new(error)
            .context(format!("launching {program:?} for profile {:?}", self.name))
    }
}

fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn captured_bytes(file: &File, limit: usize, oversized: &str) -> Result<Vec<u8>> {
    // Snapshot the length so a descendant continuing to write cannot extend
    // the read. Positional reads leave its file offset alone.
    let size = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
    ensure!(size <= limit, "{oversized}");
    let mut bytes = vec![0; size];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

fn command<'a>(store: &Store, profile: &'a Profile) -> Result<NativeCommand<'a>> {
    let name = profile.name.as_str();
    let mut native = NativeCommand::new(name);
    let directory = match &profile.source {
        ProfileSource::Isolated | ProfileSource::Saved { .. } => Some(store.profile_dir(name)?),
        ProfileSource::Linked => None,
    };
    let Some(directory) = directory else {
        return Ok(native);
    };
    let mut saved_login = None;
    isolate(&mut native.command, &directory, name)?;
    if let ProfileSource::Saved { email } = &profile.source {
        saved_login = Some(
            SavedLogin::validate(&directory.join("home"), email)
                .context(NativeFailure::SavedSignIn)?,
        );
    }
    if store.needs_shared_session_link(&directory)? {
        match lock_profile(&directory, name) {
            Ok(_migration_lock) => {
                store.link_shared_sessions(&directory)?;
            }
            Err(error)
                if error
                    .downcast_ref::<NativeFailure>()
                    .is_some_and(|failure| matches!(failure, NativeFailure::Busy))
                    && !store.needs_shared_dir_link(&directory)? =>
            {
                // Another agy session on this profile is active and may have
                // atomically replaced a shared config file (e.g. settings.json).
                // Shared directories are already linked, so defer re-linking
                // the file until no sessions are active on this profile.
            }
            Err(error) => return Err(error),
        }
    }

    let lock = open_session_lock(&directory.join("session.lock"))
        .with_context(|| format!("opening lock for profile {name:?}"))?;
    attach_session_lock(&mut native.command, lock, saved_login);
    Ok(native)
}

fn attach_session_lock(command: &mut Command, lock: File, saved_login: Option<SavedLogin>) {
    // SAFETY: The hook uses async-signal-safe filesystem calls and converts
    // raw errno values without allocating. The shared lock stays open through
    // exec and belongs to agy, allowing concurrent agy sessions on the same
    // profile while blocking mutating operations like `add` or `rename`. Its
    // children cannot inherit the lock.
    unsafe {
        command.pre_exec(move || {
            fcntl_lock(&lock, FlockOperation::NonBlockingLockShared).map_err(|error| {
                // Reserve EBUSY for contention so an exec permission error
                // (EACCES) still gets its original diagnostic.
                io::Error::from(match error {
                    Errno::AGAIN | Errno::ACCESS => Errno::BUSY,
                    error => error,
                })
            })?;
            if let Some(login) = &saved_login {
                login.check_unchanged()?;
            }
            fcntl_setfd(&lock, FdFlags::empty()).map_err(io::Error::from)
        });
    }
}

fn open_session_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

pub fn lock_profile(directory: &Path, name: &str) -> Result<File> {
    let lock = open_session_lock(&directory.join("session.lock"))
        .with_context(|| format!("opening lock for profile {name:?}"))?;
    match fcntl_lock(&lock, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(lock),
        Err(Errno::AGAIN | Errno::ACCESS) => {
            return Err(anyhow!(NativeFailure::Busy).context(format!("profile {name:?}")));
        }
        Err(error) => Err(error).context("locking agy profile"),
    }
}

fn isolate(command: &mut Command, profile: &Path, name: &str) -> Result<()> {
    for (var, subdirectory) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
    ] {
        let directory = profile.join(subdirectory);
        private_dir(&directory)?;
        command.env(var, directory);
    }

    // /dev/null cannot contain a Unix socket. This prevents Linux desktop
    // keyring access and lets agy use its profile-local file fallback.
    command.env(
        "DBUS_SESSION_BUS_ADDRESS",
        format!("unix:path=/dev/null/agy-swap-{}-{name}", std::process::id()),
    );

    for var in [
        "ANTIGRAVITY_GEMINI_DIR",
        "ANTIGRAVITY_APP_DATA_DIR",
        "ANTIGRAVITY_SIDECAR_APP_DATA_DIR",
        "JETSKI_APP_DATA_DIR",
        "AGY_ADC_AUTH",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "JETSKI_OAUTH_TOKEN",
    ] {
        command.env_remove(var);
    }
    Ok(())
}

pub fn run(store: &Store, profile: &Profile, args: Vec<OsString>) -> Result<()> {
    let mut native = command(store, profile)?;
    native.command.args(args);
    native.exec()
}

pub fn run_plain(args: Vec<OsString>) -> Result<()> {
    let mut native = NativeCommand::new("plain agy");
    native.command.args(args);
    native.exec()
}

pub fn usage_before(store: &Store, profile: &Profile, deadline: Instant) -> Result<Output> {
    let mut native = command(store, profile)?;
    native.command.args(["usage", "--json"]);
    native.output_before(deadline)
}

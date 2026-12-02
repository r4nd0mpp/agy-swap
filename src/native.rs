use std::env;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use rustix::fs::{FlockOperation, fcntl_lock};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::process::{
    Pid, Signal, getpid, getppid, kill_process_group, set_parent_process_death_signal,
};

use crate::store::{Store, private_dir};

pub struct NativeCommand<'a> {
    command: Command,
    name: &'a str,
}

impl NativeCommand<'_> {
    pub fn exec(mut self) -> Result<()> {
        let error = self.command.exec();
        Err(self.launch_error(error))
    }

    pub fn status(mut self) -> Result<ExitStatus> {
        self.command
            .stdin(Stdio::null())
            .status()
            .map_err(|error| self.launch_error(error))
    }

    pub fn output(mut self) -> Result<Output> {
        self.command
            .output()
            .map_err(|error| self.launch_error(error))
    }

    pub fn output_before(mut self, deadline: Instant) -> Result<Output> {
        ensure!(Instant::now() < deadline, "agy usage timed out");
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
                stdout: captured_bytes(&stdout)?,
                stderr: captured_bytes(&stderr)?,
            });
        }

        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        let _ = wait_until(&mut child, Instant::now() + Duration::from_millis(100));
        wait.context("waiting for agy usage")?;
        bail!("agy usage timed out")
    }

    fn launch_error(&self, error: io::Error) -> anyhow::Error {
        if error.raw_os_error() == Some(Errno::BUSY.raw_os_error()) {
            return anyhow!(
                "profile {:?} is busy with another agy invocation",
                self.name
            );
        }
        anyhow::Error::new(error).context(format!(
            "launching {:?} for profile {:?}",
            self.command.get_program(),
            self.name
        ))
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

fn captured_bytes(file: &File) -> Result<Vec<u8>> {
    const CAPTURE_LIMIT: usize = 1024 * 1024;
    // Snapshot the length so a descendant continuing to write cannot extend
    // the read. Positional reads leave its file offset alone.
    let size = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
    ensure!(size <= CAPTURE_LIMIT, "agy usage output exceeded 1 MiB");
    let mut bytes = vec![0; size];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

fn command<'a>(store: &Store, name: &'a str) -> Result<NativeCommand<'a>> {
    let program = env::var_os("AGY_SWAP_BIN").unwrap_or_else(|| OsString::from("agy"));
    let mut command = Command::new(program);
    let profile = store.profile_dir(name)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(profile.join("session.lock"))
        .with_context(|| format!("opening lock for profile {name:?}"))?;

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
    // SAFETY: The hook calls only async-signal-safe fcntl operations and
    // converts raw errno values without allocating. The File stays open until
    // exec. The resulting lock belongs to agy and its children cannot inherit it.
    unsafe {
        command.pre_exec(move || {
            fcntl_lock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
                // Reserve EBUSY for contention so an exec permission error
                // (EACCES) still gets its original diagnostic.
                io::Error::from(match error {
                    Errno::AGAIN | Errno::ACCESS => Errno::BUSY,
                    error => error,
                })
            })?;
            fcntl_setfd(&lock, FdFlags::empty()).map_err(io::Error::from)
        });
    }
    Ok(NativeCommand { command, name })
}

pub fn run(store: &Store, name: &str, args: Vec<OsString>) -> Result<()> {
    let mut native = command(store, name)?;
    native.command.args(args);
    native.exec()
}

pub fn usage<'a>(store: &Store, name: &'a str, json: bool) -> Result<NativeCommand<'a>> {
    let mut native = command(store, name)?;
    native.command.arg("usage");
    if json {
        native.command.arg("--json");
    }
    Ok(native)
}

mod account;
mod keyring;
mod native;
mod quota;
mod store;
mod update;

use std::ffi::OsString;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};

use crate::store::{Profile, ProfileSource, SaveOutcome, Store};

#[derive(Parser)]
#[command(version, about, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Save or refresh the current native agy sign-in.
    Add,
    /// Select a profile by its number in `agyswap list`.
    ///
    /// Open the selected profile with `agy` after running `install.sh`.
    Use {
        #[arg(value_parser = parse_profile_number, allow_negative_numbers = true)]
        number: NonZeroUsize,
    },
    /// Select a profile by its number in `agyswap list`.
    ///
    /// Open the selected profile with `agy` after running `install.sh`.
    Switch {
        #[arg(value_parser = parse_profile_number, allow_negative_numbers = true)]
        number: NonZeroUsize,
    },
    /// List profiles, their account and rotation status, and quota.
    List,
    /// Print the currently selected profile alias (or email with `--email`).
    Current {
        /// Print the saved account email instead of the profile alias when available.
        #[arg(long)]
        email: bool,
    },
    /// Rename a profile alias by its number in `agyswap list`.
    Rename {
        #[arg(value_parser = parse_profile_number, allow_negative_numbers = true)]
        number: NonZeroUsize,
        alias: String,
    },
    /// Unregister a profile by list number and keep its local data.
    ///
    /// Type the displayed profile alias on stdin to confirm.
    Rm {
        #[arg(value_parser = parse_profile_number, allow_negative_numbers = true)]
        number: NonZeroUsize,
    },
    /// Configure launch-time rotation or select the profile with the most usable quota.
    Smart {
        #[command(subcommand)]
        action: SmartAction,
    },
    /// Show the installed agyswap version.
    Version,
    /// Update agyswap from GitHub and refresh shell integration.
    Update {
        /// Check whether a newer version is available without installing.
        #[arg(long)]
        check: bool,
        /// Reinstall even if the latest version is already installed.
        #[arg(long)]
        force: bool,
    },
    #[command(hide = true)]
    ShellLaunch {
        #[arg(last = true, value_name = "AGY_ARGS")]
        args: Vec<OsString>,
    },
}

#[derive(Subcommand)]
enum SmartAction {
    /// Enable launch-time rotation, or disable it with `off`.
    Auto {
        #[arg(value_enum, value_name = "OFF")]
        mode: Option<SmartAutoMode>,
    },
    /// Select the enabled profile with the most usable quota now.
    Switch,
}

#[derive(Clone, ValueEnum)]
enum SmartAutoMode {
    Off,
}

fn parse_profile_number(value: &str) -> Result<NonZeroUsize, &'static str> {
    value
        .parse()
        .map_err(|_| "expected a positive integer. Use `agyswap list` to see profile numbers")
}

fn report_selection(name: &str) {
    println!("Selected profile: {name}");
}

fn confirm_removal(number: NonZeroUsize, profile: &Profile) -> Result<()> {
    {
        let mut stderr = io::stderr().lock();
        let alias = &profile.name;
        write!(stderr, "Unregister profile {number} ({alias}")?;
        if let ProfileSource::Saved { email } = &profile.source {
            write!(stderr, ", {email}")?;
        }
        writeln!(stderr, ")? Type the alias {alias:?} to confirm:")?;
        stderr.flush()?;
    }
    let mut confirmation = String::new();
    io::stdin()
        .read_line(&mut confirmation)
        .context("reading profile alias confirmation")?;
    let alias = confirmation
        .strip_suffix("\r\n")
        .or_else(|| confirmation.strip_suffix('\n'))
        .unwrap_or(&confirmation);
    ensure!(
        alias == profile.name,
        "profile alias did not match. Removal cancelled"
    );
    Ok(())
}

fn execute(cli: Cli) -> Result<ExitCode> {
    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        return Ok(ExitCode::SUCCESS);
    };
    match command {
        Action::Version => {
            println!("agyswap {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        Action::Update { check, force } => {
            update::run(check, force)?;
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }
    let store = Store::from_env()?;
    match command {
        Action::Version | Action::Update { .. } => unreachable!(),
        Action::Add => {
            let (name, email, outcome) = store.save_account()?;
            match outcome {
                SaveOutcome::Added => println!("Saved {email} as profile {name:?}."),
                SaveOutcome::Refreshed => println!("Refreshed {email} in profile {name:?}."),
                SaveOutcome::Reenabled => {
                    println!("Refreshed {email} in profile {name:?} and enabled it for rotation.");
                }
            }
        }
        Action::List => quota::list(&store)?,
        Action::Current { email } => {
            let registry = store.read()?;
            if let Some(active) = registry.active() {
                let profile = registry.resolve(Some(active))?;
                if email && let ProfileSource::Saved { email } = &profile.source {
                    println!("{email}");
                } else {
                    println!("{}", profile.name);
                }
            }
        }
        Action::Rename { number, alias } => {
            let (old, new) = store.rename_profile(number, &alias)?;
            println!("Renamed profile {old:?} to {new:?}.");
        }
        Action::Use { number } | Action::Switch { number } => {
            let registry = store.update(|registry| registry.select_number(number))?;
            report_selection(registry.require_active()?);
        }
        Action::ShellLaunch { args } => {
            let registry = store.read()?;
            let registry = if registry.active().is_some() && registry.smart_auto() == Some(true) {
                quota::preflight(&store, registry)?
            } else {
                registry
            };
            if let Some(name) = registry.active() {
                native::run(&store, registry.resolve(Some(name))?, args)?;
            } else {
                native::run_plain(&store, args)?;
            }
        }
        Action::Rm { number } => {
            let snapshot = store.read()?;
            let target = snapshot.profile_at(number)?;
            confirm_removal(number, target)?;
            let (name, registry, sync_error) = store.remove_profile(number, target)?;
            println!("Unregistered profile {name:?}. Its local data was kept.");
            if let Some(selected) = registry.active() {
                report_selection(selected);
            } else {
                println!("No profile is selected.");
            }
            if let Some(error) = sync_error {
                eprintln!(
                    "agyswap: warning: the profile was removed, but syncing the registry directory failed ({error}). Run `agyswap list` before retrying `rm` because row numbers changed."
                );
            }
        }
        Action::Smart { action } => match action {
            SmartAction::Auto { mode } => {
                let enabled = mode.is_none();
                store.update(|registry| registry.set_smart_auto(enabled))?;
                if enabled {
                    println!("Automatic profile rotation at launch is on.");
                } else {
                    println!("Automatic profile rotation at launch is off.");
                }
            }
            SmartAction::Switch => quota::smart_switch(&store)?,
        },
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match execute(Cli::parse()) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("agyswap: {error:#}");
            ExitCode::FAILURE
        }
    }
}

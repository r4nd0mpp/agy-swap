mod account;
mod keyring;
mod native;
mod quota;
mod store;

use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::process::ExitCode;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};

use crate::store::Store;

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
    /// Unregister a profile by list number and keep its local data.
    Rm {
        #[arg(value_parser = parse_profile_number, allow_negative_numbers = true)]
        number: NonZeroUsize,
    },
    /// Configure launch-time rotation or select the profile with the most usable quota.
    Smart {
        #[command(subcommand)]
        action: SmartAction,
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

fn execute(cli: Cli) -> Result<ExitCode> {
    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        return Ok(ExitCode::SUCCESS);
    };
    let store = Store::from_env()?;
    match command {
        Action::Add => {
            let (name, email, added) = store.save_account()?;
            if added {
                println!("Saved {email} as profile {name:?}.");
            } else {
                println!("Refreshed {email} in profile {name:?}.");
            }
        }
        Action::List => quota::list(&store)?,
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
            let (name, registry, sync_error) = store.remove_profile(number)?;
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

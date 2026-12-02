mod native;
mod quota;
mod store;

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand, value_parser};

use crate::store::Store;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Skip automatic quota checks before a default launch.
    #[arg(long, global = true)]
    no_auto: bool,

    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Register a profile.
    Add { name: String },
    /// Open agy to sign in interactively, registering the profile if needed.
    Login { name: String },
    /// List registered profiles and their rotation state.
    List,
    /// Show the profile selected for future launches.
    Status,
    /// Select a profile or rotate to the next enabled profile.
    Switch { name: Option<String> },
    /// Launch agy as the named or selected profile.
    Run {
        name: Option<String>,
        #[arg(last = true, value_name = "AGY_ARGS")]
        args: Vec<OsString>,
    },
    /// Unregister a profile and preserve its local data.
    Remove { name: String },
    /// Include a profile in rotation.
    Enable { name: String },
    /// Exclude a profile from rotation.
    Disable { name: String },
    /// Show official agy quota for the named or selected profile.
    Usage {
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Display official agy quota for every registered profile.
    Watch {
        #[arg(long, value_name = "SECONDS", default_value_t = 300, value_parser = value_parser!(u64).range(1..))]
        interval: u64,
        #[arg(long)]
        once: bool,
    },
    /// Select a healthier profile when the selected profile reaches its quota threshold.
    Auto {
        #[arg(long, value_name = "USED_PERCENT", default_value_t = quota::DEFAULT_THRESHOLD, value_parser = parse_threshold)]
        threshold: f64,
        #[arg(long, value_name = "SECONDS", default_value_t = 300, value_parser = value_parser!(u64).range(1..))]
        interval: u64,
        #[arg(long)]
        once: bool,
        #[arg(long)]
        dry_run: bool,
    },
}

fn parse_threshold(value: &str) -> Result<f64, &'static str> {
    match value.parse::<f64>() {
        Ok(percent) if percent > 0.0 && percent <= 100.0 => Ok(percent),
        _ => Err("expected a percentage greater than 0 and at most 100"),
    }
}

fn run(store: &Store, name: Option<&str>, no_auto: bool, args: Vec<OsString>) -> Result<()> {
    let registry = if name.is_none() && !no_auto {
        quota::preflight(store)?
    } else {
        store.read()?
    };
    native::run(store, registry.resolve(name)?, args)
}

fn execute(cli: Cli) -> Result<ExitCode> {
    let store = Store::from_env()?;
    match cli.command {
        None => run(&store, None, cli.no_auto, Vec::new())?,
        Some(Action::Add { name }) => {
            store.register(&name, false)?;
            println!("Registered profile {name:?}.");
        }
        Some(Action::Login { name }) => {
            store.register(&name, true)?;
            native::run(&store, &name, Vec::new())?;
        }
        Some(Action::List) => {
            let registry = store.read()?;
            if registry.profiles().is_empty() {
                println!("No profiles are registered. Use `agyswap login <name>` to get started.");
            }
            for profile in registry.profiles() {
                let selected = if registry.active() == Some(profile.name.as_str()) {
                    "*"
                } else {
                    " "
                };
                let rotation = if profile.enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                println!("{selected} {}\t{rotation}", profile.name);
            }
        }
        Some(Action::Status) => {
            if let Some(name) = store.read()?.active() {
                println!("Selected profile: {name}");
            } else {
                println!("No profile is selected. Use `agyswap login <name>` to get started.");
            }
        }
        Some(Action::Switch { name }) => {
            let registry = store.update(|registry| registry.select(name.as_deref()))?;
            println!("Selected profile: {}", registry.require_active()?);
        }
        Some(Action::Run { name, args }) => {
            run(&store, name.as_deref(), cli.no_auto, args)?;
        }
        Some(Action::Remove { name }) => {
            let registry = store.update(|registry| registry.remove(&name))?;
            println!("Unregistered profile {name:?}. Its local data was kept.");
            if let Some(selected) = registry.active() {
                println!("Selected profile: {selected}");
            } else {
                println!("No profile is selected.");
            }
        }
        Some(Action::Enable { name }) => {
            store.update(|registry| registry.set_enabled(&name, true))?;
            println!("Enabled rotation for profile {name:?}.");
        }
        Some(Action::Disable { name }) => {
            store.update(|registry| registry.set_enabled(&name, false))?;
            println!("Disabled rotation for profile {name:?}.");
        }
        Some(Action::Usage { name, json }) => {
            let registry = store.read()?;
            let name = registry.resolve(name.as_deref())?;
            native::usage(&store, name, json)?.exec()?;
        }
        Some(Action::Watch { interval, once }) => {
            return quota::watch(&store, Duration::from_secs(interval), once);
        }
        Some(Action::Auto {
            threshold,
            interval,
            once,
            dry_run,
        }) => {
            quota::rotate(
                &store,
                threshold,
                Duration::from_secs(interval),
                once,
                dry_run,
            )?;
        }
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

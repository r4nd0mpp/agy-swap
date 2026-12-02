use std::collections::HashSet;
use std::io::{self, Write};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;

use crate::native;
use crate::store::{Registry, Store};

pub const DEFAULT_THRESHOLD: f64 = 100.0;
const PREFLIGHT_BUDGET: Duration = Duration::from_secs(10);

pub fn watch(store: &Store, interval: Duration, once: bool) -> Result<ExitCode> {
    loop {
        let registry = store.read()?;
        registry.require_active()?;
        let mut failed = false;
        for (index, profile) in registry.profiles().iter().enumerate() {
            let name = &profile.name;
            if index > 0 {
                println!();
            }
            if registry.active() == Some(name) {
                println!("== {name} (selected) ==");
            } else {
                println!("== {name} ==");
            }
            io::stdout().flush()?;
            let result = native::usage(store, name, false).and_then(|command| command.status());
            match result {
                Ok(status) if status.success() => {}
                Ok(status) => {
                    failed = true;
                    eprintln!("agyswap: usage for {name:?} failed: {status}");
                }
                Err(error) => {
                    failed = true;
                    eprintln!("agyswap: usage for {name:?} failed: {error:#}");
                }
            }
        }
        if once {
            return Ok(if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            });
        }
        println!();
        thread::sleep(interval);
    }
}

pub fn preflight(store: &Store) -> Result<Registry> {
    let registry = store.read()?;
    let current = registry.require_active()?;
    let deadline = Instant::now() + PREFLIGHT_BUDGET;
    match decide(store, &registry, current, DEFAULT_THRESHOLD, Some(deadline)) {
        Ok(Decision::NoAlternate) => return Ok(registry),
        Ok(Decision::Healthy(_)) => {}
        Ok(Decision::NoCandidate) => {
            eprintln!("agyswap: no comparable profile is below the usage threshold.");
        }
        Ok(Decision::Switch { target, .. }) => {
            let mut switched = false;
            let result = store.try_update(|latest| {
                switched = latest.rotate_if_selected(&registry, target)?;
                Ok(switched)
            });
            match result {
                Ok(Some(latest)) => {
                    if switched {
                        eprintln!(
                            "agyswap: switched from {current:?} to {target:?} before launch."
                        );
                    }
                    return Ok(latest);
                }
                Ok(None) => {
                    eprintln!("agyswap: profile registry is busy, skipping automatic selection.");
                }
                Err(error) => eprintln!("agyswap: could not save automatic selection: {error:#}"),
            }
        }
        Err(error) => eprintln!("agyswap: {error:#}"),
    }
    // Even when no swap was possible, the selection may have changed during usage.
    store.read()
}

pub fn rotate(
    store: &Store,
    threshold: f64,
    interval: Duration,
    once: bool,
    dry_run: bool,
) -> Result<()> {
    loop {
        let registry = store.read()?;
        let current = registry.require_active()?;
        let result = rotate_once(store, &registry, current, threshold, dry_run);
        if once {
            return result;
        }
        if let Err(error) = result {
            eprintln!("agyswap: {error:#}");
        }
        thread::sleep(interval);
    }
}

fn rotate_once(
    store: &Store,
    registry: &Registry,
    current: &str,
    threshold: f64,
    dry_run: bool,
) -> Result<()> {
    match decide(store, registry, current, threshold, None)? {
        Decision::Healthy(used) => {
            println!("Profile {current:?} is below the usage threshold ({used:.1}% used).");
        }
        Decision::NoAlternate | Decision::NoCandidate => {
            println!("No comparable profile is below the usage threshold.");
        }
        Decision::Switch {
            target,
            current_used,
            target_used,
        } if dry_run => println!(
            "Would select profile {target:?} ({target_used:.1}% used) instead of {current:?} ({current_used:.1}% used)."
        ),
        Decision::Switch { target, .. } => {
            let mut switched = false;
            store.update(|latest| {
                switched = latest.rotate_if_selected(registry, target)?;
                Ok(switched)
            })?;
            if switched {
                println!("Selected profile: {target}");
            } else {
                println!(
                    "Skipped rotation because the selected profile or target eligibility changed during the quota check."
                );
            }
        }
    }
    Ok(())
}

enum Decision<'a> {
    NoAlternate,
    Healthy(f64),
    NoCandidate,
    Switch {
        target: &'a str,
        current_used: f64,
        target_used: f64,
    },
}

fn decide<'a>(
    store: &Store,
    registry: &'a Registry,
    current: &str,
    threshold: f64,
    deadline: Option<Instant>,
) -> Result<Decision<'a>> {
    let mut candidates = registry.rotation_candidates(current)?.peekable();
    if deadline.is_some() && candidates.peek().is_none() {
        return Ok(Decision::NoAlternate);
    }

    let limit = (100.0 - threshold) / 100.0;
    let below_threshold = |remaining: f64| {
        // Compare against exact zero at full exhaustion. Other decimal
        // percentages can introduce roundoff during conversion.
        remaining - limit > if limit == 0.0 { 0.0 } else { f64::EPSILON }
    };
    let active = query(store, current, deadline)?;
    if below_threshold(active.minimum) {
        return Ok(Decision::Healthy(used(active.minimum)));
    }

    let mut failed = false;
    for name in candidates {
        let candidate = match query(store, name, deadline) {
            Ok(quota) => quota,
            Err(error) => {
                failed = true;
                eprintln!("agyswap: {error:#}");
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    break;
                }
                continue;
            }
        };
        if !active.comparable(&candidate) {
            eprintln!(
                "agyswap: skipping {name:?} because its quota bucket IDs differ from {current:?}"
            );
            continue;
        }
        if below_threshold(candidate.minimum) {
            return Ok(Decision::Switch {
                target: name,
                current_used: used(active.minimum),
                target_used: used(candidate.minimum),
            });
        }
    }

    ensure!(
        !failed,
        "quota checks failed and found no comparable profile below the usage threshold"
    );
    Ok(Decision::NoCandidate)
}

fn used(remaining: f64) -> f64 {
    (1.0 - remaining) * 100.0
}

fn query(store: &Store, name: &str, deadline: Option<Instant>) -> Result<Quota> {
    fetch(store, name, deadline).with_context(|| format!("checking quota for profile {name:?}"))
}

fn fetch(store: &Store, name: &str, deadline: Option<Instant>) -> Result<Quota> {
    let command = native::usage(store, name, true)?;
    let output = match deadline {
        Some(deadline) => command.output_before(deadline)?,
        None => command.output()?,
    };
    if !output.status.success() {
        let detail = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        bail!(
            "agy usage failed ({}): {}",
            output.status,
            String::from_utf8_lossy(detail).trim()
        );
    }
    parse_quota(&output.stdout)
}

struct Quota {
    buckets: HashSet<String>,
    minimum: f64,
}

impl Quota {
    fn comparable(&self, other: &Self) -> bool {
        self.buckets == other.buckets
    }
}

#[derive(Deserialize)]
struct Envelope {
    status: String,
    command: Report,
}

#[derive(Deserialize)]
struct Report {
    name: String,
    data: Usage,
}

#[derive(Deserialize)]
struct Usage {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    buckets: Vec<Bucket>,
}

#[derive(Deserialize)]
struct Bucket {
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    id: Value,
    #[serde(default)]
    remaining_fraction: Value,
}

fn parse_quota(bytes: &[u8]) -> Result<Quota> {
    let response: Envelope =
        serde_json::from_slice(bytes).context("reading native agy usage JSON")?;
    ensure!(
        response.status == "SUCCESS" && response.command.name == "usage",
        "agy usage did not return a successful usage report"
    );
    let mut buckets = HashSet::new();
    let mut minimum = 1.0_f64;
    for bucket in response
        .command
        .data
        .groups
        .into_iter()
        .flat_map(|group| group.buckets)
    {
        if bucket.disabled {
            continue;
        }
        let id = match bucket.id {
            Value::String(id) if !id.is_empty() => id,
            _ => bail!("agy usage returned a bucket with no ID"),
        };
        let remaining = bucket
            .remaining_fraction
            .as_f64()
            .filter(|fraction| (0.0..=1.0).contains(fraction))
            .with_context(|| format!("agy usage bucket {id:?} has no valid remaining fraction"))?;
        minimum = minimum.min(remaining);
        ensure!(
            buckets.insert(id),
            "agy usage returned duplicate bucket IDs"
        );
    }
    ensure!(
        !buckets.is_empty(),
        "agy usage returned no measured quota buckets"
    );
    Ok(Quota { buckets, minimum })
}

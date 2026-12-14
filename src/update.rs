use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

const DEFAULT_REPO: &str = "https://github.com/r4nd0mpp/agy-swap.git";

pub fn run(check_only: bool, force: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    let repo = env::var_os("AGY_SWAP_REPO").unwrap_or_else(|| OsString::from(DEFAULT_REPO));

    let scratch = tempfile::tempdir().context("creating temporary directory for update")?;
    let checkout = scratch.path().join("agy-swap");

    let mut clone = Command::new("git");
    clone.args(["clone", "--depth", "1", "--quiet", "--"]);
    clone.arg(&repo);
    clone.arg(&checkout);
    let output = clone
        .output()
        .context("running git to fetch the latest agyswap source")?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        bail!("git clone failed ({}): {}", output.status, detail.trim());
    }

    let latest = read_package_version(&checkout.join("Cargo.toml"))?;
    if check_only {
        if latest == current {
            println!("agyswap {current} is up to date.");
        } else {
            println!("agyswap {current} -> {latest} available. Run `agyswap update` to install.");
        }
        return Ok(());
    }

    if latest == current && !force {
        println!(
            "agyswap {current} is already up to date. Use `agyswap update --force` to reinstall."
        );
        return Ok(());
    }

    println!("Updating agyswap {current} -> {latest}...");
    let installer = checkout.join("install.sh");
    ensure!(
        installer.is_file(),
        "cloned repository is missing install.sh"
    );

    let status = Command::new("sh")
        .arg(&installer)
        .status()
        .context("running install.sh to install updated agyswap")?;
    ensure!(status.success(), "install.sh failed ({status})");
    Ok(())
}

fn read_package_version(cargo_toml: &Path) -> Result<String> {
    let text = fs::read_to_string(cargo_toml)
        .with_context(|| format!("reading {}", cargo_toml.display()))?;
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some(rest) = rest.trim_start().strip_prefix('=')
        {
            let value = rest.trim().trim_matches('"');
            if !value.is_empty() {
                return Ok(value.to_owned());
            }
        }
    }
    bail!(
        "could not find [package] version in {}",
        cargo_toml.display()
    )
}

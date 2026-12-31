use std::cmp::Ordering;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

const DEFAULT_REPO: &str = "https://github.com/r4nd0mpp/agy-swap.git";
const DEFAULT_RELEASE_API: &str = "https://api.github.com/repos/r4nd0mpp/agy-swap/releases/latest";

pub fn run(check_only: bool, force: bool) -> Result<()> {
    let current_str = env!("CARGO_PKG_VERSION");
    let current = parse_semver(current_str)?;
    let custom_repo = env::var_os("AGY_SWAP_REPO");

    // Try fast prebuilt GitHub Release path when using the default repository.
    if custom_repo.is_none()
        && let Ok(handled) = try_release_update(current, current_str, check_only, force)
        && handled
    {
        return Ok(());
    }

    let repo = custom_repo.unwrap_or_else(|| OsString::from(DEFAULT_REPO));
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

    let latest_str = read_package_version(&checkout.join("Cargo.toml"))?;
    let latest = parse_semver(&latest_str)?;
    if !should_install(current, current_str, latest, &latest_str, check_only, force) {
        return Ok(());
    }

    println!("Updating agyswap {current_str} -> {latest_str} from source...");
    let installer = checkout.join("install.sh");
    ensure!(
        installer.is_file(),
        "cloned repository is missing install.sh"
    );

    let status = Command::new("sh")
        .env("AGY_SWAP_FROM_SOURCE", "1")
        .arg(&installer)
        .status()
        .context("running install.sh to install updated agyswap")?;
    ensure!(status.success(), "install.sh failed ({status})");
    Ok(())
}

fn should_install(
    current: (u64, u64, u64),
    current_str: &str,
    latest: (u64, u64, u64),
    latest_str: &str,
    check_only: bool,
    force: bool,
) -> bool {
    match latest.cmp(&current) {
        Ordering::Greater => {
            if check_only {
                println!(
                    "agyswap {current_str} -> {latest_str} available. Run `agyswap update` to install."
                );
                false
            } else {
                true
            }
        }
        Ordering::Equal => {
            if check_only {
                println!("agyswap {current_str} is up to date.");
                false
            } else if force {
                true
            } else {
                println!(
                    "agyswap {current_str} is already up to date. Use `agyswap update --force` to reinstall."
                );
                false
            }
        }
        Ordering::Less => {
            if check_only {
                println!("agyswap {current_str} is newer than latest release ({latest_str}).");
                false
            } else if force {
                true
            } else {
                println!(
                    "agyswap {current_str} is newer than latest release ({latest_str}). Use `agyswap update --force` to reinstall."
                );
                false
            }
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

fn try_release_update(
    current: (u64, u64, u64),
    current_str: &str,
    check_only: bool,
    force: bool,
) -> Result<bool> {
    let target = match env::consts::ARCH {
        "x86_64" => "x86_64-unknown-linux-gnu",
        "aarch64" => "aarch64-unknown-linux-gnu",
        _ => return Ok(false),
    };

    let api_url = env::var("AGY_SWAP_RELEASE_API").unwrap_or_else(|_| DEFAULT_RELEASE_API.into());
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: agyswap",
            &api_url,
        ])
        .output()?;
    if !output.status.success() {
        return Ok(false);
    }

    let release: Release = serde_json::from_slice(&output.stdout)?;
    let latest_str = release.tag_name.trim_start_matches('v');
    let latest = parse_semver(latest_str)?;

    if !should_install(current, current_str, latest, latest_str, check_only, force) {
        return Ok(true);
    }

    let tarball_name = format!("agyswap-{target}.tar.gz");
    let Some(tarball_asset) = release.assets.iter().find(|a| a.name == tarball_name) else {
        return Ok(false);
    };
    let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") else {
        return Ok(false);
    };

    let scratch = tempfile::tempdir()?;
    let tarball_path = scratch.path().join(&tarball_name);
    let sums_path = scratch.path().join("SHA256SUMS.txt");

    println!("Downloading agyswap {latest_str} ({target})...");
    for (url, dest) in [
        (&tarball_asset.browser_download_url, &tarball_path),
        (&sums_asset.browser_download_url, &sums_path),
    ] {
        let status = Command::new("curl")
            .args(["-fsSL", "--connect-timeout", "5", "--max-time", "60", "-o"])
            .arg(dest)
            .arg(url)
            .status()?;
        if !status.success() {
            return Ok(false);
        }
    }

    // Verify SHA-256 checksum for the downloaded tarball.
    let sums = fs::read_to_string(&sums_path)?;
    let expected_line = sums
        .lines()
        .find(|line| line.ends_with(&tarball_name))
        .context("SHA256SUMS.txt does not list the downloaded archive")?;
    let single_sum = scratch.path().join("expected.sha256");
    fs::write(&single_sum, format!("{expected_line}\n"))?;
    let verify = Command::new("sha256sum")
        .current_dir(scratch.path())
        .args(["-c", "--quiet", "expected.sha256"])
        .status()?;
    ensure!(
        verify.success(),
        "SHA-256 verification failed for {tarball_name}"
    );

    let extract = Command::new("tar")
        .args(["-xzf"])
        .arg(&tarball_path)
        .arg("-C")
        .arg(scratch.path())
        .status()?;
    ensure!(extract.success(), "failed to extract {tarball_name}");

    let extracted_bin = scratch.path().join("agyswap");
    ensure!(
        extracted_bin.is_file(),
        "archive did not contain agyswap binary"
    );

    let current_exe = env::current_exe().context("locating current agyswap binary")?;
    let dest_dir = current_exe
        .parent()
        .context("current agyswap binary has no parent directory")?;
    let staged =
        tempfile::NamedTempFile::new_in(dest_dir).context("staging updated agyswap binary")?;
    fs::copy(&extracted_bin, staged.path()).context("copying updated agyswap binary")?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o755))?;
    staged
        .persist(&current_exe)
        .map_err(|error| error.error)
        .context("replacing agyswap binary")?;

    println!(
        "Updated agyswap {current_str} -> {latest_str} at {}.",
        current_exe.display()
    );
    Ok(true)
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

fn parse_semver(raw: &str) -> Result<(u64, u64, u64)> {
    let clean = raw.trim().trim_start_matches('v');
    let core = clean.split(['-', '+']).next().unwrap_or(clean);
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .with_context(|| format!("invalid semantic version {raw:?}"))?;
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .with_context(|| format!("invalid semantic version {raw:?}"))?;
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .with_context(|| format!("invalid semantic version {raw:?}"))?;
    ensure!(parts.next().is_none(), "invalid semantic version {raw:?}");
    Ok((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(parse_semver("0.2.2").unwrap(), (0, 2, 2));
        assert_eq!(parse_semver("v1.10.3").unwrap(), (1, 10, 3));
        assert!(parse_semver("0.10.0").unwrap() > parse_semver("0.2.9").unwrap());
        assert!(parse_semver("bad").is_err());
        assert!(!should_install(
            (0, 3, 0),
            "0.3.0",
            (0, 2, 2),
            "0.2.2",
            false,
            false
        ));
        assert!(should_install(
            (0, 3, 0),
            "0.3.0",
            (0, 2, 2),
            "0.2.2",
            false,
            true
        ));
        assert!(should_install(
            (0, 2, 2),
            "0.2.2",
            (0, 3, 0),
            "0.3.0",
            false,
            false
        ));
        assert!(!should_install(
            (0, 2, 2),
            "0.2.2",
            (0, 3, 0),
            "0.3.0",
            true,
            false
        ));
    }
}

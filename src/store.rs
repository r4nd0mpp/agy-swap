use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const NO_PROFILES: &str = "no profiles are registered. Use `agyswap login <name>` to get started";

#[derive(Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub enabled: bool,
}

#[derive(Default, Deserialize, Serialize)]
pub struct Registry {
    active: Option<String>,
    #[serde(default)]
    selection_revision: u64,
    profiles: Vec<Profile>,
}

impl Registry {
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn require_active(&self) -> Result<&str> {
        self.active().context(NO_PROFILES)
    }

    fn index(&self, name: &str) -> Result<usize> {
        self.profiles
            .iter()
            .position(|profile| profile.name == name)
            .with_context(|| format!("unknown profile {name:?}"))
    }

    pub fn resolve<'a>(&'a self, name: Option<&str>) -> Result<&'a str> {
        match name {
            Some(name) => Ok(&self.profiles[self.index(name)?].name),
            None => self.require_active(),
        }
    }

    pub fn rotation_candidates(&self, current: &str) -> Result<impl Iterator<Item = &str>> {
        let start = (self.index(current)? + 1) % self.profiles.len();
        Ok(self
            .circular_indices(start)
            .take(self.profiles.len() - 1)
            .map(|index| &self.profiles[index])
            .filter(|profile| profile.enabled)
            .map(|profile| profile.name.as_str()))
    }

    pub fn register(&mut self, name: &str, allow_existing: bool) -> Result<bool> {
        if self.profiles.iter().any(|profile| profile.name == name) {
            ensure!(allow_existing, "profile {name:?} is already registered");
            return Ok(false);
        }
        self.profiles.push(Profile {
            name: name.to_owned(),
            enabled: true,
        });
        if self.active.is_none() {
            self.change_selection(Some(name.to_owned()))?;
        }
        Ok(true)
    }

    pub fn select(&mut self, name: Option<&str>) -> Result<bool> {
        let name = match name {
            Some(name) => self.resolve(Some(name))?,
            None => {
                let current = self.index(self.require_active()?)?;
                self.first_enabled((current + 1) % self.profiles.len())
                    .map(|index| self.profiles[index].name.as_str())
                    .context("no profiles are enabled for rotation. Use `agyswap enable <name>`")?
            }
        };
        if self.active() == Some(name) {
            return Ok(false);
        }
        self.change_selection(Some(name.to_owned()))?;
        Ok(true)
    }

    pub fn rotate_if_selected(&mut self, snapshot: &Registry, target: &str) -> Result<bool> {
        if self.selection_revision != snapshot.selection_revision
            || self.active != snapshot.active
            || !self
                .profiles
                .iter()
                .any(|profile| profile.name == target && profile.enabled)
        {
            return Ok(false);
        }
        self.select(Some(target))
    }

    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<bool> {
        let index = self.index(name)?;
        let profile = &mut self.profiles[index];
        let changed = profile.enabled != enabled;
        profile.enabled = enabled;
        Ok(changed)
    }

    pub fn remove(&mut self, name: &str) -> Result<bool> {
        let index = self.index(name)?;
        self.profiles.remove(index);
        if self.active() == Some(name) {
            let active = if self.profiles.is_empty() {
                None
            } else {
                let next = index % self.profiles.len();
                let replacement = self.first_enabled(next).unwrap_or(next);
                Some(self.profiles[replacement].name.clone())
            };
            self.change_selection(active)?;
        }
        Ok(true)
    }

    fn change_selection(&mut self, active: Option<String>) -> Result<()> {
        self.selection_revision = self
            .selection_revision
            .checked_add(1)
            .context("profile selection revision overflow")?;
        self.active = active;
        Ok(())
    }

    fn first_enabled(&self, start: usize) -> Option<usize> {
        self.circular_indices(start)
            .find(|&index| self.profiles[index].enabled)
    }

    fn circular_indices(&self, start: usize) -> impl Iterator<Item = usize> {
        (start..self.profiles.len()).chain(0..start)
    }

    fn validate(&self) -> Result<()> {
        let mut names = std::collections::HashSet::with_capacity(self.profiles.len());
        for profile in &self.profiles {
            validate_name(&profile.name)?;
            ensure!(
                names.insert(profile.name.as_str()),
                "duplicate profile {:?}",
                profile.name
            );
        }
        match self.active() {
            Some(name) => ensure!(names.contains(name), "selected profile {name:?} is missing"),
            None => ensure!(names.is_empty(), "no profile is selected"),
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    ensure!(
        bytes.len() <= 64
            && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            && bytes[1..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "invalid profile name {name:?}. Use 1 to 64 ASCII letters, digits, hyphens or underscores, starting with a letter or digit"
    );
    Ok(())
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn from_env() -> Result<Self> {
        let root = if let Some(path) = env::var_os("AGY_SWAP_HOME") {
            let path = PathBuf::from(path);
            ensure!(path.is_absolute(), "AGY_SWAP_HOME must be an absolute path");
            path
        } else {
            let data = match env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
                Some(path) if path.is_absolute() => path,
                _ => {
                    let home = env::var_os("HOME")
                        .map(PathBuf::from)
                        .context("HOME is unset")?;
                    ensure!(home.is_absolute(), "HOME must be an absolute path");
                    home.join(".local/share")
                }
            };
            data.join("agy-swap")
        };
        Ok(Self { root })
    }

    pub fn read(&self) -> Result<Registry> {
        if !private_dir_exists(&self.root)? {
            return Ok(Registry::default());
        }
        let path = self.root.join("profiles.json");
        match File::open(&path) {
            Ok(file) => {
                let registry: Registry = serde_json::from_reader(BufReader::new(file))
                    .with_context(|| format!("reading registry {}", path.display()))?;
                registry
                    .validate()
                    .with_context(|| format!("invalid registry {}", path.display()))?;
                Ok(registry)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Registry::default()),
            Err(error) => {
                Err(error).with_context(|| format!("opening registry {}", path.display()))
            }
        }
    }

    pub fn update(&self, change: impl FnOnce(&mut Registry) -> Result<bool>) -> Result<Registry> {
        let lock = self.open_lock()?;
        lock.lock().context("locking profile registry")?;
        self.update_locked(change)
    }

    pub fn try_update(
        &self,
        change: impl FnOnce(&mut Registry) -> Result<bool>,
    ) -> Result<Option<Registry>> {
        let lock = self.open_lock()?;
        match lock.try_lock() {
            Ok(()) => self.update_locked(change).map(Some),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error).context("locking profile registry"),
        }
    }

    fn open_lock(&self) -> Result<File> {
        private_dir(&self.root)?;
        let lock_path = self.root.join("profiles.lock");
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("opening registry lock {}", lock_path.display()))
    }

    fn update_locked(
        &self,
        change: impl FnOnce(&mut Registry) -> Result<bool>,
    ) -> Result<Registry> {
        let mut registry = self.read()?;
        if change(&mut registry)? {
            self.write(&registry)
                .with_context(|| format!("saving registry in {}", self.root.display()))?;
        }
        Ok(registry)
    }

    pub fn register(&self, name: &str, allow_existing: bool) -> Result<()> {
        validate_name(name)?;
        self.update(|registry| {
            let changed = registry.register(name, allow_existing)?;
            self.profile_dir(name)?;
            Ok(changed)
        })?;
        Ok(())
    }

    fn write(&self, registry: &Registry) -> Result<()> {
        let mut file = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer_pretty(&mut file, registry)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(self.root.join("profiles.json"))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    pub fn profile_dir(&self, name: &str) -> Result<PathBuf> {
        let profiles = self.root.join("profiles");
        let uppercase = name.bytes().filter(u8::is_ascii_uppercase).count();
        let directory = if uppercase == 0 {
            profiles.join(name)
        } else {
            // A tilde is outside the profile name alphabet, so escaping each
            // uppercase letter keeps the mapping one-to-one under case folding.
            let mut encoded = String::with_capacity(name.len() + uppercase);
            for byte in name.bytes() {
                if byte.is_ascii_uppercase() {
                    encoded.push('~');
                }
                encoded.push(char::from(byte.to_ascii_lowercase()));
            }
            profiles.join(encoded)
        };
        for path in [&self.root, &profiles, &directory] {
            private_dir(path)?;
        }
        Ok(directory)
    }
}

pub fn private_dir(path: &Path) -> Result<()> {
    if !private_dir_exists(path)? {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .with_context(|| format!("creating private directory {}", path.display()))?;
        ensure!(
            private_dir_exists(path)?,
            "private directory disappeared: {}",
            path.display()
        );
    }
    Ok(())
}

fn private_dir_exists(path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("checking {}", path.display())),
    };
    if !metadata.is_dir() {
        bail!("expected a directory at {}", path.display());
    }
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "directory {} must be private (mode 700)",
        path.display()
    );
    Ok(true)
}

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, BufReader, Write};
use std::num::NonZeroUsize;
use std::os::unix::fs::{self as unix_fs, DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::account::{Login, valid_email};
use crate::native;

const NO_PROFILES: &str =
    "no profiles are registered. Sign in with `command agy`, then run `agyswap add`";

pub enum SaveOutcome {
    Added,
    Refreshed,
    Reenabled,
}

#[derive(Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSource {
    #[default]
    Isolated,
    Linked,
    Saved {
        email: String,
    },
}

#[derive(Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub source: ProfileSource,
    #[serde(default)]
    registration: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    auth_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_quota: Option<QuotaMeasurement>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct QuotaMeasurement {
    pub observed_ms: u64,
    pub remaining: f64,
}

impl Profile {
    pub fn rotation_eligible(&self) -> bool {
        self.enabled && self.source != ProfileSource::Linked
    }

    pub fn same_auth(&self, snapshot: &Self) -> bool {
        self.source == snapshot.source
            && self.registration == snapshot.registration
            && self.auth_generation == snapshot.auth_generation
    }

    fn invalidate_quota(&mut self) -> Result<()> {
        self.auth_generation = self
            .auth_generation
            .checked_add(1)
            .context("profile sign-in generation overflow")?;
        self.last_quota = None;
        Ok(())
    }
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Default, Deserialize, Serialize)]
pub struct Registry {
    active: Option<String>,
    #[serde(default)]
    selection_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    smart_auto: Option<bool>,
    #[serde(default)]
    smart_auto_revision: u64,
    #[serde(default)]
    last_registration: u64,
    profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    removed_accounts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pending_accounts: BTreeMap<String, String>,
}

impl Registry {
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn smart_auto(&self) -> Option<bool> {
        self.smart_auto
    }

    pub fn set_smart_auto(&mut self, enabled: bool) -> Result<bool> {
        if self.smart_auto == Some(enabled) {
            return Ok(false);
        }
        self.smart_auto_revision = self
            .smart_auto_revision
            .checked_add(1)
            .context("smart auto revision overflow")?;
        self.smart_auto = Some(enabled);
        Ok(true)
    }

    pub fn launch_rotation_unchanged(&self, snapshot: &Registry) -> bool {
        self.smart_auto != Some(false) && self.smart_auto_revision == snapshot.smart_auto_revision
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

    pub fn resolve(&self, name: Option<&str>) -> Result<&Profile> {
        let name = match name {
            Some(name) => name,
            None => self.require_active()?,
        };
        Ok(&self.profiles[self.index(name)?])
    }

    pub fn rotation_candidates(&self, current: &Profile) -> Result<impl Iterator<Item = &Profile>> {
        let start = (self.index(&current.name)? + 1) % self.profiles.len();
        Ok(self
            .circular_indices(start)
            .take(self.profiles.len() - 1)
            .map(|index| &self.profiles[index])
            .filter(|profile| profile.rotation_eligible()))
    }

    fn register_saved(&mut self, name: &str, email: &str) -> Result<()> {
        self.last_registration = self
            .last_registration
            .checked_add(1)
            .context("profile registration counter overflow")?;
        self.profiles.push(Profile {
            name: name.to_owned(),
            enabled: true,
            source: ProfileSource::Saved {
                email: email.to_owned(),
            },
            registration: self.last_registration,
            auth_generation: 0,
            last_quota: None,
        });
        if self.active.is_none() {
            self.change_selection(Some(name.to_owned()))?;
        }
        Ok(())
    }

    pub fn select(&mut self, name: &str) -> Result<bool> {
        self.select_index(self.index(name)?)
    }

    fn number_index(&self, number: NonZeroUsize) -> Result<usize> {
        let index = number.get() - 1;
        ensure!(
            index < self.profiles.len(),
            "profile number {number} is out of range. Use `agyswap list` to see profile numbers"
        );
        Ok(index)
    }

    pub fn select_number(&mut self, number: NonZeroUsize) -> Result<bool> {
        self.select_index(self.number_index(number)?)
    }

    pub fn profile_at(&self, number: NonZeroUsize) -> Result<&Profile> {
        Ok(&self.profiles[self.number_index(number)?])
    }

    fn select_index(&mut self, index: usize) -> Result<bool> {
        self.advance_selection_revision()?;
        let name = &self.profiles[index].name;
        if self.active.as_ref() != Some(name) {
            self.active = Some(name.clone());
        }
        Ok(true)
    }

    pub fn can_rotate_from(&self, snapshot: &Registry, target: &Profile) -> bool {
        self.selection_revision == snapshot.selection_revision
            && self.active == snapshot.active
            && self
                .resolve(None)
                .ok()
                .zip(snapshot.resolve(None).ok())
                .is_some_and(|(current, previous)| current.same_auth(previous))
            && self
                .resolve(Some(&target.name))
                .is_ok_and(|profile| profile.rotation_eligible() && profile.same_auth(target))
    }

    pub fn rotate_if_selected(&mut self, snapshot: &Registry, target: &Profile) -> Result<bool> {
        if self.active() == Some(target.name.as_str()) || !self.can_rotate_from(snapshot, target) {
            return Ok(false);
        }
        self.select(&target.name)
    }

    fn remove_at(&mut self, index: usize) -> Result<String> {
        let profile = self.profiles.remove(index);
        if let ProfileSource::Saved { email } = profile.source {
            self.removed_accounts.insert(profile.name.clone(), email);
        }
        if self.active() == Some(&profile.name) {
            let active = if self.profiles.is_empty() {
                None
            } else {
                let next = index % self.profiles.len();
                let replacement = self.first_enabled(next).unwrap_or(next);
                Some(self.profiles[replacement].name.clone())
            };
            self.change_selection(active)?;
        }
        Ok(profile.name)
    }

    fn change_selection(&mut self, active: Option<String>) -> Result<()> {
        self.advance_selection_revision()?;
        self.active = active;
        Ok(())
    }

    fn advance_selection_revision(&mut self) -> Result<()> {
        self.selection_revision = self
            .selection_revision
            .checked_add(1)
            .context("profile selection revision overflow")?;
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
        let mut names = HashSet::with_capacity(self.profiles.len());
        let mut saved_emails = HashSet::new();
        let mut has_linked = false;
        for profile in &self.profiles {
            validate_name(&profile.name)?;
            ensure!(
                names.insert(profile.name.as_str()),
                "duplicate profile {:?}",
                profile.name
            );
            match &profile.source {
                ProfileSource::Isolated => {}
                ProfileSource::Linked => {
                    ensure!(!has_linked, "multiple profiles link to plain agy");
                    has_linked = true;
                }
                ProfileSource::Saved { email } => {
                    ensure!(
                        valid_email(email) && !email.bytes().any(|byte| byte.is_ascii_uppercase()),
                        "invalid account email for profile {:?}",
                        profile.name
                    );
                    ensure!(saved_emails.insert(email), "duplicate saved account");
                }
            }
            ensure!(
                profile.registration <= self.last_registration,
                "invalid registration for profile {:?}",
                profile.name
            );
        }
        for (name, email) in self.removed_accounts.iter().chain(&self.pending_accounts) {
            validate_name(name)?;
            ensure!(
                names.insert(name.as_str()),
                "reserved account alias {name:?} is in use"
            );
            ensure!(
                valid_email(email) && !email.bytes().any(|byte| byte.is_ascii_uppercase()),
                "invalid account email for reserved profile {name:?}"
            );
            ensure!(saved_emails.insert(email), "duplicate saved account");
        }
        match self.active() {
            Some(name) => ensure!(
                self.index(name).is_ok(),
                "selected profile {name:?} is missing"
            ),
            None => ensure!(self.profiles.is_empty(), "no profile is selected"),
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

    pub fn remember_quota(&self, measurements: &HashMap<&str, (&Profile, QuotaMeasurement)>) {
        if measurements.is_empty() {
            return;
        }
        let _ = self.try_update(|registry| {
            let mut changed = false;
            for profile in &mut registry.profiles {
                let Some(&(snapshot, measurement)) = measurements.get(profile.name.as_str()) else {
                    continue;
                };
                if !profile.same_auth(snapshot)
                    || profile
                        .last_quota
                        .is_some_and(|last| last.observed_ms >= measurement.observed_ms)
                {
                    continue;
                }
                profile.last_quota = Some(measurement);
                changed = true;
            }
            Ok(changed)
        });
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

    pub fn rename_profile(&self, number: NonZeroUsize, new_name: &str) -> Result<(String, String)> {
        validate_name(new_name)?;
        let lock = self.open_lock()?;
        lock.lock().context("locking profile registry")?;
        let mut registry = self.read()?;
        let index = registry.number_index(number)?;
        let old_name = registry.profiles[index].name.clone();
        if old_name == new_name {
            return Ok((old_name, new_name.to_owned()));
        }
        ensure!(
            !registry
                .profiles
                .iter()
                .any(|profile| profile.name == new_name)
                && !registry.removed_accounts.contains_key(new_name)
                && !registry.pending_accounts.contains_key(new_name),
            "profile alias {new_name:?} is already in use"
        );

        let is_linked = registry.profiles[index].source == ProfileSource::Linked;
        let old_dir = self.profile_path(&old_name);
        let new_dir = self.profile_path(new_name);
        let mut moved_dir = false;
        let _session_lock = if !is_linked && old_dir.exists() {
            let session_lock = native::lock_profile(&old_dir, &old_name)?;
            ensure!(
                !new_dir.exists(),
                "profile directory {} already exists",
                new_dir.display()
            );
            fs::rename(&old_dir, &new_dir).with_context(|| {
                format!(
                    "renaming profile directory {} to {}",
                    old_dir.display(),
                    new_dir.display()
                )
            })?;
            moved_dir = true;
            Some(session_lock)
        } else {
            None
        };

        registry.profiles[index].name = new_name.to_owned();
        if registry.active.as_deref() == Some(old_name.as_str()) {
            registry.active = Some(new_name.to_owned());
        }
        if let Err(error) = self.write(&registry) {
            if moved_dir {
                let _ = fs::rename(&new_dir, &old_dir);
            }
            return Err(error).context("saving renamed profile registry");
        }
        Ok((old_name, new_name.to_owned()))
    }

    pub fn remove_profile(
        &self,
        number: NonZeroUsize,
        target: &Profile,
    ) -> Result<(String, Registry, Option<io::Error>)> {
        let lock = self.open_lock()?;
        lock.lock().context("locking profile registry")?;
        let mut registry = self.read()?;
        let index = registry
            .number_index(number)
            .ok()
            .filter(|&index| {
                let profile = &registry.profiles[index];
                profile.name == target.name
                    && profile.source == target.source
                    && profile.registration == target.registration
            })
            .with_context(|| {
                format!(
                    "profile number {number} changed while awaiting confirmation. Use `agyswap list` and retry"
                )
            })?;
        let name = registry.remove_at(index)?;
        self.persist_registry(&registry)
            .with_context(|| format!("saving registry in {}", self.root.display()))?;
        // The rename has already changed the row numbers, even if the directory sync fails.
        Ok((name, registry, self.sync_registry().err()))
    }

    pub fn save_account(&self) -> Result<(String, String, SaveOutcome)> {
        let lock = self.open_lock()?;
        lock.lock().context("locking profile registry")?;
        let mut registry = self.read()?;
        let login = Login::capture()?;
        let email = login.email();
        let existing = registry.profiles.iter().position(|profile| {
            matches!(&profile.source, ProfileSource::Saved { email: saved } if saved == email)
        });
        let matching = existing
            .map(|index| registry.profiles[index].name.as_str())
            .or_else(|| {
                registry
                    .removed_accounts
                    .iter()
                    .chain(&registry.pending_accounts)
                    .find_map(|(name, saved)| (saved == email).then_some(name.as_str()))
            });
        let name = if let Some(name) = matching {
            name.to_owned()
        } else {
            let name = self.next_account_name(&registry)?;
            // Reserve the alias before any credential bytes reach its profile.
            registry
                .pending_accounts
                .insert(name.clone(), email.to_owned());
            self.write(&registry)
                .context("reserving the saved account alias")?;
            name
        };

        let directory = self.profile_dir(&name)?;
        let _session_lock = native::lock_profile(&directory, &name)?;
        let home = directory.join("home");
        if let Some(index) = existing
            && !matches!(login.matches_saved(&home), Ok(Some(true)))
        {
            // The registry maps this alias to the captured email. Invalidate
            // measurements before changing its credentials so in-flight quota
            // checks cannot publish results for the old grant.
            registry.profiles[index].invalidate_quota()?;
            self.write(&registry)
                .context("invalidating quota for the saved sign-in")?;
        }
        login.install(&home)?;

        let outcome = if let Some(index) = existing {
            let profile = &mut registry.profiles[index];
            if profile.enabled {
                SaveOutcome::Refreshed
            } else {
                profile.enabled = true;
                SaveOutcome::Reenabled
            }
        } else {
            registry.pending_accounts.remove(&name);
            registry.removed_accounts.remove(&name);
            registry.register_saved(&name, email)?;
            SaveOutcome::Added
        };
        let legacy = registry
            .profiles
            .iter()
            .position(|profile| profile.source == ProfileSource::Linked);
        if let Some(index) = legacy {
            let linked = registry.profiles.remove(index);
            if registry.active() == Some(&linked.name) {
                registry.change_selection(Some(name.clone()))?;
            }
            if matches!(outcome, SaveOutcome::Added) {
                let saved = registry.index(&name)?;
                registry.profiles[saved].enabled = linked.enabled;
            }
        }
        if !matches!(outcome, SaveOutcome::Refreshed) || legacy.is_some() {
            self.write(&registry)
                .context("publishing the saved account profile")?;
        }
        Ok((name, login.into_email(), outcome))
    }

    fn next_account_name(&self, registry: &Registry) -> Result<String> {
        for suffix in 1..=u64::MAX {
            let name = format!("account-{suffix}");
            if registry.profiles.iter().any(|profile| profile.name == name)
                || registry.removed_accounts.contains_key(&name)
                || registry.pending_accounts.contains_key(&name)
            {
                continue;
            }
            match fs::symlink_metadata(self.profile_path(&name)) {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(name),
                Err(error) => {
                    return Err(error).context("checking for an existing profile directory");
                }
            }
        }
        bail!("no unused account profile name")
    }

    fn write(&self, registry: &Registry) -> Result<()> {
        self.persist_registry(registry)?;
        self.sync_registry()?;
        Ok(())
    }

    fn persist_registry(&self, registry: &Registry) -> Result<()> {
        let mut file = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer_pretty(&mut file, registry)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(self.root.join("profiles.json"))?;
        Ok(())
    }

    fn sync_registry(&self) -> io::Result<()> {
        File::open(&self.root)?.sync_all()
    }

    pub fn needs_shared_dir_link(&self, profile_dir: &Path) -> Result<bool> {
        let shared_root = self.root.join("shared");
        let shared_cli = shared_root.join("antigravity-cli");
        let shared_config = shared_root.join("gemini-config");
        let gemini = profile_dir.join("home/.gemini");
        let profile_cli = gemini.join("antigravity-cli");

        if !dir_linked_to(&gemini.join("config"), &shared_config)? {
            return Ok(true);
        }
        for name in SHARED_SESSION_DIRS {
            if !dir_linked_to(&profile_cli.join(name), &shared_cli.join(name))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn needs_shared_session_link(&self, profile_dir: &Path) -> Result<bool> {
        if self.needs_shared_dir_link(profile_dir)? {
            return Ok(true);
        }
        let shared_cli = self.root.join("shared/antigravity-cli");
        let profile_cli = profile_dir.join("home/.gemini/antigravity-cli");
        let native_cli = native_gemini_cli_dir();
        for name in SHARED_CLI_FILES {
            let target = shared_cli.join(name);
            let link = profile_cli.join(name);
            let target_exists = fs::symlink_metadata(&target).is_ok();
            let link_meta = fs::symlink_metadata(&link).ok();
            let native_exists = native_cli
                .as_ref()
                .is_some_and(|dir| fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file()));
            match link_meta {
                Some(meta) if meta.file_type().is_symlink() => {
                    if !fs::read_link(&link).is_ok_and(|existing| existing == target)
                        || !target_exists
                    {
                        return Ok(true);
                    }
                }
                Some(_) => return Ok(true),
                None if target_exists || native_exists => return Ok(true),
                None => {}
            }
        }
        Ok(false)
    }

    pub fn link_shared_sessions(&self, profile_dir: &Path) -> Result<()> {
        private_dir(&self.root)?;
        let migration_lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.root.join("shared-sessions.lock"))
            .context("opening shared session migration lock")?;
        migration_lock
            .lock()
            .context("locking shared session migration")?;

        let shared_root = self.root.join("shared");
        let shared_cli = shared_root.join("antigravity-cli");
        let shared_config = shared_root.join("gemini-config");
        for path in [&self.root, &shared_root, &shared_cli, &shared_config] {
            private_dir(path)?;
        }

        let home = profile_dir.join("home");
        let gemini = home.join(".gemini");
        let profile_cli = gemini.join("antigravity-cli");
        for path in [&home, &gemini, &profile_cli] {
            private_dir(path)?;
        }

        ensure_shared_dir_symlink(&gemini.join("config"), &shared_config)?;
        seed_dir_from_native_if_empty(&shared_config, native_gemini_config_dir().as_deref())?;

        for name in SHARED_SESSION_DIRS {
            let target = shared_cli.join(name);
            private_dir(&target)?;
            let link = profile_cli.join(name);
            ensure_shared_dir_symlink(&link, &target)?;
        }

        let native_cli = native_gemini_cli_dir();
        for name in SHARED_CLI_FILES {
            let target = shared_cli.join(name);
            let link = profile_cli.join(name);
            let native_file = native_cli.as_ref().map(|dir| dir.join(name));
            ensure_shared_file_symlink(&link, &target, native_file.as_deref())?;
        }
        Ok(())
    }

    pub fn profile_dir(&self, name: &str) -> Result<PathBuf> {
        let directory = self.profile_path(name);
        for path in [&self.root, &self.root.join("profiles"), &directory] {
            private_dir(path)?;
        }
        Ok(directory)
    }

    fn profile_path(&self, name: &str) -> PathBuf {
        let profiles = self.root.join("profiles");
        let uppercase = name.bytes().filter(u8::is_ascii_uppercase).count();
        if uppercase == 0 {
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
        }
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

pub fn private_dir_exists(path: &Path) -> Result<bool> {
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

const SHARED_SESSION_DIRS: [&str; 4] = ["conversations", "brain", "annotations", "implicit"];
const SHARED_CLI_FILES: [&str; 3] = ["settings.json", "jetski_state.pbtxt", "history.jsonl"];

fn dir_linked_to(link: &Path, target: &Path) -> Result<bool> {
    Ok(fs::symlink_metadata(link)
        .ok()
        .is_some_and(|meta| meta.file_type().is_symlink())
        && fs::read_link(link).is_ok_and(|existing| existing == target)
        && private_dir_exists(target)?)
}

fn native_gemini_dir() -> Option<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from)?;
    home.is_absolute().then(|| home.join(".gemini"))
}

fn native_gemini_cli_dir() -> Option<PathBuf> {
    native_gemini_dir().map(|dir| dir.join("antigravity-cli"))
}

fn native_gemini_config_dir() -> Option<PathBuf> {
    native_gemini_dir().map(|dir| dir.join("config"))
}

fn seed_dir_from_native_if_empty(target: &Path, native: Option<&Path>) -> Result<()> {
    let Some(native) = native else {
        return Ok(());
    };
    if fs::read_dir(target)?.next().is_some() {
        return Ok(());
    }
    let Ok(meta) = fs::symlink_metadata(native) else {
        return Ok(());
    };
    if !meta.is_dir() {
        return Ok(());
    }
    copy_regular_tree(native, target)
}

fn copy_regular_tree(source: &Path, target: &Path) -> Result<()> {
    for entry in fs::read_dir(source)
        .with_context(|| format!("reading native config directory {}", source.display()))?
    {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = target.join(entry.file_name());
        let src_meta = fs::symlink_metadata(&src_path)?;
        if src_meta.file_type().is_symlink() {
            continue;
        }
        if src_meta.is_dir() {
            if fs::symlink_metadata(&dst_path).is_err() {
                DirBuilder::new().mode(0o700).create(&dst_path)?;
            }
            copy_regular_tree(&src_path, &dst_path)?;
        } else if src_meta.is_file() && fs::symlink_metadata(&dst_path).is_err() {
            copy_private_file(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn copy_private_file(source: &Path, target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .context("shared config destination has no parent directory")?;
    let bytes = fs::read(source).with_context(|| format!("reading {}", source.display()))?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target)
        .map_err(|error| error.error)
        .with_context(|| format!("writing {}", target.display()))?;
    Ok(())
}

fn ensure_shared_file_symlink(
    link: &Path,
    target: &Path,
    native_seed: Option<&Path>,
) -> Result<()> {
    match fs::symlink_metadata(link) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let existing = fs::read_link(link)
                .with_context(|| format!("reading shared file symlink {}", link.display()))?;
            if existing != target {
                bail!(
                    "refusing to replace existing symlink at {} pointing to {}",
                    link.display(),
                    existing.display()
                );
            }
            if fs::symlink_metadata(target).is_ok() {
                return Ok(());
            }
            if let Some(native) = native_seed
                && fs::symlink_metadata(native).is_ok_and(|meta| meta.is_file())
            {
                copy_private_file(native, target)?;
                return Ok(());
            }
            // Dangling symlink with no backing file yet; leave it clean until created.
            fs::remove_file(link)?;
            return Ok(());
        }
        Ok(metadata) if metadata.is_file() => match fs::symlink_metadata(target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                move_file_without_overwrite(link, target)?;
            }
            Ok(target_meta) if target_meta.is_file() => {
                let link_newer = metadata
                    .modified()
                    .ok()
                    .zip(target_meta.modified().ok())
                    .is_some_and(|(src, dst)| src > dst);
                if link_newer && !files_equal(link, target)? {
                    copy_private_file(link, target)?;
                }
                fs::remove_file(link)
                    .with_context(|| format!("removing migrated config file {}", link.display()))?;
            }
            Ok(_) => {
                bail!(
                    "expected a regular file at {} for shared config",
                    target.display()
                );
            }
            Err(error) => {
                return Err(error).with_context(|| format!("checking {}", target.display()));
            }
        },
        Ok(_) => {
            bail!(
                "expected a regular file or symlink at {} for shared config",
                link.display()
            );
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if fs::symlink_metadata(target).is_err() {
                if let Some(native) = native_seed
                    && fs::symlink_metadata(native).is_ok_and(|meta| meta.is_file())
                {
                    copy_private_file(native, target)?;
                } else {
                    return Ok(());
                }
            }
        }
        Err(error) => {
            return Err(error).with_context(|| format!("checking {}", link.display()));
        }
    }

    match unix_fs::symlink(target, link) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::read_link(link).is_ok_and(|existing| existing == target) =>
        {
            Ok(())
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "linking shared config file {} -> {}",
                link.display(),
                target.display()
            )
        }),
    }
}

fn ensure_shared_dir_symlink(link: &Path, target: &Path) -> Result<()> {
    match fs::symlink_metadata(link) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let existing = fs::read_link(link)
                .with_context(|| format!("reading session symlink {}", link.display()))?;
            if existing == target {
                return Ok(());
            }
            bail!(
                "refusing to replace existing symlink at {} pointing to {}",
                link.display(),
                existing.display()
            );
        }
        Ok(metadata) if metadata.is_dir() => {
            merge_dir_into(link, target)?;
            fs::remove_dir(link).with_context(|| {
                format!("removing migrated session directory {}", link.display())
            })?;
        }
        Ok(_) => {
            bail!(
                "expected a directory or symlink at {} for shared sessions",
                link.display()
            );
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("checking {}", link.display()));
        }
    }

    match unix_fs::symlink(target, link) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::read_link(link).is_ok_and(|existing| existing == target) =>
        {
            Ok(())
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "linking shared session directory {} -> {}",
                link.display(),
                target.display()
            )
        }),
    }
}

fn merge_dir_into(source: &Path, target: &Path) -> Result<()> {
    for entry in fs::read_dir(source)
        .with_context(|| format!("reading session directory {}", source.display()))?
    {
        let entry = entry?;
        let src_path = entry.path();
        let file_name = entry.file_name();
        let dst_path = target.join(&file_name);
        let src_meta = fs::symlink_metadata(&src_path)?;
        if src_meta.file_type().is_symlink() {
            bail!(
                "refusing to migrate symlink {} into shared session store",
                src_path.display()
            );
        }
        if src_meta.is_dir() {
            match fs::symlink_metadata(&dst_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&dst_path).with_context(|| {
                        format!("creating shared session directory {}", dst_path.display())
                    })?;
                    merge_dir_into(&src_path, &dst_path)?;
                    fs::remove_dir(&src_path)?;
                }
                Ok(dst_meta) if dst_meta.is_dir() => {
                    merge_dir_into(&src_path, &dst_path)?;
                    fs::remove_dir(&src_path)?;
                }
                Ok(_) => {
                    bail!(
                        "cannot merge directory {} into non-directory {}",
                        src_path.display(),
                        dst_path.display()
                    );
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("checking {}", dst_path.display()));
                }
            }
        } else if src_meta.is_file() {
            move_file_without_overwrite(&src_path, &dst_path)?;
        } else {
            bail!(
                "refusing to migrate non-regular session entry {}",
                src_path.display()
            );
        }
    }
    Ok(())
}

fn move_file_without_overwrite(src_path: &Path, dst_path: &Path) -> Result<()> {
    match fs::hard_link(src_path, dst_path) {
        Ok(()) => {
            fs::remove_file(src_path).with_context(|| {
                format!("removing migrated session file {}", src_path.display())
            })?;
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "moving session file {} to {}",
                    src_path.display(),
                    dst_path.display()
                )
            });
        }
    }

    let dst_meta = fs::symlink_metadata(dst_path)
        .with_context(|| format!("checking {}", dst_path.display()))?;
    if !dst_meta.is_file() {
        bail!(
            "cannot merge file {} into non-file {}",
            src_path.display(),
            dst_path.display()
        );
    }
    if files_equal(src_path, dst_path)? {
        fs::remove_file(src_path)
            .with_context(|| format!("removing duplicate session file {}", src_path.display()))?;
        return Ok(());
    }

    let parent = dst_path
        .parent()
        .context("shared session destination has no parent directory")?;
    let stem = dst_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session");
    let ext = dst_path.extension().and_then(|e| e.to_str());
    for suffix in 1..=10_000_u32 {
        let candidate_name = match ext {
            Some(ext) => format!("{stem}.migrated-{suffix}.{ext}"),
            None => format!("{stem}.migrated-{suffix}"),
        };
        let candidate = parent.join(candidate_name);
        match fs::hard_link(src_path, &candidate) {
            Ok(()) => {
                fs::remove_file(src_path).with_context(|| {
                    format!("removing migrated session file {}", src_path.display())
                })?;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "preserving colliding session file {} as {}",
                        src_path.display(),
                        candidate.display()
                    )
                });
            }
        }
    }
    bail!(
        "could not allocate non-colliding filename for {}",
        src_path.display()
    )
}

fn files_equal(a: &Path, b: &Path) -> Result<bool> {
    let meta_a = fs::metadata(a)?;
    let meta_b = fs::metadata(b)?;
    if meta_a.len() != meta_b.len() {
        return Ok(false);
    }
    Ok(fs::read(a)? == fs::read(b)?)
}

use std::borrow::Cow;
use std::env;
use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rustix::fs::{FileType, OFlags, Stat, fstat, lstat};
use serde::Deserialize;
use tempfile::NamedTempFile;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::keyring;
use crate::store::{private_dir, private_dir_exists};

pub const MAX_LOGIN_BYTES: usize = 1024 * 1024;

pub struct Login {
    bytes: Vec<u8>,
    email: String,
}

impl Login {
    pub fn capture() -> Result<Self> {
        let bytes = match keyring::login()? {
            Some(bytes) => bytes,
            None => {
                let file = open_login(&login_path(&plain_home()?))?.context(
                    "no agy sign-in found. Run `command agy` to sign in, then retry `agyswap add`",
                )?;
                read_login(&file)?
            }
        };
        let email = parse_login(&bytes)
            .map(|record| record.id_token_email.to_ascii_lowercase())
            .context("sign out and sign in again with `command agy`, then retry `agyswap add`")?;
        Ok(Self { bytes, email })
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    pub fn into_email(self) -> String {
        self.email
    }

    pub fn matches_saved(&self, home: &Path) -> Result<Option<bool>> {
        let path = login_path(home);
        for directory in login_directories(home, &path) {
            if !private_dir_exists(directory)? {
                return Ok(None);
            }
        }
        let Some(file) = open_login(&path)? else {
            return Ok(None);
        };
        let saved_bytes = read_login(&file)?;
        let saved = parse_login(&saved_bytes)?;
        let captured = parse_login(&self.bytes)?;
        let same_grant = saved.id_token_email.eq_ignore_ascii_case(&self.email)
            && if captured.token.refresh_token.trim().is_empty() {
                saved_bytes == self.bytes
            } else {
                saved.token.refresh_token == captured.token.refresh_token
            };
        Ok(Some(same_grant))
    }

    pub fn install(&self, home: &Path) -> Result<()> {
        let path = login_path(home);
        let directories = login_directories(home, &path);
        for directory in directories {
            private_dir(directory)?;
        }
        let directory = directories[2];
        let mut file = NamedTempFile::new_in(directory)?;
        file.write_all(&self.bytes)?;
        file.as_file().sync_all()?;
        file.persist(&path)
            .map_err(|error| error.error)
            .context("installing the saved agy sign-in")?;
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

pub struct SavedLogin {
    path: CString,
    identity: Stat,
    directories: [CString; 3],
}

impl SavedLogin {
    pub fn validate(home: &Path, expected: &str) -> Result<Self> {
        let path = login_path(home);
        let directories = login_directories(home, &path);
        for directory in directories {
            ensure!(
                private_dir_exists(directory)?,
                "saved agy sign-in is missing"
            );
        }
        let file = open_login(&path)?.context("saved agy sign-in is missing")?;
        let identity = fstat(&file)?;
        let bytes = read_login(&file)?;
        ensure!(
            parse_login(&bytes)?
                .id_token_email
                .eq_ignore_ascii_case(expected),
            "saved agy sign-in belongs to a different account"
        );
        Ok(Self {
            path: CString::new(path.as_os_str().as_bytes())?,
            identity,
            directories: [
                CString::new(directories[0].as_os_str().as_bytes())?,
                CString::new(directories[1].as_os_str().as_bytes())?,
                CString::new(directories[2].as_os_str().as_bytes())?,
            ],
        })
    }

    // Called by pre_exec after the child acquires the native session lock.
    pub fn check_unchanged(&self) -> io::Result<()> {
        for directory in &self.directories {
            let stat = lstat(directory.as_c_str()).map_err(|_| rustix::io::Errno::STALE)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
                || stat.st_mode & 0o077 != 0
            {
                return Err(rustix::io::Errno::STALE.into());
            }
        }
        let current = lstat(self.path.as_c_str()).map_err(|_| rustix::io::Errno::STALE)?;
        let previous = &self.identity;
        if current.st_dev != previous.st_dev
            || current.st_ino != previous.st_ino
            || current.st_ctime != previous.st_ctime
            || current.st_ctime_nsec != previous.st_ctime_nsec
        {
            return Err(rustix::io::Errno::STALE.into());
        }
        Ok(())
    }
}

fn plain_home() -> Result<PathBuf> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is unset")?;
    ensure!(home.is_absolute(), "HOME must be an absolute path");
    Ok(home)
}

fn login_path(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-cli/antigravity-oauth-token")
}

fn login_directories<'a>(home: &'a Path, login_path: &'a Path) -> [&'a Path; 3] {
    let directory = login_path.parent().expect("login path has a parent");
    [
        home,
        directory.parent().expect("login directory has a parent"),
        directory,
    ]
}

fn open_login(path: &Path) -> Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("opening the native agy sign-in file"),
    };
    ensure!(
        file.metadata()?.is_file(),
        "native agy sign-in is not a regular file"
    );
    Ok(Some(file))
}

fn read_login(file: &File) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take((MAX_LOGIN_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .context("reading the native agy sign-in file")?;
    ensure!(
        bytes.len() <= MAX_LOGIN_BYTES,
        "native agy sign-in is too large"
    );
    Ok(bytes)
}

#[derive(Deserialize)]
struct StoredLogin<'a> {
    #[serde(borrow)]
    token: OAuthToken<'a>,
    #[serde(borrow)]
    id_token_email: Cow<'a, str>,
    #[serde(default, borrow, rename = "auth_method")]
    _auth_method: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "id_token")]
    _id_token: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct OAuthToken<'a> {
    #[serde(default, borrow)]
    access_token: Cow<'a, str>,
    #[serde(default, borrow)]
    refresh_token: Cow<'a, str>,
    #[serde(default, borrow, rename = "token_type")]
    _token_type: Option<Cow<'a, str>>,
    #[serde(default, rename = "expires_in")]
    _expires_in: Option<i64>,
    #[serde(default, borrow)]
    expiry: Option<Cow<'a, str>>,
}

fn parse_login(bytes: &[u8]) -> Result<StoredLogin<'_>> {
    // Serde errors can quote record values. Keep credential diagnostics generic.
    let login: StoredLogin = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("agy sign-in has an unsupported record format"))?;
    ensure!(
        !login.token.access_token.trim().is_empty() || !login.token.refresh_token.trim().is_empty(),
        "agy sign-in has no OAuth credential"
    );
    ensure!(
        valid_email(&login.id_token_email),
        "agy sign-in has no usable account email"
    );
    if let Some(expiry) = &login.token.expiry {
        ensure!(
            OffsetDateTime::parse(expiry, &Rfc3339).is_ok(),
            "agy sign-in has an invalid OAuth expiry"
        );
    }
    Ok(login)
}

pub fn valid_email(email: &str) -> bool {
    let Some((user, domain)) = email.split_once('@') else {
        return false;
    };
    email.len() <= 254
        && !user.is_empty()
        && user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_`{|}~".contains(&byte))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

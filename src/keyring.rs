use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use async_io::Timer;
use futures_lite::future;
use rustix::fs::OFlags;
use rustix::process::getuid;
use zbus::address::transport::{Transport, Unix, UnixSocket};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Address, Connection, Error, Message};

use crate::account::MAX_LOGIN_BYTES;

const DESTINATION: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const LOGIN_COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const UNREADABLE: &str = "could not read the desktop keyring. Unlock it or restore Secret Service access, then retry `agyswap add`";
const UNIX_REQUIRED: &str = "desktop keyring import requires a Unix D-Bus session socket. Set DBUS_SESSION_BUS_ADDRESS to a single Unix socket address or run `agyswap add` from your local desktop session";

pub fn login() -> Result<Option<Vec<u8>>> {
    future::block_on(future::race(lookup(), async {
        Timer::after(Duration::from_secs(5)).await;
        bail!(
            "desktop keyring lookup timed out. Check your desktop keyring, then retry `agyswap add`"
        )
    }))
}

fn session_address(explicit: Option<&OsStr>, runtime: &Path) -> Result<Option<Address>> {
    let mut record;
    let address = if let Some(explicit) = explicit.filter(|address| !address.is_empty()) {
        explicit.to_str().ok_or_else(|| anyhow!("{UNREADABLE}"))?
    } else {
        let socket = runtime.join("bus");
        if socket.try_exists().map_err(|_| anyhow!("{UNREADABLE}"))? {
            return Ok(Some(Address::new(Transport::Unix(Unix::new(
                UnixSocket::File(socket),
            )))));
        }

        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(runtime.join("dbus-session"))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => bail!("{UNREADABLE}"),
        };
        ensure!(
            file.metadata().is_ok_and(|info| info.is_file()),
            "{UNREADABLE}"
        );
        const MAX_ADDRESS_FILE_BYTES: u64 = 4_096;
        record = String::new();
        file.take(MAX_ADDRESS_FILE_BYTES + 1)
            .read_to_string(&mut record)
            .map_err(|_| anyhow!("{UNREADABLE}"))?;
        ensure!(
            record.len() as u64 <= MAX_ADDRESS_FILE_BYTES,
            "{UNREADABLE}"
        );
        let Some(address) = record.strip_prefix("DBUS_SESSION_BUS_ADDRESS=") else {
            return Ok(None);
        };
        address.trim_end_matches(['\r', '\n'])
    };
    if address.is_empty() {
        return Ok(None);
    }
    // zbus parses one address and can consume a list separator as part of its path.
    ensure!(!address.contains(';'), "{UNIX_REQUIRED}");
    let address: Address = address.parse().map_err(|_| anyhow!("{UNIX_REQUIRED}"))?;
    ensure!(
        matches!(address.transport(), Transport::Unix(_)),
        "{UNIX_REQUIRED}"
    );
    Ok(Some(address))
}

async fn lookup() -> Result<Option<Vec<u8>>> {
    // AGY's Go D-Bus client looks in /run/user by UID, independent of XDG_RUNTIME_DIR.
    let runtime = format!("/run/user/{}", getuid().as_raw());
    let Some(address) = session_address(
        env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        Path::new(&runtime),
    )?
    else {
        return Ok(None);
    };
    let builder =
        zbus::connection::Builder::address(address).map_err(|_| anyhow!("{UNREADABLE}"))?;
    let bus = match builder.build().await {
        Ok(bus) => bus,
        Err(Error::Connection(error, _) | Error::InputOutput(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(_) => bail!("{UNREADABLE}"),
    };

    let reply = bus
        .call_method(
            Some(DESTINATION),
            SERVICE_PATH,
            Some(PROPERTIES),
            "Get",
            &(SERVICE, "Collections"),
        )
        .await;
    let collections: Vec<OwnedObjectPath> = match reply {
        Ok(reply) => property(reply)?,
        Err(Error::MethodError(name, _, _))
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) =>
        {
            return Ok(None);
        }
        Err(_) => bail!("{UNREADABLE}"),
    };
    let default;
    let collection = if collections
        .iter()
        .any(|path| path.as_str() == LOGIN_COLLECTION)
    {
        LOGIN_COLLECTION
    } else {
        default = bus
            .call_method(
                Some(DESTINATION),
                SERVICE_PATH,
                Some(SERVICE),
                "ReadAlias",
                &("default",),
            )
            .await
            .ok()
            .and_then(|reply| reply.body().deserialize::<OwnedObjectPath>().ok())
            .ok_or_else(|| anyhow!("{UNREADABLE}"))?;
        if default.as_str() == "/" {
            return Ok(None);
        }
        default.as_str()
    };

    check_unlocked(&bus, collection, COLLECTION).await?;
    let attributes = HashMap::from([("service", "gemini"), ("username", "antigravity")]);
    let items: Vec<OwnedObjectPath> = bus
        .call_method(
            Some(DESTINATION),
            collection,
            Some(COLLECTION),
            "SearchItems",
            &(attributes,),
        )
        .await
        .ok()
        .and_then(|reply| reply.body().deserialize().ok())
        .ok_or_else(|| anyhow!("{UNREADABLE}"))?;
    let item = match items.as_slice() {
        [] => return Ok(None),
        [item] => item.as_str(),
        _ => bail!("multiple AGY sign-ins are stored in the selected desktop keyring collection"),
    };
    check_unlocked(&bus, item, ITEM).await?;

    // The "plain" Secret Service session sends the record over the session bus.
    let (_, session): (OwnedValue, OwnedObjectPath) = bus
        .call_method(
            Some(DESTINATION),
            SERVICE_PATH,
            Some(SERVICE),
            "OpenSession",
            &("plain", Value::from("")),
        )
        .await
        .ok()
        .and_then(|reply| reply.body().deserialize().ok())
        .ok_or_else(|| anyhow!("{UNREADABLE}"))?;
    let (returned_session, parameters, bytes, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) = bus
        .call_method(
            Some(DESTINATION),
            item,
            Some(ITEM),
            "GetSecret",
            &(&session,),
        )
        .await
        .ok()
        .and_then(|reply| reply.body().deserialize().ok())
        .ok_or_else(|| anyhow!("{UNREADABLE}"))?;
    ensure!(
        returned_session == session && parameters.is_empty(),
        "{UNREADABLE}"
    );
    ensure!(
        bytes.len() <= MAX_LOGIN_BYTES,
        "native agy sign-in is too large"
    );
    Ok(Some(bytes))
}

async fn check_unlocked(bus: &Connection, path: &str, interface: &str) -> Result<()> {
    let reply = bus
        .call_method(
            Some(DESTINATION),
            path,
            Some(PROPERTIES),
            "Get",
            &(interface, "Locked"),
        )
        .await
        .map_err(|_| anyhow!("{UNREADABLE}"))?;
    ensure!(
        !property::<bool>(reply)?,
        "the desktop keyring sign-in is locked. Unlock the keyring, then retry `agyswap add`"
    );
    Ok(())
}

fn property<T: TryFrom<OwnedValue>>(reply: Message) -> Result<T> {
    reply
        .body()
        .deserialize::<OwnedValue>()
        .ok()
        .and_then(|value| value.try_into().ok())
        .ok_or_else(|| anyhow!("{UNREADABLE}"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn session_discovery_prefers_explicit_address_then_socket_then_legacy_file() {
        let runtime = tempfile::tempdir().unwrap();
        let runtime = runtime.path();
        let expected = "unix:abstract=/tmp/fixture-dbus";
        assert!(session_address(None, runtime).unwrap().is_none());
        fs::write(
            runtime.join("dbus-session"),
            format!("DBUS_SESSION_BUS_ADDRESS={expected}\r\n"),
        )
        .unwrap();
        for explicit in [None, Some(OsStr::new(""))] {
            assert_eq!(
                session_address(explicit, runtime)
                    .unwrap()
                    .unwrap()
                    .to_string(),
                expected
            );
        }

        let path = runtime.join("bus");
        let _listener = UnixListener::bind(&path).unwrap();
        let address = session_address(None, runtime).unwrap().unwrap();
        assert!(
            matches!(address.transport(), Transport::Unix(unix) if unix.path() == &UnixSocket::File(path))
        );

        let explicit = "unix:path=/fixture/explicit-bus";
        assert_eq!(
            session_address(Some(OsStr::new(explicit)), runtime)
                .unwrap()
                .unwrap()
                .to_string(),
            explicit
        );

        let escaped = "unix:path=/fixture/semicolon%3bpath";
        let address = session_address(Some(OsStr::new(escaped)), runtime)
            .unwrap()
            .unwrap();
        assert!(matches!(address.transport(), Transport::Unix(_)));
    }

    #[test]
    fn rejects_non_unix_transports_and_address_lists() {
        let runtime = tempfile::tempdir().unwrap();
        let runtime = runtime.path();
        let rejected_addresses = [
            "tcp:host=127.0.0.1,port=12345",
            "unixexec:path=/bin/false",
            "autolaunch:",
            "unix:path=/fixture/missing;tcp:host=127.0.0.1,port=12345",
            "unix:path=/fixture/missing;unix:path=/fixture/other",
        ];
        for address in rejected_addresses {
            fs::write(
                runtime.join("dbus-session"),
                format!("DBUS_SESSION_BUS_ADDRESS={address}\n"),
            )
            .unwrap();
            let rejected = session_address(None, runtime).unwrap_err();
            assert_eq!(rejected.to_string(), UNIX_REQUIRED);
        }

        let _listener = UnixListener::bind(runtime.join("bus")).unwrap();
        for address in rejected_addresses {
            let rejected = session_address(Some(OsStr::new(address)), runtime).unwrap_err();
            assert_eq!(rejected.to_string(), UNIX_REQUIRED);
        }
    }
}

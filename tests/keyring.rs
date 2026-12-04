use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Str};

const SERVICE: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const DEFAULT: &str = "/org/freedesktop/secrets/collection/desktop";
const LOGIN_ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const DEFAULT_ITEM: &str = "/org/freedesktop/secrets/collection/desktop/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";
const LOGIN_RECORD: &[u8] =
    br#"{"id_token_email":"login@example.invalid","token":{"refresh_token":"mock-login"}}"#;
const DEFAULT_RECORD: &[u8] =
    br#"{"id_token_email":"default@example.invalid","token":{"refresh_token":"mock-default"}}"#;
const FALLBACK_RECORD: &[u8] =
    br#"{"id_token_email":"fallback@example.invalid","token":{"refresh_token":"mock-fallback"}}"#;

const LOGIN_EXISTS: u8 = 0;
const NO_LOGIN: u8 = 1;
const EMPTY_LOGIN: u8 = 2;
const LOCKED_LOGIN: u8 = 3;
const AMBIGUOUS: u8 = 4;

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

struct Service(Arc<AtomicU8>);

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    #[zbus(property)]
    fn collections(&self) -> Vec<OwnedObjectPath> {
        let mut collections = vec![path(DEFAULT)];
        if self.0.load(Ordering::Relaxed) != NO_LOGIN {
            collections.push(path(LOGIN));
        }
        collections
    }

    fn read_alias(&self, alias: &str) -> OwnedObjectPath {
        assert_eq!(alias, "default");
        path(DEFAULT)
    }

    #[zbus(out_args("output", "result"))]
    fn open_session(&self, mechanism: &str, _input: OwnedValue) -> (OwnedValue, OwnedObjectPath) {
        assert_eq!(mechanism, "plain");
        (Str::from("").into(), path(SESSION))
    }
}

struct Collection {
    item: &'static str,
    mode: Arc<AtomicU8>,
}

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        self.item == LOGIN_ITEM && self.mode.load(Ordering::Relaxed) == LOCKED_LOGIN
    }

    fn search_items(&self, attrs: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        assert_eq!(attrs.get("service").map(String::as_str), Some("gemini"));
        assert_eq!(
            attrs.get("username").map(String::as_str),
            Some("antigravity")
        );
        if self.item == LOGIN_ITEM {
            match self.mode.load(Ordering::Relaxed) {
                EMPTY_LOGIN => return Vec::new(),
                AMBIGUOUS => {
                    return vec![
                        path(LOGIN_ITEM),
                        path("/org/freedesktop/secrets/collection/login/2"),
                    ];
                }
                _ => {}
            }
        }
        vec![path(self.item)]
    }
}

struct Item(&'static [u8]);

#[derive(serde::Serialize, zbus::zvariant::Type)]
struct Secret<'a>(OwnedObjectPath, &'a [u8], &'a [u8], &'a str);

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }

    fn get_secret(&self, session: OwnedObjectPath) -> Secret<'_> {
        assert_eq!(session.as_str(), SESSION);
        Secret(session, &[], self.0, "text/plain")
    }
}

struct PrivateBus(Child);

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn expect_success(output: Output, email: &str) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(email));
}

#[test]
fn searches_only_the_native_collection_and_uses_fallback_only_when_absent() {
    let test = tempfile::tempdir().unwrap();
    let root = test.path();
    let config = root.join("bus.conf");
    fs::write(
        &config,
        r#"<busconfig>
          <type>session</type>
          <listen>unix:tmpdir=/tmp</listen>
          <policy context="default">
            <allow send_destination="*"/>
            <allow receive_sender="*"/>
            <allow own="*"/>
          </policy>
        </busconfig>"#,
    )
    .unwrap();
    let mut bus = PrivateBus(
        Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut address = String::new();
    BufReader::new(bus.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();
    assert!(address.starts_with("unix:"), "{address}");
    let native_dir = root.join(".gemini/antigravity-cli");
    fs::create_dir_all(&native_dir).unwrap();
    fs::write(native_dir.join("antigravity-oauth-token"), FALLBACK_RECORD).unwrap();
    let store = root.join("profiles-store");
    let import = || {
        Command::new(env!("CARGO_BIN_EXE_agyswap"))
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env("HOME", root)
            .env("AGY_SWAP_HOME", &store)
            .arg("add")
            .output()
            .unwrap()
    };

    expect_success(import(), "fallback@example.invalid");
    let mode = Arc::new(AtomicU8::new(LOGIN_EXISTS));
    let _connection = zbus::blocking::connection::Builder::address(address)
        .unwrap()
        .serve_at(SERVICE, Service(mode.clone()))
        .unwrap()
        .serve_at(
            LOGIN,
            Collection {
                item: LOGIN_ITEM,
                mode: mode.clone(),
            },
        )
        .unwrap()
        .serve_at(
            DEFAULT,
            Collection {
                item: DEFAULT_ITEM,
                mode: mode.clone(),
            },
        )
        .unwrap()
        .serve_at(LOGIN_ITEM, Item(LOGIN_RECORD))
        .unwrap()
        .serve_at(DEFAULT_ITEM, Item(DEFAULT_RECORD))
        .unwrap()
        .name("org.freedesktop.secrets")
        .unwrap()
        .build()
        .unwrap();

    expect_success(import(), "login@example.invalid");
    let saved = |name: &str| {
        store
            .join("profiles")
            .join(name)
            .join("home/.gemini/antigravity-cli/antigravity-oauth-token")
    };
    assert_eq!(fs::read(saved("account-2")).unwrap(), LOGIN_RECORD);
    mode.store(EMPTY_LOGIN, Ordering::Relaxed);
    expect_success(import(), "fallback@example.invalid");
    mode.store(NO_LOGIN, Ordering::Relaxed);
    expect_success(import(), "default@example.invalid");
    assert_eq!(fs::read(saved("account-3")).unwrap(), DEFAULT_RECORD);

    for (state, expected) in [
        (LOCKED_LOGIN, "keyring sign-in is locked"),
        (AMBIGUOUS, "multiple AGY sign-ins"),
    ] {
        mode.store(state, Ordering::Relaxed);
        let output = import();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn rejects_tcp_and_address_lists_before_connecting_or_reading_the_file_fallback() {
    let test = tempfile::tempdir().unwrap();
    let root = test.path();
    let native_dir = root.join(".gemini/antigravity-cli");
    fs::create_dir_all(&native_dir).unwrap();
    fs::write(native_dir.join("antigravity-oauth-token"), FALLBACK_RECORD).unwrap();
    let store = root.join("profiles-store");

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!(
        "tcp:host=127.0.0.1,port={}",
        listener.local_addr().unwrap().port()
    );
    let missing = root.join("missing-bus");
    let address_list = format!("unix:path={};{address}", missing.display());
    for rejected in [&address, &address_list] {
        let output = Command::new(env!("CARGO_BIN_EXE_agyswap"))
            .env("DBUS_SESSION_BUS_ADDRESS", rejected)
            .env("HOME", root)
            .env("AGY_SWAP_HOME", &store)
            .arg("add")
            .output()
            .unwrap();

        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("requires a Unix D-Bus session socket"),
            "{stderr}"
        );
        assert!(stderr.contains("DBUS_SESSION_BUS_ADDRESS"), "{stderr}");
        assert!(!stderr.contains(rejected.as_str()), "{stderr}");
        assert!(!store.join("profiles.json").exists());
        assert!(!store.join("profiles").exists());
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

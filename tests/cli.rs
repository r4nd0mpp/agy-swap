use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const SWAP: &str = env!("CARGO_BIN_EXE_agyswap");

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("agy-test");
        fs::write(&script, NATIVE).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(directory.path().join("home")).unwrap();
        Self(directory)
    }

    fn command(&self) -> Command {
        let root = self.0.path();
        let mut command = Command::new(SWAP);
        command
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env_remove("XDG_DATA_HOME")
            .env_remove("AGY_SWAP_HOME")
            .env("AGY_SWAP_BIN", root.join("agy-test"))
            .env("TEST_SWAP", SWAP)
            .env("TEST_PLAIN_HOME", root.join("home"))
            .env("TEST_LOG", root.join("native-calls"))
            .env("TEST_STORE", self.store())
            .env_remove("QUOTA_ERROR")
            .env_remove("QUOTA_EXHAUSTED")
            .env_remove("QUOTA_HANG")
            .env_remove("QUOTA_OVERSIZED")
            .env_remove("QUOTA_SIGNED_OUT")
            .env_remove("REFRESH_DURING_QUOTA")
            .env_remove("REREGISTER_DURING_QUOTA")
            .env_remove("REMOVE_DURING_QUOTA")
            .env_remove("SMART_AUTO_CHANGE_DURING_QUOTA")
            .env_remove("SWITCH_DURING_QUOTA")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/pretend/desktop-bus")
            .env("TEST_PLAIN_BUS", "unix:path=/pretend/desktop-bus")
            .env("ANTIGRAVITY_GEMINI_DIR", root.join("external"))
            .env("GEMINI_API_KEY", "test-value");
        command
    }

    fn store(&self) -> PathBuf {
        self.0.path().join("home/.local/share/agy-swap")
    }

    fn seed_legacy(&self, names: &[&str], disabled: &[&str]) {
        let store = self.store();
        if !store.exists() {
            fs::create_dir_all(&store).unwrap();
            fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let profiles: Vec<_> = names
            .iter()
            .map(|name| serde_json::json!({"name": name, "enabled": !disabled.contains(name)}))
            .collect();
        let registry = serde_json::json!({"active": names.first(), "profiles": profiles});
        fs::write(
            store.join("profiles.json"),
            serde_json::to_vec(&registry).unwrap(),
        )
        .unwrap();
    }

    fn registry(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.store().join("profiles.json")).unwrap()).unwrap()
    }

    fn assert_active(&self, name: &str) {
        assert_eq!(self.registry()["active"], name);
    }

    fn plain_login_file(&self) -> PathBuf {
        login_file(&self.0.path().join("home"))
    }

    fn saved_login_file(&self, name: &str) -> PathBuf {
        login_file(&self.store().join("profiles").join(name).join("home"))
    }

    fn take_native_calls(&self) -> String {
        let log = self.0.path().join("native-calls");
        let calls = fs::read_to_string(&log).unwrap();
        fs::remove_file(log).unwrap();
        calls
    }

    fn success(&self, args: &[&str]) -> String {
        success(self.command().args(args).output().unwrap())
    }

    fn start_remove(&self, number: &str) -> Child {
        self.command()
            .args(["rm", number])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn confirm_remove(&self, number: &str, input: &str) -> Output {
        let mut child = self.start_remove(number);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn remove(&self, number: &str, alias: &str) -> String {
        success(self.confirm_remove(number, &format!("{alias}\n")))
    }
}

fn login_file(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-cli/antigravity-oauth-token")
}

fn write_login(path: &Path, email: &str, credential: &str) -> Vec<u8> {
    write_login_with_grant(path, email, credential, "fixture-refresh")
}

fn write_login_with_grant(path: &Path, email: &str, credential: &str, grant: &str) -> Vec<u8> {
    let record = serde_json::to_vec(&serde_json::json!({
        "id_token_email": email,
        "token": {
            "access_token": credential,
            "refresh_token": grant,
            "token_type": "Bearer",
            "expiry": "2099-01-01T00:00:00Z"
        }
    }))
    .unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, &record).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    record
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn help_lists_only_the_public_commands_and_old_triggers_are_rejected() {
    let test = Fixture::new();
    let public_commands = |help: String| {
        help.split_once("Commands:\n")
            .unwrap()
            .1
            .split("\n\n")
            .next()
            .unwrap()
            .lines()
            .map(|line| line.split_whitespace().next().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let help = test.success(&["--help"]);
    assert_eq!(test.success(&[]), help);
    assert_eq!(
        public_commands(help),
        [
            "add", "use", "switch", "list", "current", "rename", "rm", "smart", "version", "update"
        ]
    );
    assert_eq!(
        public_commands(test.success(&["smart", "--help"])),
        ["auto", "switch"]
    );

    for args in [
        &["login", "alpha"][..],
        &["remove", "alpha"],
        &["enable", "alpha"],
        &["disable", "alpha"],
        &["status"],
        &["usage"],
        &["watch", "--once"],
        &["auto", "--once"],
        &["run", "alpha"],
        &["add", "alpha"],
        &["add", "--replace", "alpha"],
        &["switch"],
        &["switch", "alpha"],
        &["smart", "auto", "on"],
        &["--no-auto"],
        &["shell-launch", "--no-auto"],
        &["help"],
        &["smart", "help"],
    ] {
        let output = test.command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    assert!(!test.store().exists());
    assert!(!test.0.path().join("native-calls").exists());
}

#[test]
fn use_selects_current_list_position_for_future_launches() {
    let test = Fixture::new();
    test.seed_legacy(&["2", "beta", "alpha"], &["beta"]);

    let list = test.success(&["list"]);
    assert!(list.lines().any(|line| line == "1: 2 (active)"));
    assert!(list.lines().any(|line| line == "2: beta (disabled)"));
    assert_eq!(test.success(&["use", "2"]), "Selected profile: beta\n");
    assert_eq!(test.success(&["shell-launch", "--"]), "session beta\n");
    assert_eq!(test.success(&["switch", "1"]), "Selected profile: 2\n");
    assert_eq!(test.success(&["switch", "2"]), "Selected profile: beta\n");

    for command in ["use", "switch", "rm"] {
        for (number, message) in [
            ("0", "expected a positive integer"),
            ("-1", "expected a positive integer"),
            ("alpha", "expected a positive integer"),
            ("4", "profile number 4 is out of range"),
        ] {
            let before = fs::read(test.store().join("profiles.json")).unwrap();
            let output = test.command().args([command, number]).output().unwrap();
            assert!(!output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(message), "{stderr}");
            assert!(stderr.contains("agyswap list"), "{stderr}");
            assert_eq!(
                fs::read(test.store().join("profiles.json")).unwrap(),
                before
            );
        }
    }

    test.remove("1", "2");
    test.assert_active("beta");
    assert_eq!(test.success(&["use", "2"]), "Selected profile: alpha\n");
}

#[test]
fn removing_active_rows_falls_back_to_enabled_then_disabled_then_plain() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "disabled", "beta", "gamma"], &["disabled"]);
    test.success(&["use", "4"]);
    assert_eq!(
        test.remove("4", "gamma"),
        "Unregistered profile \"gamma\". Its local data was kept.\nSelected profile: alpha\n"
    );
    test.remove("1", "alpha");
    test.assert_active("beta");
    assert!(test.success(&["list"]).contains("2: beta (active)"));
    test.remove("2", "beta");
    test.assert_active("disabled");
    assert!(
        test.success(&["list"])
            .contains("1: disabled (active) (disabled)")
    );
    assert!(
        test.remove("1", "disabled")
            .contains("No profile is selected.")
    );
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");
}

#[test]
fn remove_requires_the_exact_alias_and_shows_the_resolved_account() {
    let test = Fixture::new();
    write_login(&test.plain_login_file(), "alice@example.invalid", "fixture");
    test.success(&["add"]);
    let registry = test.store().join("profiles.json");
    let before = fs::read(&registry).unwrap();

    for input in ["", "\n", "1\n", "other\n", "account-1 \n"] {
        let output = test.confirm_remove("1", input);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(concat!(
            "Unregister profile 1 (account-1, alice@example.invalid)? ",
            "Type the alias \"account-1\" to confirm:"
        )));
        assert!(stderr.contains("profile alias did not match. Removal cancelled"));
        assert_eq!(fs::read(&registry).unwrap(), before);
        assert!(test.saved_login_file("account-1").exists());
    }
}

#[test]
fn remove_while_waiting_rejects_a_shifted_row_or_a_recreated_registration() {
    for recreate in [false, true] {
        let test = Fixture::new();
        let plain = test.plain_login_file();
        write_login(&plain, "alice@example.invalid", "fixture-alice");
        test.success(&["add"]);
        if !recreate {
            write_login(&plain, "bob@example.invalid", "fixture-bob");
            test.success(&["add"]);
        }

        let mut pending = test.start_remove("1");
        let mut stderr = BufReader::new(pending.stderr.take().unwrap());
        let mut diagnostic = String::new();
        stderr.read_line(&mut diagnostic).unwrap();
        assert!(diagnostic.contains("Unregister profile 1 (account-1, alice@example.invalid)"));

        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(test.store().join("profiles.lock"))
            .unwrap();
        lock.try_lock().expect("confirmation held the write lock");
        drop(lock);
        test.remove("1", "account-1");
        if recreate {
            test.success(&["add"]);
        }
        let before = test.registry();
        assert_eq!(
            before["profiles"][0]["name"],
            if recreate { "account-1" } else { "account-2" }
        );

        pending
            .stdin
            .take()
            .unwrap()
            .write_all(b"account-1\n")
            .unwrap();
        stderr.read_to_string(&mut diagnostic).unwrap();
        let output = pending.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(diagnostic.contains("profile number 1 changed while awaiting confirmation"));
        assert!(diagnostic.contains("agyswap list"));
        assert_eq!(test.registry(), before);
    }
}

#[test]
fn remove_reports_committed_rows_when_registry_directory_cannot_be_synced() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    let store = test.store();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o300)).unwrap();
    // Privileged test runners can still open a directory without read permission.
    let can_open_directory = fs::File::open(&store).is_ok();
    let removed = test.confirm_remove("1", "alpha\n");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();

    if !can_open_directory {
        let warning = String::from_utf8_lossy(&removed.stderr);
        assert!(
            warning.contains("syncing the registry directory failed"),
            "{warning}"
        );
        assert!(
            warning.contains("`agyswap list` before retrying"),
            "{warning}"
        );
    }
    assert_eq!(
        success(removed),
        "Unregistered profile \"alpha\". Its local data was kept.\nSelected profile: beta\n"
    );
    assert_eq!(test.registry()["profiles"][0]["name"], "beta");
}

#[test]
fn plain_fallback_allows_concurrent_sessions() {
    let test = Fixture::new();
    test.seed_legacy(&["default"], &[]);
    fs::write(
        test.store().join("profiles.json"),
        r#"{"active":"default","profiles":[{"name":"default","enabled":true,"source":"linked"}]}"#,
    )
    .unwrap();
    let mut linked = test
        .command()
        .args(["shell-launch", "--", "hold"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(linked.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");

    test.remove("1", "default");
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");
    drop(linked.stdin.take());
    assert!(linked.wait().unwrap().success());
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");
    assert_eq!(
        test.take_native_calls(),
        "run plain\nrun plain\nrun plain\n"
    );
}

#[test]
fn shell_launch_uses_saved_selection_without_quota_checks() {
    let test = Fixture::new();
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");

    test.seed_legacy(&["alpha", "beta"], &[]);
    for (number, name) in [("2", "beta"), ("1", "alpha")] {
        test.success(&["use", number]);
        assert_eq!(
            test.success(&["shell-launch", "--"]),
            format!("session {name}\n")
        );
    }
    assert_eq!(test.take_native_calls(), "run plain\nrun beta\nrun alpha\n");
}

#[test]
fn smart_auto_controls_launches_and_persists_rotation() {
    let test = Fixture::new();
    test.success(&["smart", "auto"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");
    assert_eq!(test.take_native_calls(), "run plain\n");
    let plain = test.plain_login_file();
    write_login(&plain, "alpha@example.invalid", "fixture-alpha");
    test.success(&["add"]);
    write_login(&plain, "beta@example.invalid", "fixture-beta");
    test.success(&["add"]);

    assert_eq!(test.success(&["shell-launch", "--"]), "session account-1\n");
    assert_eq!(test.take_native_calls(), "usage account-1\nrun account-1\n");
    let launch = || {
        success(
            test.command()
                .args(["shell-launch", "--"])
                .env("QUOTA_EXHAUSTED", "account-1")
                .output()
                .unwrap(),
        )
    };
    assert_eq!(launch(), "session account-2\n");
    test.assert_active("account-2");
    assert_eq!(
        test.take_native_calls(),
        "usage account-1\nusage account-2\nrun account-2\n"
    );

    test.success(&["smart", "auto", "off"]);
    test.success(&["use", "1"]);
    assert_eq!(launch(), "session account-1\n");
    test.assert_active("account-1");
    assert_eq!(test.take_native_calls(), "run account-1\n");
}

#[test]
fn smart_auto_off_during_preflight_prevents_rotation() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    for change in ["off", "off-on"] {
        test.success(&["smart", "auto"]);
        let output = test
            .command()
            .args(["shell-launch", "--"])
            .env("QUOTA_EXHAUSTED", "alpha")
            .env("SMART_AUTO_CHANGE_DURING_QUOTA", change)
            .output()
            .unwrap();
        assert_eq!(success(output), "session alpha\n");
        test.assert_active("alpha");
        assert_eq!(
            test.take_native_calls(),
            "usage alpha\nusage beta\nrun alpha\n"
        );
    }

    let output = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "alpha")
        .output()
        .unwrap();
    assert_eq!(success(output), "session beta\n");
}

#[test]
fn smart_switch_picks_best_comparable_enabled_profile_and_keeps_current_on_ties() {
    let test = Fixture::new();
    test.seed_legacy(
        &[
            "alpha",
            "beta",
            "disabled",
            "unavailable",
            "gamma",
            "depleted",
            "best",
            "tied",
        ],
        &["disabled"],
    );
    test.success(&["smart", "auto", "off"]);
    let smart_switch = || {
        test.command()
            .args(["smart", "switch"])
            .env("QUOTA_ERROR", "unavailable")
            .env("QUOTA_EXHAUSTED", "depleted")
            .output()
            .unwrap()
    };

    let output = smart_switch();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("quota bucket IDs differ"), "{stderr}");
    assert!(stderr.contains("profile \"unavailable\" (quota unavailable)"));
    assert!(!stderr.contains("fixture-sensitive"));
    assert_eq!(success(output), "Selected profile: best\n");
    test.assert_active("best");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nusage unavailable\nusage gamma\nusage depleted\nusage best\nusage tied\n"
    );

    test.success(&["switch", "8"]);
    let registry = test.store().join("profiles.json");
    let selected = fs::read(&registry).unwrap();
    assert_eq!(success(smart_switch()), "Selected profile: tied\n");
    test.assert_active("tied");
    assert_eq!(fs::read(&registry).unwrap(), selected);
}

#[test]
fn smart_switch_requires_consistent_quota_when_current_cannot_report() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta", "best"], &[]);
    let smart_switch = || {
        test.command()
            .args(["smart", "switch"])
            .env("QUOTA_ERROR", "alpha")
            .output()
            .unwrap()
    };
    assert_eq!(success(smart_switch()), "Selected profile: best\n");
    test.seed_legacy(&["alpha", "beta", "best", "gamma"], &[]);
    let output = smart_switch();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot compare quota"));
    test.assert_active("alpha");
}

#[test]
fn managed_launch_preserves_native_arguments_and_environment() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    assert!(test.success(&["list"]).starts_with("1: alpha (active)\n"));
    assert!(!test.0.path().join("home/.gemini").exists());
    assert_eq!(test.success(&["shell-launch", "--"]), "session alpha\n");

    let non_utf8 = OsString::from_vec(vec![0xff]);
    let args = [
        OsStr::new("spaces and *"),
        OsStr::new(""),
        OsStr::new("--"),
        OsStr::new("--no-auto"),
        &non_utf8,
    ];
    let output = test
        .command()
        .args(["shell-launch", "--", "inspect"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let fields: Vec<_> = output
        .stdout
        .strip_suffix(&[0])
        .unwrap()
        .split(|byte| *byte == 0)
        .collect();
    assert_eq!(fields[0], test.0.path().as_os_str().as_bytes());
    let profile = test.store().join("profiles/alpha");
    for (field, directory) in fields[1..6]
        .iter()
        .zip(["home", "config", "data", "cache", "state"])
    {
        assert_eq!(*field, profile.join(directory).as_os_str().as_bytes());
    }
    assert!(fields[6].starts_with(b"unix:path=/dev/null/agy-swap-"));
    assert_eq!(&fields[7..9], &[b"".as_slice(), b"".as_slice()]);
    assert_eq!(&fields[9..], &args.map(OsStrExt::as_bytes));
    assert_eq!(
        test.command()
            .args(["shell-launch", "--", "exit-code"])
            .status()
            .unwrap()
            .code(),
        Some(42)
    );
    assert_eq!(
        test.command()
            .args(["shell-launch", "--", "signal"])
            .status()
            .unwrap()
            .signal(),
        Some(15)
    );
}

#[test]
fn case_distinct_profiles_preserve_separate_local_data() {
    let test = Fixture::new();
    test.seed_legacy(&["work", "Work"], &[]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session work\n");
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session ~work\n");
    let lower = test.store().join("profiles/work/home/history");
    let upper = test.store().join("profiles/~work/home/history");
    fs::write(&lower, b"lowercase profile").unwrap();
    fs::write(&upper, b"uppercase profile").unwrap();
    assert_eq!(fs::read(lower).unwrap(), b"lowercase profile");
    assert_eq!(fs::read(upper).unwrap(), b"uppercase profile");
}

#[test]
fn active_native_session_allows_concurrent_sessions_and_blocks_mutations() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    let mut child = test
        .command()
        .args(["shell-launch", "--", "hold"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");

    // Concurrent sessions and quota checks on the same profile succeed.
    assert_eq!(test.success(&["shell-launch", "--"]), "session alpha\n");
    let listing = test.success(&["list"]);
    assert!(listing.contains("1: alpha (active)\n  └ 7d:  10% reset time unavailable\n"));
    assert!(listing.contains("2: beta\n  └ 7d:  70% reset time unavailable\n"));

    // Even if a running session atomically replaces a shared config file,
    // launching another session on the same profile still succeeds.
    let alpha_settings = test
        .store()
        .join("profiles/alpha/home/.gemini/antigravity-cli/settings.json");
    fs::write(&alpha_settings, r#"{"colorScheme":"dark"}"#).unwrap();
    assert_eq!(test.success(&["shell-launch", "--"]), "session alpha\n");

    // Mutating an active profile (rename) is blocked, while another profile is unaffected.
    let busy_rename = test
        .command()
        .args(["rename", "1", "alpha-new"])
        .output()
        .unwrap();
    assert!(!busy_rename.status.success());
    assert!(
        String::from_utf8_lossy(&busy_rename.stderr).contains("busy with another agy invocation")
    );
    assert_eq!(
        test.success(&["rename", "2", "beta-new"]),
        "Renamed profile \"beta\" to \"beta-new\".\n"
    );

    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());

    // Once no sessions are active, mutation succeeds and shared config files re-link cleanly.
    assert_eq!(test.success(&["shell-launch", "--"]), "session alpha\n");
    assert!(
        fs::symlink_metadata(&alpha_settings)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        test.success(&["rename", "1", "alpha-new"]),
        "Renamed profile \"alpha\" to \"alpha-new\".\n"
    );

    // An exclusive lock on a profile (as held by `add` or `rename`) blocks launches
    // and quota checks on that profile only.
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(test.store().join("profiles/alpha-new/session.lock"))
        .unwrap();
    rustix::fs::fcntl_lock(
        &lock_file,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .unwrap();
    let blocked = test
        .command()
        .args(["shell-launch", "--"])
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("busy with another agy invocation"));
    let blocked_listing = test.success(&["list"]);
    assert!(blocked_listing.contains("busy with another agy invocation"));
    assert!(blocked_listing.contains("2: beta-new\n  └ 7d:  90% reset time unavailable\n"));
    drop(lock_file);

    assert_eq!(test.success(&["shell-launch", "--"]), "session alpha-new\n");
}

#[test]
fn native_descendant_does_not_keep_profile_busy() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha"], &[]);
    let release = test.0.path().join("release-descendant");
    let mut native = test
        .command()
        .args(["shell-launch", "--", "fork-descendant"])
        .arg(&release)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(native.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    assert!(native.wait().unwrap().success());

    // Exclusive profile mutation succeeds even while the forked descendant is alive.
    let renamed = test
        .command()
        .args(["rename", "1", "alpha-renamed"])
        .output()
        .unwrap();
    fs::write(release, b"").unwrap();
    assert_eq!(stdout.read_line(&mut line).unwrap(), 0);
    assert_eq!(
        success(renamed),
        "Renamed profile \"alpha\" to \"alpha-renamed\".\n"
    );
}

#[test]
fn list_reports_native_quota_and_continues_past_unavailable_profiles() {
    let test = Fixture::new();
    let empty = test.success(&["list"]);
    assert!(empty.contains("No profiles are registered"));
    assert!(empty.contains("`agyswap add`"));
    assert!(!test.0.path().join("native-calls").exists());

    test.seed_legacy(&["gamma", "beta", "stalled", "failed", "alpha"], &["beta"]);

    let initial = success(
        test.command()
            .arg("list")
            .env("QUOTA_UNMEASURED", "stalled")
            .env("QUOTA_ERROR", "failed")
            .output()
            .unwrap(),
    );
    assert!(initial.contains("2: beta (disabled)\n  └ 7d:  70% reset time unavailable\n"));
    assert!(initial.contains(concat!(
        "3: stalled\n",
        "  Quota unavailable (no measured quota buckets)\n",
    )));
    let calls = "usage gamma\nusage beta\nusage stalled\nusage failed\nusage alpha\n";
    assert_eq!(test.take_native_calls(), calls);

    let start = Instant::now();
    let output = test
        .command()
        .arg("list")
        .env("TZ", "UTC-1")
        .env("QUOTA_SIGNED_OUT", "beta")
        .env("QUOTA_HANG", "stalled")
        .env("QUOTA_ERROR", "failed")
        .output()
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(20));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-sensitive"));
    let listing = success(output);
    let (before, after) = listing.split_once("  Last seen: ").unwrap();
    assert_eq!(
        before,
        concat!(
            "1: gamma (active)\n",
            "  Gemini\n",
            "    ├ 5h: 72.5% reset time unavailable\n",
            "    ├ 7d:   90% reset Dec 7 2000 20:00\n",
            "    └ 1d:   70% reset time unavailable\n",
            "  Claude/GPT\n",
            "    ├ 5h:         80% reset time unavailable\n",
            "    ├ 7d:        100% reset time unavailable\n",
            "    ├ Review:     75% reset time unavailable\n",
            "    └ token-cap:  90% reset time unavailable\n",
            "2: beta (disabled)\n",
            "  Quota unavailable (re-login required). Select it with `agyswap use 2`, then sign in with `agy`.\n",
        )
    );
    let (last_seen, other_profiles) = after.split_once('\n').unwrap();
    assert!(last_seen.starts_with("70.0% remaining (lowest measured bucket, "));
    assert!(last_seen.ends_with(" ago)"));
    assert_eq!(
        other_profiles,
        concat!(
            "3: stalled\n",
            "  Quota unavailable (agy usage timed out)\n",
            "4: failed\n",
            "  Quota unavailable\n",
            "5: alpha\n",
            "  └ 7d:  10% reset time unavailable\n",
        )
    );
    assert_eq!(test.take_native_calls(), calls);
    test.assert_active("gamma");
}

#[test]
fn list_discards_quota_for_a_removed_registration() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha"], &[]);
    write_login(
        &test.plain_login_file(),
        "beta@example.invalid",
        "fixture-beta",
    );
    test.success(&["add"]);
    let measured = success(
        test.command()
            .arg("list")
            .env("REMOVE_DURING_QUOTA", "account-1:2")
            .output()
            .unwrap(),
    );
    assert!(measured.contains(concat!(
        "2: beta@example.invalid [account-1]\n",
        "  Quota unavailable (profile sign-in changed during listing)\n",
    )));
    assert!(!measured.contains("7d:  90%"));

    test.success(&["add"]);
    let listing = success(
        test.command()
            .arg("list")
            .env("QUOTA_SIGNED_OUT", "account-1")
            .output()
            .unwrap(),
    );
    assert!(
        listing.contains(
            "2: beta@example.invalid [account-1]\n  Quota unavailable (re-login required)"
        )
    );
    assert!(!listing.contains("Last seen"));
}

#[test]
fn list_uses_the_current_quota_cache_after_another_row_changes_a_sign_in() {
    let test = Fixture::new();
    test.seed_legacy(&["beta"], &[]);
    let plain = test.plain_login_file();
    write_login(&plain, "alpha@example.invalid", "fixture-alpha");
    test.success(&["add"]);
    assert!(test.success(&["list"]).contains("7d:  90%"));
    assert_eq!(test.take_native_calls(), "usage beta\nusage account-1\n");

    write_login_with_grant(
        &plain,
        "alpha@example.invalid",
        "fixture-new",
        "fixture-new-grant",
    );
    let listing = success(
        test.command()
            .arg("list")
            .env("REFRESH_DURING_QUOTA", "beta")
            .env("QUOTA_SIGNED_OUT", "account-1")
            .output()
            .unwrap(),
    );
    assert!(listing.contains("7d:  70%"), "{listing}");
    assert!(listing.contains(
        "Quota unavailable (re-login required). Sign in with `command agy`, then run `agyswap add`."
    ));
    assert!(!listing.contains("Last seen"));
    assert_eq!(test.take_native_calls(), "usage beta\nusage account-1\n");
}

#[test]
fn bare_add_saves_distinct_sign_ins_and_refreshes_the_same_email() {
    let test = Fixture::new();
    let failed = test.command().arg("add").output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("Run `command agy` to sign in"));
    assert!(!test.store().join("profiles.json").exists());

    let plain = test.plain_login_file();
    fs::create_dir_all(plain.parent().unwrap()).unwrap();
    fs::write(&plain, r#"{"token":"fixture-invalid-secret"}"#).unwrap();
    let malformed = test.command().arg("add").output().unwrap();
    assert!(!malformed.status.success());
    let stderr = String::from_utf8_lossy(&malformed.stderr);
    assert!(stderr.contains("unsupported record format"));
    assert!(!stderr.contains("fixture-invalid-secret"));
    assert!(!test.store().join("profiles.json").exists());

    let first = write_login(&plain, "Alice@example.invalid", "fixture-first");
    let saved = test.success(&["add"]);
    assert_eq!(
        saved,
        "Saved alice@example.invalid as profile \"account-1\".\n"
    );
    let alice = test.saved_login_file("account-1");
    assert!(fs::read(&alice).unwrap() == first);
    assert!(fs::read(&plain).unwrap() == first);
    assert_eq!(
        fs::metadata(&alice).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let history = alice.with_file_name("history");
    fs::write(&history, "previous conversation").unwrap();

    let second = write_login(&plain, "bob@example.invalid", "fixture-second");
    assert_eq!(
        test.success(&["add"]),
        "Saved bob@example.invalid as profile \"account-2\".\n"
    );
    let bob = test.saved_login_file("account-2");
    assert!(fs::read(&bob).unwrap() == second);
    assert!(fs::read(&alice).unwrap() == first);
    assert!(fs::read(&plain).unwrap() == second);
    test.assert_active("account-1");
    test.success(&["switch", "2"]);

    let refreshed = write_login(&plain, "alice@Example.invalid", "fixture-refresh-alice");
    assert_eq!(
        test.success(&["add"]),
        "Refreshed alice@example.invalid in profile \"account-1\".\n"
    );
    assert!(fs::read(&alice).unwrap() == refreshed);
    assert!(fs::read(&bob).unwrap() == second);
    assert_eq!(
        fs::read_to_string(&history).unwrap(),
        "previous conversation"
    );
    test.assert_active("account-2");
    let registry = fs::read_to_string(test.store().join("profiles.json")).unwrap();
    assert!(!registry.contains("fixture-"));
    assert!(!test.0.path().join("native-calls").exists());

    test.success(&["use", "1"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-1\n");
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-2\n");
    assert_eq!(test.take_native_calls(), "run account-1\nrun account-2\n");

    let list = test.success(&["list"]);
    assert!(list.contains(concat!(
        "1: alice@example.invalid [account-1]\n",
        "  └ 7d:  90% reset time unavailable\n",
    )));
    assert!(list.contains(concat!(
        "2: bob@example.invalid [account-2] (active)\n",
        "  └ 7d:  90% reset time unavailable\n",
    )));
    assert_eq!(
        test.take_native_calls(),
        "usage account-1\nusage account-2\n"
    );
    let signed_out = success(
        test.command()
            .arg("list")
            .env("QUOTA_SIGNED_OUT", "account-1")
            .output()
            .unwrap(),
    );
    assert!(signed_out.contains("Quota unavailable (re-login required)"));
    assert!(signed_out.contains("Last seen: 90.0% remaining"));
    assert!(signed_out.contains(concat!(
        "2: bob@example.invalid [account-2] (active)\n",
        "  └ 7d:  90% reset time unavailable\n",
    )));
    assert_eq!(
        test.take_native_calls(),
        "usage account-1\nusage account-2\n"
    );

    let changed = write_login_with_grant(
        &plain,
        "alice@example.invalid",
        "fixture-new",
        "fixture-new-grant",
    );
    assert!(test.success(&["add"]).contains("Refreshed alice"));
    assert_eq!(test.registry()["profiles"][0]["auth_generation"], 1);
    assert!(fs::read(&bob).unwrap() == second);
    assert!(fs::read(&alice).unwrap() == changed);
    let listing = success(
        test.command()
            .arg("list")
            .env("QUOTA_SIGNED_OUT", "account-1")
            .output()
            .unwrap(),
    );
    assert!(!listing.contains("Last seen"));
    test.take_native_calls();
    test.success(&["list"]);
    test.take_native_calls();

    write_login(&alice, "bob@example.invalid", "fixture-wrong-account");
    let mismatched = test.success(&["list"]);
    assert!(mismatched.contains("Quota unavailable (re-login required)"));
    assert!(mismatched.contains("Last seen: 90.0% remaining"));
    assert_eq!(test.take_native_calls(), "usage account-2\n");

    test.remove("1", "account-1");
    let list = test.success(&["list"]);
    assert!(!list.contains("alice@example.invalid"));
    assert!(list.contains("1: bob@example.invalid [account-2] (active)"));
    assert_eq!(
        test.success(&["add"]),
        "Saved alice@example.invalid as profile \"account-1\".\n"
    );
    assert!(fs::read(&alice).unwrap() == changed);
    assert_eq!(
        fs::read_to_string(&history).unwrap(),
        "previous conversation"
    );
    test.assert_active("account-2");
}

#[test]
fn pending_first_save_reserves_its_alias_and_reuses_it_on_retry() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    let original = write_login(&plain, "alice@example.invalid", &"a".repeat(8_192));
    let mut limited = test.command();
    // The registry reservation fits under the limit. The captured login does not.
    unsafe {
        limited.pre_exec(|| {
            use rustix::process::{Resource, Rlimit, setrlimit};
            setrlimit(
                Resource::Fsize,
                Rlimit {
                    current: Some(1_024),
                    maximum: Some(1_024),
                },
            )?;
            Ok(())
        });
    }
    let failed = limited.arg("add").output().unwrap();
    assert!(!failed.status.success());
    assert!(
        test.success(&["list"])
            .contains("No profiles are registered")
    );
    let registry = fs::read_to_string(test.store().join("profiles.json")).unwrap();
    assert!(registry.contains("pending_accounts"));
    assert!(registry.contains("alice@example.invalid"));
    assert!(!registry.contains("fixture-refresh"));
    write_login(&plain, "bob@example.invalid", "fixture-bob");
    assert!(test.success(&["add"]).contains("as profile \"account-2\""));
    fs::write(&plain, &original).unwrap();
    assert!(test.success(&["add"]).contains("as profile \"account-1\""));
    assert!(fs::read(test.saved_login_file("account-1")).unwrap() == original);
}

#[test]
fn add_requires_valid_capture_and_preserves_private_saved_login_paths() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    let original =
        write_login_with_grant(&plain, "alice@example.invalid", "fixture-only-access", "");
    test.success(&["add"]);
    assert!(test.success(&["add"]).contains("Refreshed alice"));
    fs::OpenOptions::new()
        .append(true)
        .open(&plain)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    assert!(test.success(&["add"]).contains("Refreshed alice"));
    assert_eq!(test.registry()["profiles"][0]["auth_generation"], 1);

    let saved = test.saved_login_file("account-1");
    let updated = fs::read(&plain).unwrap();
    assert_eq!(fs::read(&saved).unwrap(), updated);
    for (field, invalid) in [
        ("access_token", serde_json::json!(["fixture-sensitive"])),
        (
            "refresh_token",
            serde_json::json!({"fixture-sensitive": ""}),
        ),
        ("token_type", serde_json::json!(7)),
        ("expires_in", serde_json::json!("7")),
        ("expiry", serde_json::json!("fixture-sensitive")),
        ("expiry", serde_json::json!(12345)),
    ] {
        let mut login: serde_json::Value = serde_json::from_slice(&original).unwrap();
        login["token"][field] = invalid;
        fs::write(&plain, serde_json::to_vec(&login).unwrap()).unwrap();
        let rejected = test.command().arg("add").output().unwrap();
        assert!(!rejected.status.success(), "accepted malformed {field}");
        assert!(!String::from_utf8_lossy(&rejected.stderr).contains("fixture-sensitive"));
        assert_eq!(fs::read(&saved).unwrap(), updated);
    }

    fs::write(&plain, &original).unwrap();
    fs::remove_file(&saved).unwrap();
    assert!(test.success(&["add"]).contains("Refreshed alice"));
    assert_eq!(fs::read(&saved).unwrap(), original);

    let directory = saved.parent().unwrap();
    fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
    for args in [&["shell-launch", "--"][..], &["add"]] {
        let public = test.command().args(args).output().unwrap();
        assert!(!public.status.success());
        assert!(String::from_utf8_lossy(&public.stderr).contains("must be private"));
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    let moved = directory.with_file_name("relocated");
    fs::rename(directory, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, directory).unwrap();
    for args in [&["shell-launch", "--"][..], &["add"]] {
        let symlinked = test.command().args(args).output().unwrap();
        assert!(!symlinked.status.success());
        assert!(String::from_utf8_lossy(&symlinked.stderr).contains("expected a directory"));
    }
    assert_eq!(
        fs::read(moved.join("antigravity-oauth-token")).unwrap(),
        original
    );
    assert!(!test.0.path().join("native-calls").exists());
}

#[test]
fn refreshing_a_grant_during_preflight_keeps_the_current_profile() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    write_login(&plain, "alpha@example.invalid", "fixture-alpha");
    test.success(&["add"]);
    write_login(&plain, "beta@example.invalid", "fixture-beta");
    test.success(&["add"]);
    test.success(&["smart", "auto"]);

    let updated = write_login_with_grant(
        &plain,
        "alpha@example.invalid",
        "fixture-new",
        "fixture-new-grant",
    );
    let launch = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "account-1")
        .env("REFRESH_DURING_QUOTA", "account-2")
        .output()
        .unwrap();
    assert!(
        launch.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&launch.stderr)
    );
    assert_eq!(success(launch), "session account-1\n");
    test.assert_active("account-1");
    assert_eq!(
        fs::read(test.saved_login_file("account-1")).unwrap(),
        updated
    );
    assert_eq!(
        test.take_native_calls(),
        "usage account-1\nusage account-2\nrun account-1\n"
    );
}

#[test]
fn legacy_link_uses_plain_environment_until_successful_migration() {
    let test = Fixture::new();
    test.seed_legacy(&["default"], &[]);
    fs::write(
        test.store().join("profiles.json"),
        r#"{"active":"default","profiles":[{"name":"default","enabled":true},{"name":"default-2","enabled":true,"source":"linked"}]}"#,
    )
    .unwrap();
    let root = test.0.path();
    let command = || {
        let mut command = test.command();
        command
            .env("AGY_SWAP_HOME", test.store())
            .env("XDG_CONFIG_HOME", root.join("original-config"))
            .env("XDG_DATA_HOME", root.join("original-data"))
            .env("XDG_CACHE_HOME", root.join("original-cache"))
            .env("XDG_STATE_HOME", root.join("original-state"));
        command
    };

    test.assert_active("default");
    assert_eq!(test.success(&["shell-launch", "--"]), "session default\n");
    assert!(
        test.success(&["list"])
            .contains("2: default-2 (linked to plain agy)\n")
    );
    assert_eq!(
        test.take_native_calls(),
        "run default\nusage default\nusage plain\n"
    );
    test.success(&["use", "2"]);

    let inspect = command()
        .args(["shell-launch", "--", "inspect"])
        .output()
        .unwrap();
    assert!(inspect.status.success(), "{:?}", inspect.stderr);
    let fields: Vec<_> = inspect.stdout.split(|byte| *byte == 0).collect();
    for (field, directory) in fields[1..6].iter().zip([
        "home",
        "original-config",
        "original-data",
        "original-cache",
        "original-state",
    ]) {
        assert_eq!(*field, root.join(directory).as_os_str().as_bytes());
    }
    assert_eq!(fields[6], b"unix:path=/pretend/desktop-bus");
    assert_eq!(fields[7], root.join("external").as_os_str().as_bytes());
    assert_eq!(fields[8], b"test-value");
    assert_eq!(test.take_native_calls(), "run plain\n");

    test.success(&["use", "1"]);
    test.success(&["smart", "auto"]);

    let switched = command()
        .args(["smart", "switch"])
        .env("QUOTA_EXHAUSTED", "default")
        .output()
        .unwrap();
    assert!(!switched.status.success());
    assert_eq!(test.take_native_calls(), "usage default\n");

    let launch = command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "default")
        .output()
        .unwrap();
    assert_eq!(success(launch), "session default\n");
    assert_eq!(test.take_native_calls(), "run default\n");
    test.assert_active("default");

    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session plain\n");
    assert_eq!(test.take_native_calls(), "run plain\n");
    assert_eq!(
        test.success(&["smart", "switch"]),
        "Selected profile: default\n"
    );
    assert_eq!(test.take_native_calls(), "usage default\n");
    test.success(&["use", "2"]);
    test.assert_active("default-2");

    let failed = command().arg("add").output().unwrap();
    assert!(!failed.status.success());
    test.assert_active("default-2");

    let original = write_login(
        &test.plain_login_file(),
        "saved@example.invalid",
        "fixture-native",
    );
    let old_profile = test.store().join("profiles/account-1");
    fs::create_dir(&old_profile).unwrap();
    fs::write(old_profile.join("history"), "kept").unwrap();
    let mut registry = test.registry();
    registry["profiles"][1]["enabled"] = false.into();
    fs::write(
        test.store().join("profiles.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();
    assert_eq!(
        test.success(&["add"]),
        "Saved saved@example.invalid as profile \"account-2\".\n"
    );
    test.assert_active("account-2");
    test.success(&["smart", "auto", "off"]);
    test.success(&["use", "1"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session default\n");
    test.success(&["use", "2"]);
    assert_eq!(
        fs::read_to_string(old_profile.join("history")).unwrap(),
        "kept"
    );
    assert!(fs::read(test.plain_login_file()).unwrap() == original);
    let list = test.success(&["list"]);
    assert!(list.contains("1: default\n"));
    assert!(list.contains("2: saved@example.invalid [account-2] (active) (disabled)\n"));
    assert!(!list.contains("default-2"));
}

#[test]
fn adding_a_matching_saved_account_reenables_it_and_keeps_legacy_isolated_opt_outs() {
    let test = Fixture::new();
    test.seed_legacy(&["isolated"], &["isolated"]);
    fs::write(
        test.store().join("profiles.json"),
        r#"{"active":"isolated","profiles":[{"name":"isolated","enabled":false},{"name":"linked","enabled":false,"source":"linked"}]}"#,
    )
    .unwrap();
    let original = write_login(&test.plain_login_file(), "alice@example.invalid", "fixture");
    test.success(&["add"]);
    let before = test.registry();
    assert_eq!(before["profiles"][1]["enabled"], false);
    assert_eq!(
        test.success(&["add"]),
        "Refreshed alice@example.invalid in profile \"account-1\" and enabled it for rotation.\n"
    );
    let mut expected = before;
    expected["profiles"][1]["enabled"] = true.into();
    assert_eq!(test.registry(), expected);
    assert_eq!(
        fs::read(test.saved_login_file("account-1")).unwrap(),
        original
    );
}

#[test]
fn refreshing_a_saved_account_respects_its_native_session_lock() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    let original = write_login(&plain, "alice@example.invalid", "fixture-active");
    test.success(&["add"]);
    let mut session = test
        .command()
        .args(["shell-launch", "--", "hold"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(session.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");

    let updated = write_login_with_grant(
        &plain,
        "alice@example.invalid",
        "fixture-new",
        "fixture-new-grant",
    );
    let busy = test.command().arg("add").output().unwrap();
    assert!(!busy.status.success());
    assert!(String::from_utf8_lossy(&busy.stderr).contains("busy with another agy invocation"));
    let saved = test.saved_login_file("account-1");
    assert!(fs::read(&saved).unwrap() == original);

    drop(session.stdin.take());
    assert!(session.wait().unwrap().success());
    assert!(
        test.success(&["add"])
            .contains("Refreshed alice@example.invalid")
    );
    assert!(fs::read(saved).unwrap() == updated);
}

#[test]
fn smart_switch_rejects_quota_from_a_replaced_registration() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha"], &[]);
    let plain = test.plain_login_file();
    write_login(&plain, "first@example.invalid", "fixture-first");
    test.success(&["add"]);
    write_login(&plain, "second@example.invalid", "fixture-second");
    test.success(&["add"]);
    write_login(&plain, "first@example.invalid", "fixture-first");
    let scan = test
        .command()
        .args(["smart", "switch"])
        .env("REREGISTER_DURING_QUOTA", "account-2:2:account-1")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&scan.stderr).contains("skipped selection"));
    assert!(success(scan).is_empty());
    test.assert_active("alpha");
    assert_eq!(test.registry()["profiles"][2]["name"], "account-1");
}

#[test]
fn smart_auto_rotates_in_registration_order_and_stops_at_first_eligible_profile() {
    let test = Fixture::new();
    test.seed_legacy(
        &[
            "beta",
            "healthier",
            "alpha",
            "disabled",
            "busy",
            "failed",
            "gamma",
            "unmeasured",
            "depleted",
        ],
        &["disabled"],
    );
    test.success(&["use", "5"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session busy\n");
    assert_eq!(test.take_native_calls(), "run busy\n");
    let busy_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(test.store().join("profiles/busy/session.lock"))
        .unwrap();
    rustix::fs::fcntl_lock(
        &busy_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .unwrap();
    test.success(&["switch", "3"]);
    test.success(&["smart", "auto"]);

    let mut command = test.command();
    command
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "alpha depleted")
        .env("QUOTA_ERROR", "failed")
        .env("QUOTA_UNMEASURED", "unmeasured");
    let output = command.output().unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    for notice in [
        "busy with another agy invocation",
        "native quota unavailable",
        "quota bucket IDs differ",
        "no valid remaining fraction",
        "switched from \"alpha\" to \"beta\"",
    ] {
        assert!(stderr.contains(notice), "{stderr}");
    }
    assert_eq!(success(output), "session beta\n");
    test.assert_active("beta");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage failed\nusage gamma\nusage unmeasured\nusage depleted\nusage beta\nrun beta\n"
    );

    drop(busy_lock);
}

#[test]
fn shell_launch_honors_concurrent_selection_and_returns_native_status() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta", "gamma"], &[]);
    test.success(&["smart", "auto"]);
    let output = test
        .command()
        .args(["shell-launch", "--", "exit-code"])
        .env("QUOTA_EXHAUSTED", "alpha")
        .env("SWITCH_DURING_QUOTA", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    test.assert_active("gamma");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun gamma\n"
    );
}

#[test]
fn preflight_preserves_manual_selection_even_when_profile_is_unchanged() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta", "gamma"], &[]);
    test.success(&["smart", "auto"]);

    for selection in ["back", "repeat-use", "repeat-switch"] {
        let output = test
            .command()
            .args(["shell-launch", "--"])
            .env("QUOTA_EXHAUSTED", "alpha")
            .env("SWITCH_DURING_QUOTA", selection)
            .output()
            .unwrap();
        assert!(output.stderr.is_empty());
        assert_eq!(success(output), "session alpha\n");
        test.assert_active("alpha");
        assert_eq!(
            test.take_native_calls(),
            "usage alpha\nusage beta\nrun alpha\n"
        );
    }
}

#[test]
fn preflight_launches_without_waiting_for_a_stalled_registry_writer() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    test.success(&["smart", "auto"]);
    let lock = fs::File::options()
        .write(true)
        .open(test.store().join("profiles.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut launch = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "alpha")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while launch.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            launch.kill().unwrap();
            launch.wait().unwrap();
            panic!("default launch waited for the registry lock");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = launch.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("profile registry is busy"));
    assert_eq!(success(output), "session alpha\n");
    test.assert_active("alpha");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun alpha\n"
    );
    drop(lock);
}

#[test]
fn smart_auto_retains_healthy_unmeasured_or_exhausted_selection() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    test.success(&["smart", "auto"]);

    let healthy = test
        .command()
        .args(["shell-launch", "--"])
        .output()
        .unwrap();
    assert!(healthy.stderr.is_empty());
    assert_eq!(success(healthy), "session alpha\n");
    assert_eq!(test.take_native_calls(), "usage alpha\nrun alpha\n");

    for (variable, value, message, calls) in [
        (
            "QUOTA_ERROR",
            "alpha",
            "native quota unavailable",
            "usage alpha\nrun alpha\n",
        ),
        (
            "QUOTA_UNMEASURED",
            "alpha",
            "no valid remaining fraction",
            "usage alpha\nrun alpha\n",
        ),
        (
            "QUOTA_OVERSIZED",
            "alpha",
            "agy usage output exceeded 1 MiB",
            "usage alpha\nrun alpha\n",
        ),
        (
            "QUOTA_EXHAUSTED",
            "alpha beta",
            "no comparable profile has quota remaining",
            "usage alpha\nusage beta\nrun alpha\n",
        ),
    ] {
        let output = test
            .command()
            .args(["shell-launch", "--"])
            .env(variable, value)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        assert_eq!(success(output), "session alpha\n");
        assert_eq!(test.take_native_calls(), calls);
        test.assert_active("alpha");
    }
}

#[test]
fn smart_auto_skips_quota_checks_without_an_enabled_alternate() {
    for (names, disabled) in [
        (&["alpha"][..], &[][..]),
        (&["alpha", "beta"][..], &["beta"][..]),
    ] {
        let test = Fixture::new();
        test.seed_legacy(names, disabled);
        test.success(&["smart", "auto"]);
        let output = test
            .command()
            .args(["shell-launch", "--"])
            .env("QUOTA_EXHAUSTED", "alpha")
            .output()
            .unwrap();
        assert!(output.stderr.is_empty());
        assert_eq!(success(output), "session alpha\n");
        assert_eq!(test.take_native_calls(), "run alpha\n");
    }
}

#[test]
fn stuck_preflight_releases_its_lock_and_launches_the_selected_profile() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta", "healthier"], &[]);
    test.success(&["smart", "auto"]);
    let start = Instant::now();
    let output = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "alpha")
        .env("QUOTA_HANG", "beta")
        .output()
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(20));
    assert!(String::from_utf8_lossy(&output.stderr).contains("agy usage timed out"));
    assert_eq!(success(output), "session alpha\n");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun alpha\n"
    );
    test.assert_active("alpha");
    test.success(&["smart", "auto", "off"]);
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session beta\n");
}

#[test]
fn killing_preflight_releases_the_profile_lock() {
    let test = Fixture::new();
    test.seed_legacy(&["alpha", "beta"], &[]);
    test.success(&["smart", "auto"]);
    let mut launch = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_HANG", "alpha")
        .spawn()
        .unwrap();

    let log = test.0.path().join("native-calls");
    let deadline = Instant::now() + Duration::from_secs(5);
    let started = loop {
        if fs::read_to_string(&log).is_ok_and(|calls| calls == "usage alpha\n") {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    launch.kill().unwrap();
    assert_eq!(launch.wait().unwrap().signal(), Some(9));
    assert!(started, "native quota probe did not start");
    test.success(&["smart", "auto", "off"]);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let output = test
            .command()
            .args(["rename", "1", "alpha-renamed"])
            .output()
            .unwrap();
        if output.status.success() {
            assert_eq!(
                success(output),
                "Renamed profile \"alpha\" to \"alpha-renamed\".\n"
            );
            break;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("busy with another agy invocation"),
            "{stderr}"
        );
        assert!(Instant::now() < deadline, "profile lock stayed busy");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        test.success(&["shell-launch", "--"]),
        "session alpha-renamed\n"
    );
    assert_eq!(test.take_native_calls(), "usage alpha\nrun alpha-renamed\n");
}

#[test]
fn smart_swap_supports_mixed_tier_and_partially_exhausted_multi_group_profiles() {
    let test = Fixture::new();
    test.seed_legacy(&["depleted", "pro-partial"], &[]);
    test.success(&["smart", "auto"]);

    // Exhausted free-tier profile rotates to pro profile that still has shared Gemini quota
    // even though its 3p-weekly bucket is exhausted.
    let launch = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "depleted")
        .output()
        .unwrap();
    assert_eq!(success(launch), "session pro-partial\n");
    test.assert_active("pro-partial");

    // smart switch from exhausted free-tier also picks pro-partial.
    test.success(&["use", "1"]);
    let switched = test
        .command()
        .args(["smart", "switch"])
        .env("QUOTA_EXHAUSTED", "depleted")
        .output()
        .unwrap();
    assert_eq!(success(switched), "Selected profile: pro-partial\n");
    test.assert_active("pro-partial");

    // smart switch stays on pro-partial when depleted has 0% on shared buckets.
    let kept = test
        .command()
        .args(["smart", "switch"])
        .env("QUOTA_EXHAUSTED", "depleted")
        .output()
        .unwrap();
    assert_eq!(success(kept), "Selected profile: pro-partial\n");
    test.assert_active("pro-partial");

    // smart auto does not rotate away from pro-partial to a free-tier profile that lacks
    // the exhausted 3p-weekly bucket, but does rotate to pro-full which has both.
    test.seed_legacy(&["pro-partial", "beta"], &[]);
    test.success(&["smart", "auto"]);
    let stayed = test.success(&["shell-launch", "--"]);
    assert_eq!(stayed, "session pro-partial\n");
    test.assert_active("pro-partial");

    test.seed_legacy(&["pro-partial", "beta", "pro-full"], &[]);
    test.success(&["smart", "auto"]);
    let rotated = test.success(&["shell-launch", "--"]);
    assert_eq!(rotated, "session pro-full\n");
    test.assert_active("pro-full");
}

#[test]
fn profiles_share_session_directories_while_keeping_credentials_isolated() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    let first = write_login(&plain, "alice@example.invalid", "fixture-alice");
    test.success(&["add"]);
    let second = write_login(&plain, "bob@example.invalid", "fixture-bob");
    test.success(&["add"]);

    // Seed pre-existing per-profile conversations before first launch to verify migration.
    let cli_dir = |name: &str| {
        test.store()
            .join("profiles")
            .join(name)
            .join("home/.gemini/antigravity-cli")
    };
    let p1_conv = cli_dir("account-1").join("conversations");
    let p2_conv = cli_dir("account-2").join("conversations");
    fs::create_dir_all(&p1_conv).unwrap();
    fs::create_dir_all(&p2_conv).unwrap();
    fs::write(p1_conv.join("conv-1.db"), b"from-account-1").unwrap();
    fs::write(p2_conv.join("conv-2.db"), b"from-account-2").unwrap();

    // Launching both profiles links them to the shared store and preserves both conversations.
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-1\n");
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-2\n");

    let shared_conv = test.store().join("shared/antigravity-cli/conversations");
    assert!(
        fs::symlink_metadata(&p1_conv)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(&p2_conv)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&p1_conv).unwrap(), shared_conv);
    assert_eq!(fs::read_link(&p2_conv).unwrap(), shared_conv);
    assert_eq!(
        fs::read(p1_conv.join("conv-1.db")).unwrap(),
        b"from-account-1"
    );
    assert_eq!(
        fs::read(p1_conv.join("conv-2.db")).unwrap(),
        b"from-account-2"
    );
    assert_eq!(
        fs::read(p2_conv.join("conv-1.db")).unwrap(),
        b"from-account-1"
    );
    assert_eq!(
        fs::read(p2_conv.join("conv-2.db")).unwrap(),
        b"from-account-2"
    );

    // Credentials remain isolated per profile.
    assert_eq!(fs::read(test.saved_login_file("account-1")).unwrap(), first);
    assert_eq!(
        fs::read(test.saved_login_file("account-2")).unwrap(),
        second
    );
}

#[test]
fn smart_auto_skips_alternate_when_shared_group_has_exhausted_window() {
    let test = Fixture::new();
    test.seed_legacy(&["depleted", "group-exhausted"], &[]);
    test.success(&["smart", "auto"]);

    let launch = test
        .command()
        .args(["shell-launch", "--"])
        .env("QUOTA_EXHAUSTED", "depleted")
        .output()
        .unwrap();
    assert_eq!(success(launch), "session depleted\n");
    test.assert_active("depleted");
}

#[test]
fn smart_switch_ranking_is_independent_of_scan_order() {
    for order in [
        &["basis-a", "cand-b", "cand-c"][..],
        &["basis-a", "cand-c", "cand-b"][..],
    ] {
        let test = Fixture::new();
        test.seed_legacy(order, &[]);
        assert_eq!(
            test.success(&["smart", "switch"]),
            "Selected profile: cand-b\n"
        );
        test.assert_active("cand-b");
    }
}

#[test]
fn session_migration_preserves_colliding_files_and_rejects_symlinks() {
    let test = Fixture::new();
    let plain = test.plain_login_file();
    write_login(&plain, "alice@example.invalid", "fixture-alice");
    test.success(&["add"]);
    write_login(&plain, "bob@example.invalid", "fixture-bob");
    test.success(&["add"]);

    let cli_dir = |name: &str| {
        test.store()
            .join("profiles")
            .join(name)
            .join("home/.gemini/antigravity-cli")
    };
    let p1_conv = cli_dir("account-1").join("conversations");
    let p2_conv = cli_dir("account-2").join("conversations");
    fs::create_dir_all(&p1_conv).unwrap();
    fs::create_dir_all(&p2_conv).unwrap();
    fs::write(p1_conv.join("same.db"), b"version-one").unwrap();
    fs::write(p2_conv.join("same.db"), b"version-two").unwrap();
    fs::write(p1_conv.join("dup.db"), b"identical").unwrap();
    fs::write(p2_conv.join("dup.db"), b"identical").unwrap();

    assert_eq!(test.success(&["shell-launch", "--"]), "session account-1\n");
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-2\n");

    let shared_conv = test.store().join("shared/antigravity-cli/conversations");
    assert_eq!(
        fs::read(shared_conv.join("same.db")).unwrap(),
        b"version-one"
    );
    assert_eq!(
        fs::read(shared_conv.join("same.migrated-1.db")).unwrap(),
        b"version-two"
    );
    assert_eq!(fs::read(shared_conv.join("dup.db")).unwrap(), b"identical");
    assert!(!shared_conv.join("dup.migrated-1.db").exists());

    let make_private_cli_dir = |name: &str| {
        let profile = test.store().join("profiles").join(name);
        for dir in [
            profile.clone(),
            profile.join("home"),
            profile.join("home/.gemini"),
            profile.join("home/.gemini/antigravity-cli"),
        ] {
            fs::create_dir_all(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        profile.join("home/.gemini/antigravity-cli")
    };

    // Foreign top-level symlink is refused instead of silently replaced.
    test.seed_legacy(&["custom-link"], &[]);
    let custom_cli = make_private_cli_dir("custom-link");
    let outside = test.0.path().join("outside-conv");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, custom_cli.join("conversations")).unwrap();
    let failed = test
        .command()
        .args(["shell-launch", "--"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("refusing to replace existing symlink"),
        "{stderr}"
    );

    // Nested symlink inside session dir is refused.
    test.seed_legacy(&["nested-link"], &[]);
    let nested_conv = make_private_cli_dir("nested-link").join("conversations");
    fs::create_dir_all(&nested_conv).unwrap();
    std::os::unix::fs::symlink(&outside, nested_conv.join("escape")).unwrap();
    let failed = test
        .command()
        .args(["shell-launch", "--"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("refusing to migrate symlink"), "{stderr}");
}

#[test]
fn version_and_update_work_against_a_git_repository() {
    let test = Fixture::new();
    let expected = format!("agyswap {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(test.success(&["--version"]), expected);
    assert_eq!(test.success(&["version"]), expected);

    let remote = test.0.path().join("remote-repo");
    fs::create_dir_all(&remote).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&remote)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.invalid"]);
    fs::write(
        remote.join("Cargo.toml"),
        format!(
            "[package]\nname = \"agyswap\"\nversion = \"{}\"\n",
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    let marker = test.0.path().join("installer-ran");
    fs::write(
        remote.join("install.sh"),
        format!("#!/bin/sh\nprintf 'installed\n' > {:?}\n", marker),
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);

    let up_to_date = success(
        test.command()
            .args(["update", "--check"])
            .env("AGY_SWAP_REPO", &remote)
            .output()
            .unwrap(),
    );
    assert!(up_to_date.contains("is up to date"), "{up_to_date}");
    assert!(!marker.exists());

    fs::write(
        remote.join("Cargo.toml"),
        "[package]\nname = \"agyswap\"\nversion = \"9.9.9\"\n",
    )
    .unwrap();
    git(&["commit", "-q", "-am", "bump"]);

    let available = success(
        test.command()
            .args(["update", "--check"])
            .env("AGY_SWAP_REPO", &remote)
            .output()
            .unwrap(),
    );
    assert!(available.contains("-> 9.9.9 available"), "{available}");
    assert!(!marker.exists());

    let updated = success(
        test.command()
            .args(["update"])
            .env("AGY_SWAP_REPO", &remote)
            .output()
            .unwrap(),
    );
    assert!(updated.contains("Updating agyswap"), "{updated}");
    assert_eq!(fs::read_to_string(&marker).unwrap(), "installed\n");
}

#[test]
fn profiles_share_config_settings_and_onboarding_state_across_new_accounts() {
    let test = Fixture::new();
    let plain_home = test.0.path().join("home");
    let plain_cli = plain_home.join(".gemini/antigravity-cli");
    let plain_cfg = plain_home.join(".gemini/config");
    fs::create_dir_all(&plain_cli).unwrap();
    fs::create_dir_all(&plain_cfg).unwrap();
    fs::write(
        plain_cli.join("settings.json"),
        r#"{"colorScheme":"dark","trustedWorkspaces":["/tmp/work"]}"#,
    )
    .unwrap();
    fs::write(
        plain_cli.join("jetski_state.pbtxt"),
        "post_onboarding: {}
",
    )
    .unwrap();
    fs::write(
        plain_cfg.join("config.json"),
        r#"{"plugins":{"swarm":{"enabled":true}}}"#,
    )
    .unwrap();

    let plain = test.plain_login_file();
    write_login(&plain, "alice@example.invalid", "fixture-alice");
    test.success(&["add"]);
    write_login(&plain, "bob@example.invalid", "fixture-bob");
    test.success(&["add"]);

    // Launch account-1, then switch to brand-new account-2.
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-1\n");
    test.success(&["use", "2"]);
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-2\n");

    let shared_cli = test.store().join("shared/antigravity-cli");
    let shared_cfg = test.store().join("shared/gemini-config");
    for name in ["account-1", "account-2"] {
        let home = test.store().join("profiles").join(name).join("home");
        let cfg_link = home.join(".gemini/config");
        assert_eq!(fs::read_link(&cfg_link).unwrap(), shared_cfg);
        assert!(
            fs::read_to_string(cfg_link.join("config.json"))
                .unwrap()
                .contains("swarm")
        );
        for file in ["settings.json", "jetski_state.pbtxt"] {
            let link = home.join(".gemini/antigravity-cli").join(file);
            assert_eq!(fs::read_link(&link).unwrap(), shared_cli.join(file));
        }
        assert!(
            fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json"))
                .unwrap()
                .contains("/tmp/work")
        );
    }

    // If agy atomically replaces settings.json with a newer regular file in account-2,
    // the next launch syncs it back into shared so account-1 sees the updated config.
    let p2_settings = test
        .store()
        .join("profiles/account-2/home/.gemini/antigravity-cli/settings.json");
    fs::remove_file(&p2_settings).unwrap();
    thread::sleep(Duration::from_millis(20));
    fs::write(&p2_settings, r#"{"colorScheme":"light"}"#).unwrap();
    assert_eq!(test.success(&["shell-launch", "--"]), "session account-2\n");
    assert_eq!(
        fs::read_link(&p2_settings).unwrap(),
        shared_cli.join("settings.json")
    );
    let p1_settings = test
        .store()
        .join("profiles/account-1/home/.gemini/antigravity-cli/settings.json");
    assert_eq!(
        fs::read_to_string(&p1_settings).unwrap(),
        r#"{"colorScheme":"light"}"#
    );
}

#[test]
fn current_and_rename_manage_profile_aliases_without_quota_calls() {
    let test = Fixture::new();
    // Empty store prints nothing and exits 0 for prompt safety.
    assert_eq!(test.success(&["current"]), "");
    assert_eq!(test.success(&["current", "--email"]), "");

    let plain = test.plain_login_file();
    write_login(&plain, "alice@example.invalid", "fixture-alice");
    test.success(&["add"]);
    write_login(&plain, "bob@example.invalid", "fixture-bob");
    test.success(&["add"]);

    assert_eq!(test.success(&["current"]), "account-1\n");
    assert_eq!(
        test.success(&["current", "--email"]),
        "alice@example.invalid\n"
    );
    assert!(!test.0.path().join("native-calls").exists());

    assert_eq!(
        test.success(&["rename", "1", "pro"]),
        "Renamed profile \"account-1\" to \"pro\".\n"
    );
    assert_eq!(test.success(&["current"]), "pro\n");
    assert_eq!(
        test.success(&["current", "--email"]),
        "alice@example.invalid\n"
    );
    assert!(test.saved_login_file("pro").exists());
    assert!(!test.store().join("profiles/account-1").exists());
    assert_eq!(test.success(&["shell-launch", "--"]), "session pro\n");

    // Duplicate alias is rejected.
    let dup = test
        .command()
        .args(["rename", "2", "pro"])
        .output()
        .unwrap();
    assert!(!dup.status.success());
    assert!(String::from_utf8_lossy(&dup.stderr).contains("already in use"));

    // Invalid alias is rejected.
    let bad = test
        .command()
        .args(["rename", "2", "../evil"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid profile name"));
}

const NATIVE: &str = r#"#!/bin/sh
profile=${HOME%/home}
profile=${profile##*/}
if [ "$HOME" = "$TEST_PLAIN_HOME" ]; then
    profile=plain
fi
case "$1" in
    usage) printf 'usage %s\n' "$profile" ;;
    *) printf 'run %s\n' "$profile" ;;
esac >> "$TEST_LOG"
case "$1" in
    inspect)
        shift
        printf '%s\0' "$PWD" "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$DBUS_SESSION_BUS_ADDRESS" "$ANTIGRAVITY_GEMINI_DIR" "$GEMINI_API_KEY" "$@"
        ;;
    exit-code) exit 42 ;;
    signal) kill -TERM "$$" ;;
    hold)
        printf 'ready\n'
        read -r unused || :
        ;;
    fork-descendant)
        (
            printf 'ready\n'
            while [ -d "$TEST_STORE" ] && [ ! -e "$2" ]; do
                sleep 0.01
            done
        ) &
        ;;
    usage)
        if [ "$QUOTA_ERROR" = "$profile" ]; then
            echo 'native quota unavailable: fixture-sensitive-error' >&2
            echo 'fixture-sensitive-output'
            exit 47
        fi
        if [ "$QUOTA_SIGNED_OUT" = "$profile" ]; then
            echo 'Signed out. Run agy to sign in. fixture-sensitive-signin'
            exit 1
        fi
        if [ "$QUOTA_HANG" = "$profile" ]; then
            exec sleep 30
        fi
        if [ "$QUOTA_OVERSIZED" = "$profile" ]; then
            dd if=/dev/zero bs=1048577 count=1 2>/dev/null
            exit
        fi
        [ "$2" = --json ] || exit 48
        case "$REMOVE_DURING_QUOTA" in
            "$profile:"*) printf '%s\n' "$profile" | AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" rm "${REMOVE_DURING_QUOTA#*:}" >/dev/null || exit 48 ;;
        esac
        case "$REREGISTER_DURING_QUOTA" in
            "$profile:"*)
                target=${REREGISTER_DURING_QUOTA#*:}
                printf '%s\n' "${target#*:}" | AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" rm "${target%%:*}" >/dev/null || exit 48
                HOME=$TEST_PLAIN_HOME DBUS_SESSION_BUS_ADDRESS=$TEST_PLAIN_BUS AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" add >/dev/null || exit 48
                ;;
        esac
        if [ "$REFRESH_DURING_QUOTA" = "$profile" ]; then
            HOME=$TEST_PLAIN_HOME DBUS_SESSION_BUS_ADDRESS=$TEST_PLAIN_BUS AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" add >/dev/null || exit 48
        fi
        id=weekly
        case "$profile" in
            alpha) remaining=0.1 ;;
            beta)
                if [ -n "$SMART_AUTO_CHANGE_DURING_QUOTA" ]; then
                    AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" smart auto off >/dev/null || exit 48
                    if [ "$SMART_AUTO_CHANGE_DURING_QUOTA" = off-on ]; then
                        AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" smart auto >/dev/null || exit 48
                    fi
                fi
                case "$SWITCH_DURING_QUOTA" in
                    1|back) AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" switch 3 >/dev/null || exit 48 ;;
                    repeat-use) AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" use 1 >/dev/null || exit 48 ;;
                    repeat-switch) AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" switch 1 >/dev/null || exit 48 ;;
                esac
                if [ "$SWITCH_DURING_QUOTA" = back ]; then
                    AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" switch 1 >/dev/null || exit 48
                fi
                remaining=0.7
                ;;
            gamma) id=other; remaining=0.9 ;;
            *) remaining=0.9 ;;
        esac
        case " $QUOTA_EXHAUSTED " in
            *" $profile "*) remaining=0 ;;
        esac
        fraction=",\"remaining_fraction\":$remaining"
        if [ "$QUOTA_UNMEASURED" = "$profile" ]; then
            fraction=
        fi
        if [ "$profile" = pro-partial ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"weekly","window":"weekly","remaining_fraction":0.186},{"id":"gemini-5h","window":"5h","remaining_fraction":0.983}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0},{"id":"3p-5h","window":"5h","disabled":true,"remaining_fraction":1}]}]}}}\n'
            exit
        fi
        if [ "$profile" = group-exhausted ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"weekly","window":"weekly","remaining_fraction":0.5},{"id":"gemini-5h","window":"5h","remaining_fraction":0}]}]}}}\n'
            exit
        fi
        if [ "$profile" = basis-a ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group X","buckets":[{"id":"x","window":"weekly","remaining_fraction":0.3}]},{"name":"Group Y","buckets":[{"id":"y","window":"weekly","remaining_fraction":0.9}]}]}}}\n'
            exit
        fi
        if [ "$profile" = cand-b ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group X","buckets":[{"id":"x","window":"weekly","remaining_fraction":0.6}]}]}}}\n'
            exit
        fi
        if [ "$profile" = cand-c ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group Y","buckets":[{"id":"y","window":"weekly","remaining_fraction":0.8}]}]}}}\n'
            exit
        fi
        if [ "$profile" = pro-full ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"weekly","window":"weekly","remaining_fraction":0.5},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.6}]}]}}}\n'
            exit
        fi
        if [ "$profile" = gamma ]; then
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
                {"name":"Gemini Models","buckets":[
                    {"id":"%s","name":"Weekly","window":"weekly","reset_time":"2000-12-07T18:00:00-01:00"%s},
                    {"id":"daily","name":"Daily","window":"1d","remaining_fraction":0.7,"reset_time":"unknown"},
                    {"id":"gemini-short","window":"5h","remaining_fraction":0.725}]},
                {"name":"Claude and GPT models","buckets":[
                    {"id":"claude-weekly","window":"weekly","remaining_fraction":1},
                    {"id":"claude-short","window":"5h","remaining_fraction":0.8},
                    {"id":"review","name":"Review","remaining_fraction":0.75},
                    {"id":"token-cap","remaining_fraction":0.9}]}
            ]}}}\n' "$id" "$fraction"
        else
            printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"id":"%s","window":"weekly"%s},{"disabled":true,"remaining_fraction":null}]}]}}}\n' "$id" "$fraction"
        fi
        ;;
    *) printf 'session %s\n' "$profile" ;;
esac
"#;

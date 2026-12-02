use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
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
            .env("TEST_LOG", root.join("native-calls"))
            .env("TEST_STORE", self.store())
            .env_remove("QUOTA_ERROR")
            .env_remove("QUOTA_EXHAUSTED")
            .env_remove("QUOTA_HANG")
            .env_remove("QUOTA_OVERSIZED")
            .env_remove("QUOTA_RELEASE")
            .env_remove("QUOTA_THRESHOLD_EDGE")
            .env_remove("QUOTA_UNMEASURED")
            .env_remove("SWITCH_DURING_QUOTA")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/pretend/desktop-bus")
            .env("ANTIGRAVITY_GEMINI_DIR", root.join("external"))
            .env("GEMINI_API_KEY", "test-value");
        command
    }

    fn store(&self) -> PathBuf {
        self.0.path().join("home/.local/share/agy-swap")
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
fn profiles_keep_native_arguments_and_local_state() {
    let test = Fixture::new();
    let empty = test.command().output().unwrap();
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("no profiles are registered"));
    assert!(!test.store().exists());

    test.success(&["add", "alpha"]);
    assert_eq!(test.success(&["login", "beta"]), "session beta\n");
    assert!(test.success(&["list"]).starts_with("* alpha\t"));
    assert!(!test.0.path().join("home/.gemini").exists());
    assert_eq!(test.success(&[]), "session alpha\n");

    assert_eq!(test.success(&["switch"]), "Selected profile: beta\n");
    assert_eq!(test.success(&["switch"]), "Selected profile: alpha\n");
    test.success(&["disable", "beta"]);
    assert_eq!(test.success(&["switch"]), "Selected profile: alpha\n");
    test.success(&["switch", "beta"]);
    assert_eq!(test.success(&["status"]), "Selected profile: beta\n");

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
        .args(["run", "alpha", "--", "inspect"])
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
            .args(["run", "--", "exit-code"])
            .status()
            .unwrap()
            .code(),
        Some(42)
    );
    assert_eq!(
        test.command()
            .args(["run", "--", "signal"])
            .status()
            .unwrap()
            .signal(),
        Some(15)
    );

    let history = test.store().join("profiles/beta/home/kept");
    fs::write(&history, b"local state").unwrap();
    test.success(&["remove", "beta"]);
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    let unknown = test.command().args(["run", "beta"]).output().unwrap();
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown profile"));
    test.success(&["add", "beta"]);
    assert_eq!(fs::read(history).unwrap(), b"local state");
}

#[test]
fn case_distinct_profiles_preserve_separate_local_data() {
    let test = Fixture::new();
    test.success(&["login", "work"]);
    test.success(&["login", "Work"]);
    let lower = test.store().join("profiles/work/home/history");
    let upper = test.store().join("profiles/~work/home/history");
    fs::write(&lower, b"lowercase profile").unwrap();
    fs::write(&upper, b"uppercase profile").unwrap();

    test.success(&["remove", "Work"]);
    assert_eq!(test.success(&["login", "Work"]), "session ~work\n");
    assert_eq!(fs::read(lower).unwrap(), b"lowercase profile");
    assert_eq!(fs::read(upper).unwrap(), b"uppercase profile");
}

#[test]
fn active_native_session_blocks_only_its_own_profile() {
    let test = Fixture::new();
    test.success(&["add", "alpha"]);
    test.success(&["add", "beta"]);
    let mut child = test
        .command()
        .args(["run", "alpha", "--", "hold"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");

    let busy = test.command().args(["usage", "alpha"]).output().unwrap();
    assert!(!busy.status.success());
    assert!(String::from_utf8_lossy(&busy.stderr).contains("busy with another agy invocation"));
    let watch = test.command().args(["watch", "--once"]).output().unwrap();
    assert!(!watch.status.success());
    assert!(String::from_utf8_lossy(&watch.stderr).contains("busy with another agy invocation"));
    assert!(String::from_utf8_lossy(&watch.stdout).contains("quota beta"));
    assert_eq!(test.success(&["usage", "beta"]), "quota beta\n");
    assert_eq!(test.success(&["switch"]), "Selected profile: beta\n");
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert_eq!(test.success(&["usage", "alpha"]), "quota alpha\n");
}

#[test]
fn native_quota_process_keeps_lock_after_watch_is_killed() {
    let test = Fixture::new();
    test.success(&["add", "alpha"]);
    let release = test.0.path().join("release-usage");
    let mut watch = test
        .command()
        .args(["watch", "--once"])
        .env("QUOTA_RELEASE", &release)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(watch.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "== alpha (selected) ==\n");
    line.clear();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");

    watch.kill().unwrap();
    assert_eq!(watch.wait().unwrap().signal(), Some(9));
    let busy = test.command().args(["usage", "alpha"]).output().unwrap();
    fs::write(release, b"").unwrap();
    assert_eq!(stdout.read_line(&mut line).unwrap(), 0);
    assert!(!busy.status.success());
    assert!(String::from_utf8_lossy(&busy.stderr).contains("busy with another agy invocation"));
}

#[test]
fn native_descendant_does_not_keep_profile_busy() {
    let test = Fixture::new();
    test.success(&["add", "alpha"]);
    let release = test.0.path().join("release-descendant");
    let mut native = test
        .command()
        .args(["run", "alpha", "--", "fork-descendant"])
        .arg(&release)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(native.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    assert!(native.wait().unwrap().success());

    let usage = test.command().args(["usage", "alpha"]).output().unwrap();
    fs::write(release, b"").unwrap();
    assert_eq!(stdout.read_line(&mut line).unwrap(), 0);
    assert_eq!(success(usage), "quota alpha\n");
}

#[test]
fn native_usage_and_rotation_respect_measurements_and_selection() {
    let test = Fixture::new();
    for name in ["alpha", "beta", "gamma"] {
        test.success(&["add", name]);
    }
    assert!(
        test.success(&["usage", "--json", "alpha"])
            .contains("\"remaining_fraction\":0.1")
    );
    let watch = test
        .command()
        .args(["watch", "--once"])
        .env("QUOTA_ERROR", "beta")
        .output()
        .unwrap();
    assert!(!watch.status.success());
    assert!(String::from_utf8_lossy(&watch.stdout).contains("quota gamma"));
    assert!(String::from_utf8_lossy(&watch.stderr).contains("native quota unavailable"));

    assert!(
        test.success(&["auto", "--once", "--threshold", "90", "--dry-run"])
            .contains("Would select profile \"beta\"")
    );
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    let stale = test
        .command()
        .args(["auto", "--once", "--threshold", "90"])
        .env("SWITCH_DURING_QUOTA", "1")
        .output()
        .unwrap();
    assert!(success(stale).contains("Skipped rotation"));
    assert_eq!(test.success(&["status"]), "Selected profile: gamma\n");

    test.success(&["switch", "alpha"]);
    let failed = test
        .command()
        .args(["auto", "--once"])
        .env("QUOTA_ERROR", "alpha")
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("native quota unavailable"));
    let unmeasured = test
        .command()
        .args(["auto", "--once"])
        .env("QUOTA_UNMEASURED", "alpha")
        .output()
        .unwrap();
    assert!(!unmeasured.status.success());
    assert!(String::from_utf8_lossy(&unmeasured.stderr).contains("no valid remaining fraction"));
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    let decimal_boundary = test
        .command()
        .args(["auto", "--once", "--threshold", "98.9"])
        .env("QUOTA_THRESHOLD_EDGE", "1")
        .output()
        .unwrap();
    assert_eq!(
        success(decimal_boundary),
        "No comparable profile is below the usage threshold.\n"
    );
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    assert_eq!(
        test.success(&["auto", "--once", "--threshold", "90"]),
        "Selected profile: beta\n"
    );
}

#[test]
fn default_launch_rotates_in_registration_order_and_stops_at_first_eligible_profile() {
    let test = Fixture::new();
    for name in [
        "beta",
        "healthier",
        "alpha",
        "disabled",
        "busy",
        "failed",
        "gamma",
        "unmeasured",
        "depleted",
    ] {
        test.success(&["add", name]);
    }
    test.success(&["disable", "disabled"]);
    test.success(&["switch", "alpha"]);
    let mut busy = test
        .command()
        .args(["run", "busy", "--", "hold"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(busy.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");
    assert_eq!(test.take_native_calls(), "run busy\n");

    let mut command = test.command();
    command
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
    assert_eq!(test.success(&["status"]), "Selected profile: beta\n");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage failed\nusage gamma\nusage unmeasured\nusage depleted\nusage beta\nrun beta\n"
    );

    test.success(&["switch", "alpha"]);
    let dry_run = command
        .args(["auto", "--once", "--dry-run"])
        .output()
        .unwrap();
    drop(busy.stdin.take());
    assert!(busy.wait().unwrap().success());
    assert!(success(dry_run).contains("Would select profile \"beta\""));
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
}

#[test]
fn unnamed_run_honors_concurrent_selection_and_returns_native_status() {
    let test = Fixture::new();
    for name in ["alpha", "beta", "gamma"] {
        test.success(&["add", name]);
    }
    let output = test
        .command()
        .args(["run", "--", "exit-code"])
        .env("QUOTA_EXHAUSTED", "alpha")
        .env("SWITCH_DURING_QUOTA", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(42));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert_eq!(test.success(&["status"]), "Selected profile: gamma\n");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun gamma\n"
    );
}

#[test]
fn preflight_preserves_selection_after_manual_switch_away_and_back() {
    let test = Fixture::new();
    for name in ["alpha", "beta", "gamma"] {
        test.success(&["add", name]);
    }
    fs::write(
        test.store().join("profiles.json"),
        br#"{"active":"alpha","profiles":[{"name":"alpha","enabled":true},{"name":"beta","enabled":true},{"name":"gamma","enabled":true}]}"#,
    )
    .unwrap();

    let output = test
        .command()
        .env("QUOTA_EXHAUSTED", "alpha")
        .env("SWITCH_DURING_QUOTA", "back")
        .output()
        .unwrap();
    assert!(output.stderr.is_empty());
    assert_eq!(success(output), "session alpha\n");
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun alpha\n"
    );
}

#[test]
fn preflight_launches_without_waiting_for_a_stalled_registry_writer() {
    let test = Fixture::new();
    for name in ["alpha", "beta"] {
        test.success(&["add", name]);
    }
    let lock = fs::File::options()
        .write(true)
        .open(test.store().join("profiles.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut launch = test
        .command()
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
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    assert_eq!(
        test.take_native_calls(),
        "usage alpha\nusage beta\nrun alpha\n"
    );
    drop(lock);
}

#[test]
fn default_launch_retains_healthy_unmeasured_or_exhausted_selection() {
    let test = Fixture::new();
    test.success(&["add", "alpha"]);
    test.success(&["add", "beta"]);

    let healthy = test.command().output().unwrap();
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
            "no comparable profile is below the usage threshold",
            "usage alpha\nusage beta\nrun alpha\n",
        ),
    ] {
        let output = test.command().env(variable, value).output().unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        assert_eq!(success(output), "session alpha\n");
        assert_eq!(test.take_native_calls(), calls);
        assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    }
}

#[test]
fn explicit_and_no_alternate_launches_skip_all_quota_checks() {
    let test = Fixture::new();
    test.success(&["add", "alpha"]);
    let mut command = test.command();
    command.env("QUOTA_EXHAUSTED", "alpha");
    assert_eq!(success(command.output().unwrap()), "session alpha\n");
    test.success(&["add", "beta"]);
    test.success(&["disable", "beta"]);
    assert_eq!(success(command.output().unwrap()), "session alpha\n");
    test.success(&["enable", "beta"]);

    for args in [
        &["--no-auto"][..],
        &["run", "--no-auto"],
        &["run", "alpha"],
        &["login", "alpha"],
    ] {
        let output = test
            .command()
            .env("QUOTA_EXHAUSTED", "alpha")
            .args(args)
            .output()
            .unwrap();
        assert!(output.stderr.is_empty());
        assert_eq!(success(output), "session alpha\n");
    }
    assert_eq!(test.take_native_calls(), "run alpha\n".repeat(6));
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
}

#[test]
fn stuck_preflight_releases_its_lock_and_launches_the_selected_profile() {
    let test = Fixture::new();
    for name in ["alpha", "beta", "healthier"] {
        test.success(&["add", name]);
    }
    let start = Instant::now();
    let output = test
        .command()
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
    assert_eq!(test.success(&["status"]), "Selected profile: alpha\n");
    assert_eq!(test.success(&["run", "beta"]), "session beta\n");
}

#[test]
fn killing_preflight_releases_the_profile_lock() {
    let test = Fixture::new();
    for name in ["alpha", "beta"] {
        test.success(&["add", name]);
    }
    let mut launch = test.command().env("QUOTA_HANG", "alpha").spawn().unwrap();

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

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let output = test.command().args(["run", "alpha"]).output().unwrap();
        if output.status.success() {
            assert_eq!(success(output), "session alpha\n");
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
    assert_eq!(test.take_native_calls(), "usage alpha\nrun alpha\n");
}

const NATIVE: &str = r#"#!/bin/sh
profile=${HOME%/home}
profile=${profile##*/}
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
        if [ -n "$QUOTA_RELEASE" ]; then
            printf 'ready\n'
            while [ -d "$TEST_STORE" ] && [ ! -e "$QUOTA_RELEASE" ]; do
                sleep 0.01
            done
            exit
        fi
        if [ "$QUOTA_ERROR" = "$profile" ]; then
            echo 'native quota unavailable' >&2
            exit 47
        fi
        if [ "$QUOTA_HANG" = "$profile" ]; then
            exec sleep 30
        fi
        if [ "$QUOTA_OVERSIZED" = "$profile" ]; then
            dd if=/dev/zero bs=1048577 count=1 2>/dev/null
            exit
        fi
        if [ "$2" != '--json' ]; then
            printf 'quota %s\n' "$profile"
            exit
        fi
        id=weekly
        case "$profile" in
            alpha) remaining=0.1 ;;
            beta)
                case "$SWITCH_DURING_QUOTA" in
                    1|back) AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" switch gamma >&2 || exit 48 ;;
                esac
                if [ "$SWITCH_DURING_QUOTA" = back ]; then
                    AGY_SWAP_HOME=$TEST_STORE "$TEST_SWAP" switch alpha >&2 || exit 48
                fi
                remaining=0.7
                ;;
            gamma) id=other; remaining=0.9 ;;
            *) remaining=0.9 ;;
        esac
        if [ "$QUOTA_THRESHOLD_EDGE" = 1 ] && [ "$id" = weekly ]; then
            remaining=0.011
        fi
        case " $QUOTA_EXHAUSTED " in
            *" $profile "*) remaining=0 ;;
        esac
        fraction=",\"remaining_fraction\":$remaining"
        if [ "$QUOTA_UNMEASURED" = "$profile" ]; then
            fraction=
        fi
        printf '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"id":"%s"%s},{"disabled":true,"remaining_fraction":null}]}]}}}\n' "$id" "$fraction"
        ;;
    *) printf 'session %s\n' "$profile" ;;
esac
"#;

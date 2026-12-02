# agyswap

`agyswap` runs the official Google Antigravity terminal CLI (`agy`) with a separate local profile for each Google account on Linux. A live native conversation stays on the account it started with. Switching selects the account for future launches.

## Install

Install Google Antigravity CLI and put `agy` on your `PATH`. Use `agy` 1.5.22 or later for quota commands. [Google Antigravity CLI installation](https://antigravity.google/docs/install?tab=cli)

With Rust 1.89 or later, run the installer from the checkout. It uses Cargo's configured installation root, which defaults to `$HOME/.cargo`. Add its `bin` directory to `PATH` if needed.

```sh
./install.sh
```

From another directory, use `sh /path/to/agy-swap/install.sh`.

## Profiles

```sh
agyswap login work                # Open agy and complete its sign-in
agyswap login personal
agyswap list                      # * marks the selected profile
agyswap status
agyswap switch personal
agyswap switch                    # Next enabled profile, wrapping in registration order
agyswap                           # Open agy, switching first if the selected profile is exhausted
agyswap --no-auto                 # Open agy with the selected profile and skip quota checks
agyswap run work -- -p 'Summarize this repository'
agyswap run -- --help             # Forward --help to agy after the default quota check
agyswap run --no-auto -- --help   # Forward --help to agy with zero quota checks
```

`add <name>` registers a profile without launching `agy`. The first registration selects a default. `login <name>` registers it if needed and opens the regular `agy` session. Follow the sign-in flow in that session. If your browser currently uses a different Google account, choose the intended account when signing in. Names are case-sensitive and use 1 to 64 ASCII letters, digits, hyphens or underscores, starting with a letter or digit.

`disable <name>` excludes a profile from automatic rotation and `switch` with no name. Explicit `switch <name>` and `run <name>` still work. `enable <name>` returns the profile to rotation. `remove <name>` unregisters the profile and keeps its local login, settings, and history. Registering the same name restores access to that data. Removing the selected profile selects the next enabled profile in rotation order, or the next remaining profile if every remaining profile is disabled.

Each `run` inherits the current working directory and terminal streams and forwards the arguments after `--` exactly. It returns the native process's exit status or signal. Different profiles can run in parallel. A second managed `agy` invocation for a busy profile reports an error, which keeps overlapping invocations from opening the same local conversation store.

The profile lock stays with native `agy` if a quota monitor exits while its `agy usage` process is still running. The lock releases when the native process exits, even if it started background processes.

## Quota

```sh
agyswap usage
agyswap usage work --json
agyswap watch --once
agyswap watch --interval 300
agyswap auto --once --threshold 90 --dry-run
agyswap auto --threshold 90 --interval 300
```

Bare `agyswap` and `agyswap run` without a profile name check quota before launching when another enabled profile exists. The default threshold is 100% used. If a measured enabled bucket has zero remaining quota, the wrapper checks enabled alternatives starting after the selected profile and wrapping in registration order. It saves the first idle profile with the same enabled bucket IDs and valid quota below the threshold in every enabled bucket.

Busy profiles and unusable or incomparable reports are skipped. An unavailable or incomplete report for the selected profile keeps its selection, as does an exhausted scan with no eligible alternate. Launch-time checks share a budget of about 10 seconds. The wrapper sends any quota diagnostics and switch notices to stderr.

`login`, `run <name>`, and `--no-auto` skip launch-time quota checks. A selection made during a scan takes precedence over the automatic selection. If another operation still holds the registry lock when the scan finishes, the launch uses the latest saved selection. Arguments after `--` go directly to `agy`.

`usage` delegates to native `agy usage`. `watch --once` shows native usage for every registered profile and exits nonzero if any profile could not report usage. `auto` uses the same rotation rule for idle profiles and accepts a custom `--threshold` in percent used. `--dry-run` prints the proposed selection and `--once` performs one check.

`watch` and `auto` run in the foreground, report busy profiles, and wait 300 seconds between checks by default. Google recommends refreshing quota when needed because each native check fetches fresh data. Use `usage` or `watch --once` for a snapshot. [Google quota guidance](https://github.com/google-antigravity/antigravity-cli/issues/2053#issuecomment-7276575602)

## Storage and scope

The store defaults to `${XDG_DATA_HOME:-$HOME/.local/share}/agy-swap`. An absolute `AGY_SWAP_HOME` overrides it. Use a private directory (mode `700`) if you provide an existing path. Each registered profile uses its own `HOME` and XDG config, data, cache, and state directories under `profiles/`. Uppercase letters are stored as a tilde followed by the lowercase letter, so `Work` uses `profiles/~work` and `work` uses `profiles/work` even on a case-insensitive filesystem. `agyswap` updates the registry under a lock and replaces it atomically.

Managed invocations point D-Bus at an unreachable address so `agy` can use its local OAuth fallback. `agy` handles sign-in and writes its own credentials. The wrapper clears inherited Antigravity storage and alternate-authentication overrides for these invocations. Explicit native arguments can override the profile environment, including `agy acp` options that set storage paths. `AGY_SWAP_BIN` can select an executable in place of `agy` on `PATH`.

Profile selection applies to managed launches through `agyswap` on Linux. Your regular `agy` command and the Antigravity desktop app keep their own account and settings.

Inspired by [realiti4/claude-swap](https://github.com/realiti4/claude-swap).

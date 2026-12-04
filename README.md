# agyswap

`agyswap` manages accounts and profiles for the official Google Antigravity terminal CLI (`agy`) on Linux. Sign in through `command agy`, save each account with `agyswap add`, and switch which account future `agy` sessions use. A live native conversation stays on the account it started with.

## Install

Install Google Antigravity CLI and put `agy` on your `PATH`. Account import and quota commands use the formats from `agy` 1.5.22. [Google Antigravity CLI installation](https://antigravity.google/docs/install?tab=cli)

With Rust 1.89 or later, run the installer from the checkout. It uses Cargo's configured installation root, which defaults to `$HOME/.cargo`. Add its `bin` directory to `PATH` if needed.

```sh
./install.sh
```

From another directory, use `sh /path/to/agy-swap/install.sh`.

The installer keeps a marked `agyswap shell integration` block at the end of `${ZDOTDIR:-$HOME}/.zshrc` or `~/.bashrc` and updates it on reruns. For zsh it resolves `ZDOTDIR` after loading `.zshenv`. The block owns the `agy` command name and clears any `agy` alias defined earlier in startup so the function can handle launches. Reopen your interactive shell once to load it. Bash login shells load it when their login startup file sources `~/.bashrc`.

To restore direct `agy` launches, delete the entire marked block and open a new shell.

## Profiles

```sh
command agy                       # Sign in to your first Google account
agyswap add                       # Save it as account-1
command agy                       # Use /logout, then sign in to another Google account
agyswap add                       # Save it as account-2
agyswap list                      # Show profiles, the active selection, and remaining quota
agyswap use 2; agy                 # Open the second profile shown by list
agyswap switch 1                  # Select the first profile shown by list
agyswap smart switch              # Select the profile with the most usable quota now
agyswap smart auto                # Enable quota-based rotation before future launches
agyswap smart auto off            # Use the saved selection without checking quota
agyswap rm 2                      # Unregister the second profile and keep its local data
```

`add` copies the current native `agy` sign-in into a private account profile. To refresh an account after signing in again with `command agy`, run `agyswap add`. Agyswap matches the email in the captured sign-in without regard to case and keeps the profile's alias, settings, and history. A new OAuth grant clears the account's cached quota. The first saved profile is selected automatically. If the registry contains a legacy link to the native sign-in, a successful save replaces the link and carries over its selection when it was selected.

`use <number>` and `switch <number>` select by the current 1-based position in `agyswap list`. `rm <number>` shows the resolved profile on stderr and asks you to type its alias on stdin. Once confirmed, it unregisters the profile and renumbers the rows below it. If the row changes while you confirm, run `agyswap list` again before retrying. Removing the selected profile selects the next enabled profile in registration order, wrapping around if needed. If every remaining profile is disabled, it selects the next remaining profile. A removed profile keeps its local data. Saving the same saved account again restores its alias and history.

With shell integration, `agy` opens the selected profile by default. With no selected profile, it opens the native sign-in. Use `command agy` anytime to open the native sign-in for `agyswap add`. Both `agy install` and `agy update` go directly to the vendor CLI.

`use` and `switch` can select legacy isolated and linked profiles by number, including disabled profiles. A legacy linked profile opens the same native sign-in as `command agy`. Smart rotation skips linked and disabled profiles as targets. A disabled legacy link keeps its opt-out when first imported. To re-enable a disabled saved account, sign in to that account with `command agy` and run `agyswap add`. To use a legacy isolated account in rotation, sign in to the same account with `command agy` and run `agyswap add` to create or refresh a rotation-eligible saved profile. The legacy isolated profile keeps its own alias and local data.

`agy` inherits the current working directory and terminal streams, forwards native arguments, and returns the native process's exit status or signal. Different profiles can run in parallel. A second managed `agy` invocation for a busy profile reports an error, which keeps overlapping invocations from opening the same local conversation store. The profile lock releases when the native process exits, even if it started background processes.

Within an `agyswap` store, the integrated `agy` fallback and legacy linked profiles share a lock for the native profile. `command agy` bypasses the wrapper.

## Quota

`agyswap smart auto` enables quota-based rotation before future `agy` launches. The default is manual selection. Run `agyswap smart auto off` to return to manual selection. The setting persists across launches. Running sessions keep the account they started with.

When launch-time rotation is on and an eligible alternate exists, the wrapper checks the selected profile for exhaustion. If a measured enabled bucket has zero remaining quota, it checks eligible alternatives starting after the selected profile and wrapping in registration order. It saves the first idle profile with the same enabled bucket IDs and positive quota in every enabled bucket. A selected legacy linked profile launches without automatic quota checks.

`agyswap smart switch` is a one-time selection that works with either auto setting. It ranks eligible profiles by the lowest remaining fraction across their enabled quota buckets and selects the profile with the highest such fraction above zero. Ties favor the current profile, then registration order. It compares reports with the current profile's bucket IDs when available, skipping that check for a legacy linked selection. If the selected profile is linked or cannot report, the usable reports must agree on bucket IDs. The scan skips busy profiles and unavailable reports and shares a budget of about 10 seconds.

Busy profiles and unusable or incomparable reports are skipped. An unavailable or incomplete report for the selected profile keeps its selection, as does an exhausted scan with no eligible alternate. Launch-time checks share a budget of about 10 seconds. The wrapper sends any quota diagnostics and switch notices to stderr.

A manual selection made during a scan takes precedence, even if you select the current profile again. Turning smart auto off during a launch-time scan prevents that scan from changing the selection, even if you turn it back on before the scan finishes. If another operation still holds the registry lock when the scan finishes, the launch uses the latest saved selection.

`list` numbers profiles in registration order and marks the active profile and any disabled profiles. Saved accounts show their email and alias.

Each quota row shows the remaining percentage and, when available, the local reset time and how long until it resets. Multiple model groups have separate headings, with the `5h` window followed by `7d` for weekly quota. If the local time zone is unavailable, the reset time is labeled `UTC`. The command gives each profile up to 10 seconds and continues when a check fails. If an isolated or saved profile has an earlier successful reading, the list shows the last seen percentage for its lowest measured bucket and the age of that reading. For a legacy linked profile, `list` shows a live snapshot of the native sign-in, which can change outside `agyswap`.

## Storage and scope

The store defaults to `${XDG_DATA_HOME:-$HOME/.local/share}/agy-swap`. An absolute `AGY_SWAP_HOME` overrides it. Use a private directory (mode `700`) if you provide an existing path. Each separate profile uses its own `HOME` and XDG config, data, cache, and state directories under `profiles/`. Uppercase letters are stored as a tilde followed by the lowercase letter, so `Work` uses `profiles/~work` and `work` uses `profiles/work` even on a case-insensitive filesystem. `agyswap` updates the registry under a lock and replaces it atomically.

To recover a removed legacy isolated profile, restore a registry backup and the retained `profiles/` data to a separate private store. Set `AGY_SWAP_HOME` to its absolute path when running `agyswap list`, `agyswap use <number>`, and integrated `agy`.

For separate profiles, managed commands point D-Bus at an unreachable address so `agy` can use its local OAuth fallback. `agy` handles sign-in and writes its own credentials. The wrapper clears inherited Antigravity storage and alternate-authentication overrides for those profiles. Explicit native arguments can override their profile environment, including `agy acp` options that set storage paths. `AGY_SWAP_BIN` can select an executable in place of `agy` on `PATH`.

`add` reads the AGY sign-in over a Unix D-Bus socket from the desktop Secret Service login collection, or from the default collection if no login collection exists. If Secret Service or the entry is absent, it reads the native file fallback in `~/.gemini/antigravity-cli/antigravity-oauth-token`. Unlock the selected collection before importing from a locked keyring. Each saved account gets its own profile and a mode `600` copy of the native sign-in record. The registry stores its email and last quota measurement. `command agy` uses the existing native sign-in and profile data.

Inspired by [realiti4/claude-swap](https://github.com/realiti4/claude-swap).

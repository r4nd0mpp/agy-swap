# agyswap

Switch between multiple Google accounts in the official **Google Antigravity CLI (`agy`)** on Linux — without losing your conversation history.

`agyswap` keeps each account's OAuth credentials isolated while sharing your local Antigravity sessions (`conversations`, `brain`, `annotations`, `implicit`) and configuration (`~/.gemini/config`, `settings.json`, `jetski_state.pbtxt`, `history.jsonl`) across profiles, and can automatically rotate to an account with available quota when one runs out.

## Features

- **One-command account capture:** Sign in normally with `command agy`, then run `agyswap add` to save the account.
- **Plain `agy` workflow:** Shell integration routes `agy` to your selected profile automatically (`command agy` always opens the native sign-in).
- **Shared sessions across swaps:** Swapping accounts keeps all your conversations and context accessible instead of starting from an empty history.
- **Live quota overview:** `agyswap list` shows remaining quota percentages, reset times, and countdowns for every saved account.
- **Smart quota rotation:** `agyswap smart switch` picks the account with the most usable quota; `agyswap smart auto` rotates automatically before launch when the active account hits 0% (including mixed-tier and multi-group accounts).
- **Safe concurrent locks:** Prevents overlapping `agy` processes on the same profile from corrupting local state.

## Requirements

- Linux with **zsh** or **bash** (for shell integration)
- **Google Antigravity CLI (`agy`)** `1.5.22+` on your `PATH` ([installation guide](https://antigravity.google/docs/install?tab=cli))
- **Rust `1.89+`** and Cargo (to build from source)

## Install

Clone the repository and run the installer:

```sh
git clone https://github.com/r4nd0mpp/agy-swap.git
cd agy-swap
./install.sh
```

`install.sh` builds and installs `agyswap` via Cargo (defaulting to `$HOME/.cargo/bin` — ensure that directory is on your `PATH`) and adds a managed `agyswap shell integration` block to `${ZDOTDIR:-$HOME}/.zshrc` or `~/.bashrc`.

Reopen your terminal once to activate the `agy` wrapper.

> To uninstall shell integration later, delete the `# >>> agyswap shell integration >>>` ... `# <<< agyswap shell integration <<<` block from your shell rc file and open a new shell.

## Quick Start

```sh
# 1. Sign in to your first Google account and save it
command agy
agyswap add

# 2. Sign out (/logout) in native agy, sign in to a second account, and save it
command agy
agyswap add

# 3. View saved accounts, active selection, and live quota
agyswap list

# 4. Switch accounts and launch agy as usual
agyswap use 1
agy
```

## Commands

| Command | Description |
|---|---|
| `agyswap add` | Save the current native `agy` sign-in as a profile, or refresh an existing account's OAuth token. |
| `agyswap list` | List all profiles with their number, email, active status, and live quota breakdown. |
| `agyswap current` | Print the active profile alias (or `--email` for the email) for shell prompts without querying quota. |
| `agyswap rename <n> <alias>` | Rename profile `<n>` to a custom alias (e.g. `work`, `pro`, `personal`). |
| `agyswap use <n>` / `agyswap switch <n>` | Select profile `<n>` (1-based index from `agyswap list`) for future `agy` launches. |
| `agyswap rm <n>` | Unregister profile `<n>` after confirming its alias (keeps local profile data on disk). |
| `agyswap smart switch` | Immediately select the enabled profile with the most usable remaining quota. |
| `agyswap smart auto` | Enable automatic quota-based rotation before future `agy` launches. |
| `agyswap smart auto off` | Return to manual profile selection (default). |
| `agyswap version` / `agyswap --version` | Show the installed `agyswap` version. |
| `agyswap update` | Update to the latest GitHub release (downloads verified prebuilt Linux binary when available, or rebuilds from source via Cargo; supports `--check` and `--force`). |

### Native Passthrough

- `agy ...` runs the currently selected profile with all arguments, working directory, and exit code preserved.
- `command agy` bypasses `agyswap` and opens the native sign-in (used for signing in before `agyswap add`).
- `agy install` and `agy update` always go directly to the native `agy` binary.

## Smart Quota Rotation

- **Manual by default:** Launching `agy` opens your selected profile without extra quota checks.
- **Auto-rotation (`agyswap smart auto`):** Before launching `agy`, if the selected profile has an exhausted quota bucket (`0%`), `agyswap` checks eligible alternates in registration order and switches to the first idle profile with remaining quota on shared buckets.
- **On-demand best pick (`agyswap smart switch`):** Ranks eligible profiles by their remaining fraction on shared enabled quota buckets (supporting mixed-tier and multi-group accounts such as Gemini + Claude/GPT) and selects the highest one above `0%`. Ties keep the current profile, then fall back to registration order.
- **In-flight sessions stay stable:** A live `agy` conversation stays on the account it started with; switching applies to subsequent launches. Quota scans share a ~10-second budget and never block indefinitely.

## Shared Sessions & Storage

- **Store location:** `${XDG_DATA_HOME:-$HOME/.local/share}/agy-swap` (override with an absolute `AGY_SWAP_HOME`, mode `700`).
- **Isolated credentials:** Each profile has its own `HOME` and XDG directories under `profiles/<alias>/`, with a mode `600` copy of its OAuth token. Managed launches point D-Bus at an unreachable address so `agy` reads only that profile's local token.
- **Shared sessions & config (managed profiles):** Each isolated or saved profile links its session directories (`conversations`, `brain`, `annotations`, `implicit`), config directory (`.gemini/config`), and CLI config/state files (`settings.json`, `jetski_state.pbtxt`, `history.jsonl`) to `shared/` so adding or switching accounts keeps your conversations, MCP servers, permissions, trusted workspaces, and onboarding state without re-prompting. Only OAuth credentials and per-account scope remain isolated. Migration runs automatically under lock on the first managed `agy` invocation (including `agyswap list` or quota checks), preserving colliding session files under `.migrated-<n>` suffixes and refusing to overwrite custom symlinks. Native (`command agy`) and legacy linked profiles keep their data in `~/.gemini/`.
- **Keyring import:** `agyswap add` reads the active native sign-in over a local Unix D-Bus socket from the desktop Secret Service (`login` collection, falling back to `default`), or from `~/.gemini/antigravity-cli/antigravity-oauth-token` when Secret Service is absent.
- **Disabled & legacy profiles:** To re-enable a disabled saved account, sign in to that account with `command agy` and run `agyswap add`. To bring a legacy isolated profile (enabled or disabled) into smart rotation, sign in to the same account with `command agy` and run `agyswap add` to create a rotation-eligible saved profile; the legacy isolated profile keeps its own alias and local data.
- **Custom binary:** Set `AGY_SWAP_BIN` to point to a specific `agy` executable.

## Credits

Inspired by [realiti4/claude-swap](https://github.com/realiti4/claude-swap).

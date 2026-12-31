# agyswap

Switch between multiple Google accounts in **Google Antigravity CLI (`agy`)** on Linux — while keeping your conversations, settings, and config shared.

## Install

Requires Linux (`bash`, `zsh`, or `fish`) and [`agy` 1.5.22+](https://antigravity.google/docs/install?tab=cli). No Rust toolchain required.

**With `uv` (isolated tool environment):**

```sh
uv tool install https://github.com/r4nd0mpp/agy-swap/archive/refs/heads/main.tar.gz
# or run without installing:
uvx --from https://github.com/r4nd0mpp/agy-swap/archive/refs/heads/main.tar.gz agyswap list
```

**With the standalone installer (also configures the `agy` shell wrapper):**

```sh
curl -fsSL https://raw.githubusercontent.com/r4nd0mpp/agy-swap/main/install.sh | sh
```

Or from a cloned repository (`AGY_SWAP_FROM_SOURCE=1` forces a local source build and auto-installs Rust via `rustup` if needed):

```sh
git clone https://github.com/r4nd0mpp/agy-swap.git
cd agy-swap
./install.sh
```

Reopen your terminal once to load the `agy` wrapper.

## Quick Start

```sh
command agy            # Sign in to account 1
agyswap add            # Save it

command agy            # Run /logout, sign in to account 2
agyswap add            # Save it

agyswap list           # See accounts & live quota
agyswap use 1          # Pick account 1
agy                    # Launch agy normally
```

## Commands

| Command | What it does |
|---|---|
| `agyswap add` | Save the current native `agy` login (or refresh its token). |
| `agyswap list` | Show saved accounts, active selection, and live quota. |
| `agyswap use <n>` / `switch <n>` | Switch to account `<n>` from `agyswap list`. |
| `agyswap rename <n> <alias>` | Rename an account (e.g. `work`, `pro`, `personal`). |
| `agyswap current [--email]` | Print the active account alias or email (for shell prompts). |
| `agyswap rm <n>` | Remove an account from the list (keeps local data). |
| `agyswap smart switch` | Switch to the account with the most usable quota now. |
| `agyswap smart auto [off]` | Auto-rotate before launch when the active account hits 0%. |
| `agyswap version` | Show installed version (`--version` / `-V`). |
| `agyswap update` | Update to the latest release (`--check`, `--force`). |

## How It Works

- **Only the account changes:** OAuth tokens are isolated per profile; conversations, brain, settings, MCP config, and onboarding state are shared under `${XDG_DATA_HOME:-$HOME/.local/share}/agy-swap/shared/`.
- **Native bypass:** Use `command agy` anytime to open native `agy` directly (e.g. to sign in before `agyswap add`). `agy install` and `agy update` always pass straight through.
- **Uninstall shell wrapper:** Remove the `# >>> agyswap shell integration >>>` block from `~/.zshrc`, `~/.bashrc`, or `~/.config/fish/config.fish` and open a new shell.

Inspired by [realiti4/claude-swap](https://github.com/realiti4/claude-swap).

---
description: Configure context-lens as your statusline
allowed-tools: Bash, Read, AskUserQuestion
---

Set up the silent Context Lens collector through the Claude Code status line using the native `context-lens` binary. Placeholders in `{BRACES}` are values filled in from earlier steps.

## Step 1: Pick the shell

Claude Code runs the statusLine command through bash on macOS, Linux, and WSL. On Windows it uses Git Bash when installed, otherwise PowerShell. Choose `{SHELL}` from the environment's `Platform:` and `Shell:`. On `win32`, also run `echo $OSTYPE` with the Bash tool.

| Platform | Shell / OSTYPE | `{SHELL}` |
|---|---|---|
| `darwin`, `linux` (including WSL) | any | `posix` |
| `win32` | Shell `bash`, or OSTYPE `msys` / `cygwin` | `gitbash` |
| `win32` | anything else | `powershell` |

With `gitbash`, use bash syntax in every step: bash expands PowerShell's `$env:...` before PowerShell runs. In WSL, install and run the Linux `context-lens` binary inside WSL.

## Step 2: Locate the `context-lens` binary

| `{SHELL}` | Command |
|---|---|
| `posix` | `command -v context-lens 2>/dev/null \|\| echo "/Applications/Context Lens.app/Contents/MacOS/context-lens"` |
| `gitbash` | `command -v context-lens 2>/dev/null` |
| `powershell` | `(Get-Command context-lens -ErrorAction SilentlyContinue).Source` |

Use the absolute path to the native `context-lens` binary as `{BIN}` and verify it with `"{BIN}" --version`. If not yet installed on `PATH`, build from source with `cargo build --release -p lens-cli` or use the binary bundled inside `Context Lens.app/Contents/MacOS/context-lens`.

## Step 3: Inspect the current settings

```bash
"{BIN}" setup inspect --shell {SHELL}
```

In PowerShell, prefix the command with `&`. The helper prints JSON with:

- `settingsPath`
- `command`: the statusLine command it will install
- `existing`: `none`, `context-lens`, or `other`, for the current statusLine
- `existingPreview`: a redacted preview of the current command

If it fails (for example, `settings.json` is not valid JSON), show the error and stop. Do not edit `settings.json` by hand.

If `existing` is `other`, ask with AskUserQuestion:

- header: "Existing statusline"
- question: "You already have a status line: `{existingPreview}`. Replace it with context-lens? settings.json is backed up first."
- options: "Replace it" / "Keep my current status line"

On "Keep", stop without changing anything. Only show `existingPreview`, never the raw command, because it may contain secrets.

## Step 4: Install

```bash
"{BIN}" setup install --shell {SHELL}
```

This does the following:

- Backs up `settings.json` to the reported `backupPath`.
- Saves any replaced command to `previousCommandPath`.
- Writes `statusLine` pointing directly to `"{BIN}" hud --statusline`, sets `display.showTerminal` and `display.showLens` to `false` in the per-directory config, and preserves unrelated settings.
- Pass `--lens` only when the user explicitly requests the complete terminal HUD; it enables both display switches.

Test the result with sample input:

```bash
echo '{"model":{"display_name":"Opus"},"context_window":{"used_percentage":12,"context_window_size":200000}}' | {COMMAND}
```

`{COMMAND}` is the `command` from the report. The default collector exits successfully with empty stdout. Verify live capture with a real session ID on the next Claude refresh; do not write synthetic counters into a real session. With an explicitly requested `--lens` install, the sample produces HUD output.

## Step 5: Finish

Report the setup result, the active configuration path, and how to run `/context-lens:configure`. Do not star repositories or modify unrelated settings.

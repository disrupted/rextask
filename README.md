# rextask (working title)

Run tasks in native [Rex](https://www.superlogical.com/rex) floating windows: from
Neovim (overseer.nvim / neotest), from a shell, or from a mise task picker.

## Pieces

- **`rextask` CLI** (Rust): the core. Every task is a Rex floating layer plus a
  record in `$XDG_STATE_HOME/rextask/<id>/`.
- **Neovim plugin** (`lua/`, `plugin/`): an overseer strategy, a `rextask.window`
  component, a neotest attach hook, and `:Rextask`.
- **Picker** (`rextask pick`, ratatui): mise tasks above, open task windows
  below, as two Rex panes in one float. Run it from a shell, or bind it via
  a Rex action that calls `rextask pick` (Neovim goes through that action).

## CLI

```sh
rextask run [-n NAME] [-k KEY] [-r] [-C DIR] [-m] [--focus=false] [-f [--plain] | -w] -- CMD...
rextask follow ID [--plain]     # stream output, exit with the task's status
rextask wait ID
rextask log ID [-n LINES]
rextask ls [--json] [--all]
rextask show|hide|toggle|stop|close [ID | -k KEY]   # default: latest open task
rextask close --finished
rextask prune                   # drop records whose window is gone
rextask pick [--dir DIR] [--running] [--size COLSxROWS]   # picker float (default 100x30)
```

`run --follow --plain` is what editors attach to. It streams the output as
plain lines and exits with the task's code.

## How a task runs

1. `run` saves the caller's environment and calls `session.new_layer` over the
   caller's Rex window. The float runs `rextask exec <id>` with `shell=none, login=false`.
2. `exec` (inside the block) does the following:
   - restores the environment
   - runs the command under `script -q -F output.log`, so the program gets a real
     pty and the log fills live
   - writes `exit.json`
   - prints a footer
   - reports OSC 7501 working/done/error
   - updates the block label: `▶ name`, then `✓ name` or `✗ name (code)`
3. The window stays open after exit until it is replaced (`--replace`, same
   key, finished tasks only) or closed. Once the command has finished, `exec`
   reads keys in the window: `q`/`Esc`/`^C` close it through the API (so Rex
   doesn't ask to confirm like it does for ⌘W), and `\`/`m` minimize it.
   While the command runs, keys go to the command. To make `\` minimize at any
   time, bind it in Rex's `init.lua` to a function that checks the focused
   block for an `app=rextask` program-status record and otherwise returns
   `false`, so the key reaches the terminal as usual.

## Rex quirks this works around (preview.14, API rev 12)

- `shell:"none"` with the default `login` reports exit code 0 for every program.
  Setting `login:false` fixes it (Discord feedback 1568733896332542012).
- Blocks get the Rex server's environment, not the caller's, and there is no
  per-block env option yet. `rextask` forwards the environment itself.
- `rex block stream` is "not implemented" and terminal blocks expose no output
  stream, hence the `script` log.
- Minimized capsules don't show program status yet, so the block label carries
  ✓/✗ instead.

## Development

```sh
mise run build | test | lint | install
```

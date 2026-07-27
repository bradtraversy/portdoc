# Feature: Cross-platform run modes

**From build-plan:** features 18a and 18b
**Status:** complete 2026-07-27. All eight build steps passed. Local gates and
native GitHub CI passed on Ubuntu, macOS, and Windows. Live Linux and macOS
lifecycle checks passed, with the accepted Windows live-test and cross-platform
sign-in-test gaps recorded in Step 8.

## Goal

Let an interactive plain `portdoc` launch ask whether to run attached to the
current terminal or under the operating system's native per-user process
manager. Also provide explicit, noninteractive lifecycle commands. Background
start must run PortDoc immediately, start it again at future user sign-ins, and
support Linux, macOS, and Windows in the same feature.

The safety boundary is strict: PortDoc manages only its named native manager
entry. It never selects a listener PID, kills an arbitrary process, or spawns a
replacement server itself.

## In scope

- Make plain `portdoc` ask interactive terminal users whether to run:
  - in the foreground, attached to the current terminal; or
  - in the background, managed by the current user's native operating-system
    service manager.
- Keep noninteractive invocations prompt-free. Plain `portdoc` without an
  interactive terminal preserves the existing foreground behavior.
- Add these public CLI commands:
  - `portdoc foreground` runs the server attached to the current terminal and
    preserves `Ctrl+C` behavior.
  - `portdoc background start` installs or refreshes the current user's native
    manager entry, starts it now, waits for a verified PortDoc health response,
    and opens the dashboard unless `--no-open` is set.
  - `portdoc background stop` stops the manager entry now but leaves sign-in
    startup configured.
  - `portdoc background status` reports whether the entry is configured,
    whether its native manager considers it active where that state is
    available, and whether the configured PortDoc health endpoint is reachable.
  - `portdoc background disable` stops the entry, unregisters it, and removes
    the generated definition so it will not start at the next sign-in.
- Preserve existing behavior around the new launch choice:
  - `portdoc ui` remains a foreground alias.
  - `portdoc --json` continues to print a snapshot and exit without touching
    run-mode management.
  - Global `--port` and `--no-open` continue to work, including
    `portdoc background start --port 7799`.
- Add a hidden, noninteractive managed-server entrypoint used only by native
  manager definitions. It must never open a browser or prompt for input.
- Use native, per-user supervision without administrator privileges:
  - Linux: `portdoc.service` under the systemd user manager, enabled and started
    with `systemctl --user`.
  - macOS: `com.traversymedia.portdoc` in `~/Library/LaunchAgents`, managed with
    `launchctl` in the logged-in user's GUI domain.
  - Windows: a least-privilege `PortDoc` task in Task Scheduler, triggered when
    the current user signs in and started on demand with `schtasks`.
- Manager definitions use the absolute path returned by
  `std::env::current_exe`, pass an explicit port, and invoke only the hidden
  managed-server entrypoint. Paths and arguments are escaped for each native
  definition format without passing a command string through a shell.
- Configure each manager for one PortDoc instance and bounded restart after an
  unexpected failure. An explicit stop or disable must not trigger that restart.
- Capture the current `PATH` in Linux and macOS native definitions when
  background start refreshes them, so existing Git, Docker, and configured
  editor integrations do not silently disappear under a smaller login-manager
  environment. Windows Task Scheduler has no environment field in its execution
  action schema, so the task runs as the current user and uses the user
  environment cached by Task Scheduler. Do not persist the rest of the
  launching process environment or add a shell wrapper.
- Make background start idempotent. Re-running it safely stops the named manager
  entry, refreshes its executable path, port, and environment, then starts that
  same entry. It never acts on a process found only by port or PID.
- Render and validate a refreshed definition before disturbing an existing
  managed instance, replace definitions atomically, and persist a changed
  background port only after start succeeds. If a manager operation fails,
  preserve the previous config and report the exact manager failure. Full
  cross-version rollback belongs to feature 18c.
- Refuse background start when the target port already serves a foreground
  PortDoc or a non-PortDoc listener. A background health response is treated as
  owned only when the stable native manager entry is also registered. Report
  every other conflict without stopping it.
- Add bounded start and stop waits. A manager command or health check that does
  not complete in time returns a useful error instead of hanging.
- Handle managed shutdown correctly:
  - Linux and macOS accept the normal termination signal and let axum shut down
    gracefully.
  - Windows uses Task Scheduler's named task lifecycle and never falls back to
    `taskkill` against a discovered listener.
- Extend `GET /api/health` additively with the current process ID and run mode so
  lifecycle commands can distinguish a managed PortDoc from a foreground
  instance.
- Persist the configured background port as an optional field in the existing
  local config. Old config files remain valid, and background configuration
  does not change ignored services or editor settings.
- Stop and disable continue to address the stable native manager name even when
  the local config is missing or malformed. Status reports an unknown health
  endpoint in that case instead of guessing which port the existing entry uses.
- Update the README command reference, explain the native manager used on each
  operating system, and remove the stale claims that service Restart is still
  available.

## Out of scope

- Remembering a preferred answer to the interactive question.
- Installer and Homebrew upgrade hooks that stop and restore a managed process
  while replacing the binary. That is feature 18c.
- Transactional restoration of a prior binary, definition, config, and running
  state after an upgrade failure. That is feature 18c.
- A dashboard button for starting, stopping, or restarting PortDoc itself.
- Restoring the removed Restart action for services shown in the dashboard.
- System-wide services, administrator elevation, running before user sign-in,
  or enabling Linux user lingering.
- Non-systemd Linux service managers. Foreground mode remains available and
  background commands return a clear unsupported-manager error.
- Automatic updates, remote control, network binding, or telemetry.

## Build loop

Build one step at a time, never the whole feature at once.

1. Plan mode lays out the step before any code.
2. The AI implements just that step.
3. It shows the diff, not full files, and reports the verification evidence.
4. Brad approves before the next step begins.
5. Checkpoint commits remain optional. `/complete` makes the feature-level
   commit after every step passes.

## Build steps

- [x] **Step 1 - Separate server execution from CLI routing** - extract the
  reusable server runner, add explicit `foreground` plus the hidden managed
  entrypoint, carry a typed `RunMode` into the health route, and support graceful
  termination on Unix while preserving plain `portdoc`, `portdoc ui`,
  `--no-open`, `--port`, and `--json`. Add CLI and health-contract tests.
  *Done when:* `cargo test`, `cargo clippy -- -D warnings`, and
  `cargo fmt --check` pass on Linux; existing commands retain their behavior;
  the hidden entrypoint never opens a browser; `/api/health` includes `pid` and
  `run_mode`.
- [x] **Step 2a - Lock lifecycle types and config** - add platform-neutral types
  for manager configuration, manager status, and typed lifecycle errors; add the
  optional persisted background port without changing old config behavior.
  *Done when:* zero is rejected as a managed port; pre-18a, missing, malformed,
  and unknown-field config cases retain their behavior; a configured background
  port round-trips under `cargo test`.
- [x] **Step 2b - Add the manager command runner** - add an injectable,
  deadline-aware direct argv runner that captures stdout, stderr, exit code,
  spawn failures, read failures, and timeouts without invoking a shell in
  production code. *Done when:* focused cross-platform fixtures prove successful
  output, nonzero stderr, missing-program errors, and bounded timeout behavior
  under `cargo test`.
- [x] **Step 2c - Render all native definitions** - add pure renderers for the
  Linux unit, macOS plist, and Windows task XML. Test spaces, quotes, XML
  entities, missing config, systemd specifier characters, control characters,
  and non-ASCII paths without invoking a real manager. *Done when:* every
  definition points at the exact executable, explicit managed entrypoint, and
  port; Linux and macOS include the captured `PATH`; Windows contains no invented
  environment field or shell wrapper; renderer edge cases pass under
  `cargo test`.
- [x] **Step 3 - Implement Linux systemd user management** - write the user unit
  atomically, use only `systemctl --user` for enable, start, stop, status, and
  disable, and keep stop separate from disable. Never infer ownership from the
  listening port. *Done when:* injected-runner tests prove the exact command
  sequence, atomic replacement, status mapping, failure propagation, and that
  stop does not disable sign-in startup while disable removes the unit. Live
  lifecycle proof runs in Step 8 after Step 6 exposes the public commands.
- [x] **Step 4 - Implement macOS LaunchAgent management** - write the per-user
  plist atomically, reuse a shared atomic-definition helper extracted from the
  Linux implementation, use the current GUI launchd domain for bootstrap,
  bootout, kickstart, and status, and keep the plist after stop but remove it on
  disable. *Done when:* macOS-targeted tests prove definition paths, XML
  escaping, and command sequences, including separate stop and disable behavior.
  Live lifecycle proof runs in Step 8 after Step 6 exposes the public commands.
- [x] **Step 5 - Implement Windows scheduled-task management** - register a
  current-user logon task at limited privilege from an XML definition, start it
  on demand, query registration without locale-dependent status parsing, end
  only that named task, and delete only that named task on disable. *Done when:*
  Windows-targeted tests prove XML escaping, exact `schtasks` argument
  sequences, and separate stop and disable behavior. Live lifecycle proof runs
  in Step 8 after Step 6 exposes the public commands.
- [x] **Step 6 - Wire lifecycle commands and conflict handling** - connect the
  public background commands to the platform manager, persist the port only
  after a successful start, verify `run_mode: background` with bounded retries,
  and report not configured, stopped, running, unhealthy, unsupported, and
  port-conflict outcomes. Stop and disable address only the stable native
  manager entry and verify the resulting manager state. *Done when:* unit tests
  cover each state and ownership check; a foreground PortDoc or unrelated
  listener on the target port is never stopped; every command exits promptly
  with actionable output.
- [x] **Step 7 - Add the interactive launch choice** - prompt only when plain
  `portdoc` has an interactive terminal, route foreground and background choices
  through the explicit commands, and handle an already-running PortDoc without
  creating a port fight. `portdoc ui`, `portdoc --json`, explicit lifecycle
  commands, and noninteractive invocations never prompt. *Done when:* CLI tests
  cover both choices, EOF or cancelled input, noninteractive behavior, and an
  already-running instance; the prompt itself contains only the two requested
  run modes.
- [x] **Step 8 - Document and prove all three platforms** - update README usage
  and limitations, remove stale Restart wording, run the full Rust and frontend
  gates, and require the Ubuntu, macOS, and Windows CI matrix. Record live
  foreground, start, status, stop, sign-in startup, and disable evidence from
  each operating system before completion. *Done when:* `cargo fmt --check`,
  `cargo test`, `cargo clippy -- -D warnings`, `npm run lint`, and
  `npm run build` pass; all three CI operating systems pass; the manual lifecycle
  matrix has no unresolved failure, or Brad explicitly accepts any recorded
  verification gaps.
  *Accepted evidence (2026-07-27):* all local gates passed, and both push and
  pull-request CI passed on Ubuntu, macOS, and Windows. Live Linux foreground,
  background start, status, terminal detachment, stop, and disable passed. Brad
  reported the macOS foreground and background lifecycle working correctly.
  The Windows source build stopped before compiling PortDoc because that
  machine's active GNU Rust toolchain lacked `dlltool`; native Windows CI passed
  the feature tests and strict Clippy. Sign-in startup was not manually tested
  on any platform. Brad accepted the Windows live-test and sign-in-test gaps and
  approved proceeding on the automated and available live evidence. These are
  accepted verification gaps, not passing manual evidence.

## Files / areas

- `src/main.rs` - CLI routing and compatibility aliases.
- `src/server.rs` - reusable server runner, run mode, health state, and shutdown.
- `src/background/mod.rs` - platform-neutral lifecycle contract, status model,
  orchestration, health verification, and typed errors.
- `src/background/linux.rs` - systemd user-unit renderer and commands.
- `src/background/macos.rs` - LaunchAgent plist renderer and launchctl commands.
- `src/background/windows.rs` - Task Scheduler XML renderer and schtasks commands.
- `src/config.rs` - optional background port with backward-compatible serde.
- `Cargo.toml` / `Cargo.lock` - only if a small cross-platform dependency is
  justified by implementation. Prefer the standard library and existing tokio.
- `README.md` - explicit command reference, platform terminology, limitations,
  and removal of stale Restart claims.
- `.github/workflows/ci.yml` and release workflow only if the existing
  three-platform test matrix needs a targeted command or fixture adjustment.

## Data / contracts

- `RunMode` has exactly two serialized values in this feature:
  `foreground` and `background`.
- `GET /api/health` remains backward compatible and adds:

  ```json
  {
    "status": "ok",
    "version": "<package version>",
    "pid": 1234,
    "run_mode": "foreground"
  }
  ```

- Existing health consumers must continue to work when they read only `status`
  and `version`.
- Existing config adds an optional `background_port` integer. Missing means no
  remembered managed port and defaults to 7788 when a new background entry is
  created. Old config files and unknown future keys remain tolerated.
- Internal `BackgroundSpec` carries the absolute executable path, port, captured
  `PATH` where the manager supports it, and platform definition location.
- Internal `BackgroundStatus` separates native registration from endpoint
  health. A registered but unhealthy entry must never be reported as running
  successfully.
- Successful start health must report `run_mode: background` and a positive PID.
- Public status output uses these stable meanings:
  - `not configured` - no named native manager entry exists.
  - `stopped` - the entry exists but the configured managed health endpoint is
    not reachable.
  - `running` - the entry exists and health reports `run_mode: background`.
  - `unhealthy` - the manager reports an active or failed entry but the expected
    managed health response is absent.
  - `port conflict` - the configured port answers as foreground PortDoc or is
    occupied by something other than the expected managed instance.
- `background status` exits 0 only for `running`; other states exit nonzero.
- `background stop` never unregisters startup. `background disable` always
  stops and unregisters the exact named entry.

## Testing

- Rust unit tests are required for all logic-bearing steps.
- Use `Cli::try_parse_from` coverage for public commands, legacy aliases, global
  flags, and the hidden managed entrypoint.
- Test health serialization and parsing, including malformed JSON, wrong run
  mode, wrong port, and timeout.
- Test config loading and saving with pre-18a files and `background_port`.
- Test unit, plist, and task XML renderers with executable paths containing
  spaces, quotes, ampersands, systemd `%` specifiers, backslashes, control
  characters, and non-ASCII characters. Unsafe control characters must be
  escaped correctly or rejected before any native definition is replaced.
- Test manager command sequences through an injected runner. Unit tests must not
  install, start, stop, or delete real operating-system entries.
- Test failed manager registration, start, stop, and health verification. A
  failure must preserve the prior config and return an actionable error.
- The Ubuntu, macOS, and Windows CI matrix must compile and run the applicable
  platform tests. No platform is allowed to land as a stub.
- Live verification is required on each operating system because CI cannot prove
  sign-in startup or terminal detachment. Brad runs the foreground and manager
  commands; the AI inspects output and health evidence without starting a dev
  server itself.
- Verify stop versus disable separately, close the launching terminal after
  background start, and sign out and back in before calling the feature
  complete.

## Notes for the AI

- Treat OS managers as the only process owners. Never reconstruct an argv from a
  probed service and never call `Command::spawn` to replace PortDoc.
- Manager commands must execute directly with an argv vector, never through
  `sh`, `cmd /C`, or PowerShell string evaluation.
- Do not target a PID returned by the probe. The existing `/api/stop` and
  `taskkill` support are for dashboard services, not PortDoc lifecycle.
- Keep platform-specific code behind `src/background/` cfg boundaries. Public
  CLI routing must not accumulate operating-system branches.
- Use atomic writes for generated unit, plist, task XML, and config files.
- Avoid locale-dependent parsing of manager output. Prefer exit status, stable
  machine-readable output, and the PortDoc health contract.
- Background start must refresh the absolute executable path so a later
  installer can move or replace the binary without leaving a stale definition.
- Keep native names stable: `portdoc.service`,
  `com.traversymedia.portdoc`, and `PortDoc`.
- Linux uses `WantedBy=default.target` and a restart-on-failure policy. macOS
  uses `RunAtLoad`, `KeepAlive`, and the per-user GUI domain. Windows uses an
  ONLOGON trigger, limited privilege, ignore-new multiple-instance policy, and
  a bounded restart-on-failure policy.
- Task Scheduler XML execution actions expose only command, arguments, and
  working directory. Do not invent an environment element. The current-user
  task uses Task Scheduler's cached user environment.
- Relevant platform contracts:
  - systemd documentation: https://www.freedesktop.org/software/systemd/man/latest/
  - Apple launchd job guidance:
    https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html
  - Microsoft schtasks reference:
    https://learn.microsoft.com/windows-server/administration/windows-commands/schtasks

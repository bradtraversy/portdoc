# Fix: Remove unsafe restart action

**Type:** Fix (not a build-plan item)
**Status:** complete

## The problem

Manual Linux validation of `v0.1.2-rc.1` showed that Restart is not safe for a
supervised development server. PortDoc targeted the process listening on the
port instead of the process supervisor, left the original watcher tree behind,
and launched a non-equivalent replacement attached to PortDoc's terminal.

The current implementation cannot reliably reconstruct ownership or supervisor
behavior for arbitrary development servers across Linux, macOS, and Windows.
It can therefore stop the wrong layer of a process tree and make PortDoc the
replacement process's accidental supervisor.

## The fix

Revert the Restart feature introduced by merge commit `575b819`. Remove its API,
process relaunch behavior, probe metadata, snapshot fields, and frontend actions
on every supported platform.

Preserve the existing safe Stop behavior, all release and installer work, and
Windows signing. Keep `v0.1.2-rc.1` as an immutable failed prerelease rather than
rewriting published history.

A future Restart design requires an explicit, reviewable supervisor or project
launch contract. That redesign is not part of this rollback.

## Build steps

- [x] **Step 1 - Revert Restart without disturbing other shipped work** - Reverse
  the production and UI changes from merge commit `575b819`, keeping this fix
  spec while resolving the Blueprint file touched by the original merge.
  Preserve `/api/stop`, the existing Stop and Force stop controls, cargo-dist,
  installers, Windows signing, and the separate `v0.1.2-rc.1` version changes.
  *Done when:* PortDoc exposes no Restart action or `/api/restart` endpoint, no
  longer captures or spawns replacement launch data, and the remaining diff
  contains no unrelated rollback.

## Verify

- Run `cargo fmt --check`.
- Run `cargo test`.
- Run `cargo clippy -- -D warnings`.
- Run `npm run lint` in `web/`.
- Run `npm run build` in `web/`.
- Confirm the frontend contains Stop controls but no Restart controls.
- Confirm `/api/stop` and its force path remain unchanged.
- Confirm the pull request CI matrix passes on Ubuntu, macOS, and Windows.
- Do not push, publish, retag, or create a replacement release as part of this
  fix.

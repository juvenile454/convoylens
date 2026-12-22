# Releasing

For maintainers. A release has two parts: the desktop installers on GitHub and the command line tool on crates.io.

## Once per repository

In the repository settings, enable private vulnerability reporting (`SECURITY.md` and the issue chooser link to it), secret scanning with push protection, and a ruleset for `main` that requires the CI checks. Upload `docs/assets/social-preview.png` as the social preview.

## 1. Prepare

1. Set the version in `Cargo.toml` (`[workspace.package]` and both internal entries in `[workspace.dependencies]`), `apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json` and the fallback in `apps/desktop/src/App.tsx`. Refresh the lockfiles with `cargo check` and `npm install --package-lock-only`. `python3 scripts/version_parity.py` checks that all places agree. The internal dependencies use an exact version (`=X.Y.Z`).
2. Move the entries in `CHANGELOG.md` below a `## [X.Y.Z] - YYYY-MM-DD` heading and update the links at the end.
3. If dependencies changed, run `python3 scripts/third_party.py` and update the audit status in `SECURITY.md`.
4. Run `./scripts/verify.sh --ci` and merge to `main`. CI must be green on all jobs.

## 2. Desktop installers

1. Start the workflow **Release Desktop Binaries** by hand with *Also build Linux aarch64* enabled. This is a dry run: it builds and checks every installer and publishes nothing.
2. Push the tag: `git tag vX.Y.Z && git push origin vX.Y.Z`. The workflow refuses a tag that does not match the version or has no dated changelog entry, and creates a **draft** release with all installers and `SHA256SUMS.txt`.
3. Download at least one installer from the draft, check it against `SHA256SUMS.txt` and start the app. Then publish the draft.

## 3. crates.io

A published version can never be replaced, only yanked, so do this last:

```sh
cargo publish --workspace --exclude convoylens-desktop --locked --dry-run
cargo publish --workspace --exclude convoylens-desktop --locked
cargo install convoylens --locked && convoylens --version
```

Cargo publishes `convoylens-core`, `convoylens-adapters` and `convoylens` in this order and waits for each to become available.

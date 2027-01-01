# Release checklist

Service Monitor uses `vMAJOR.MINOR.PATCH` tags. [Cargo.toml](../Cargo.toml)
sets the executable version and the Android version name. The dashboard
displays the version reported by the server.

## Prepare the candidate

1. Set the package version and update the `service-monitor` entry in
   [Cargo.lock](../Cargo.lock). Check that the Android version code increases
   for an upgrade. Keep dependency changes separate from the version bump.
2. Review the [changelog](../CHANGELOG.md). Include setup, compatibility
   and rollback notes where applicable. Check the [quick start](../README.md#quick-start),
   [examples](../examples/) and [notices](../NOTICE). Use only fictional
   host data in screenshots.
3. Before tagging, put the approved changes under a dated
   `## [X.Y.Z] - YYYY-MM-DD` heading and leave an empty `## [Unreleased]`
   above it. Review the exact commit to be tagged. Keep publication and
   tagging separate from running the checks.

## Verify a clean checkout

Use the [contributor prerequisites](../CONTRIBUTING.md#run-the-checks) and
Chrome or Chromium. Run on Linux, recording the commit, tool versions,
results and any checks skipped. Keep reports outside the checkout.

```sh
unset CARGO_TARGET_DIR
git status --short
git rev-parse HEAD
make release-check
./target/release/svcmon -c examples/local.toml check --local root-space
git status --short
```

`make release-check` runs `make check` and the locked release build. It
validates the example configurations with temporary credentials and runs
the [browser suite](../web/browser.mjs) against the release executable.
It makes no GitHub changes. Check that `svcmon --version` matches the tag
and that the working tree stays clean. Interpret the disk result using the
[CLI exit codes](api.md#exit-codes).

- Follow [the two-process example](operations.md#try-two-processes-on-one-machine)
  and verify a recheck before and after an agent restart.
- With the [database test prerequisites](../CONTRIBUTING.md#postgresql-example),
  test the PostgreSQL helper against the executable built above by running
  `SVCMON_BIN="$PWD/target/release/svcmon" tests/postgres.sh`.
- For Android, run [lint, unit tests and device tests](../apps/android/README.md#build-and-test).
  Build the release APK and check its version. Only sign a distribution
  with the intended [release key](../apps/android/README.md#signed-release).

## Publish after approval

Create an annotated tag on the reviewed commit after maintainer approval.
Verify the tag resolves to the tested commit before pushing that tag.
Use the dated changelog entry for the GitHub release notes. Include the
supported platforms, prerequisites, installation instructions and known
limitations. Link the [upgrade and rollback procedure](operations.md#upgrade-and-roll-back).

For a source release, direct readers to the tagged source. List only artifacts
actually attached. For a binary release, verify checksums and startup on the
target platform and include licenses, dependency notices, example files and
installation instructions. Keep credentials, signing material, development
builds and local state out of the release.

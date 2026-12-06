# AGENTS.md

This repository contains the desktop companion of SAM: a Rust program for Windows and Linux. The architecture is in the SAM repository: [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md). Do not copy it into this repository. Link to it.

The issues of the program (for example a bug report) go into this repository. The architecture and the plans of the Remote Control Program stay in SAM: open their issues in the [SAM repository](https://github.com/simonknittel/sam/issues).

- Use Conventional Commits for commit messages.
- Write documentation and code comments in ASD-STE100 Simplified Technical English. Do not use abbreviations in names.
- Give each dependency an exact version in its `Cargo.toml` (for example `=1.2.3`). `Cargo.lock` is in the repository. Each version must be 7 days old or older, also each version that `Cargo.lock` gets for an indirect dependency. `scripts/check-dependency-age.py` lists the versions that are too new.
- After each change of `Cargo.lock`, run `scripts/update-third-party-licenses.sh`, and commit `THIRD-PARTY-LICENSES.html` ([CONTRIBUTING.md](./CONTRIBUTING.md#third-party-licenses)).
- GPUI and GPUI Kit change their API often, and your training data knows older versions. Before you use an API of GPUI or GPUI Kit, read the source of the pinned version in the Cargo cache (`~/.cargo/registry/src/*/gpui-kit-<version>/`, `gpui-component-<version>/`, `gpui-pre-<version>/`). Do not use an API from memory.
- `shared/` is a copy of the shared definitions and the shared test data of SAM. Do not change it by hand. Change the source in SAM, and then copy it with `scripts/sync-shared-definitions.sh`.
- Before a commit, run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings` (the only check of the Windows code in WSL2, see [CONTRIBUTING.md](./CONTRIBUTING.md#commands)) and `cargo test`.
- Clippy refuses `unwrap()` and `expect()` outside of tests, because a panic stops the program in the background. Return an error, or handle the case.
- The UI is German. Use the terms of the sharing popover of SAM.
- Never write tokens, raw log lines, handles of citizens or paths of the user (they contain the name of the user) into a log.
- WSL2 cannot build the Windows program: GPUI compiles its shaders with `fxc.exe` of the Windows SDK. Use `scripts/run-on-windows.sh`, or the Windows job of the continuous integration.
- The release builds of Windows and Linux must stay reproducible ([docs/reproducible-builds.md](./docs/reproducible-builds.md)). When you change `windows-toolchain.json`, also change the installation steps in that document. When you change `linux-toolchain.json`, also change the Debian version and the tool versions in that document. After a change of the build (for example a new build script or a new tool), start the workflow `Reproducibility`.
- Releases: see [docs/releasing.md](./docs/releasing.md). The release manifest is a contract with all published programs: add only fields to schema 1 ([docs/updates.md](./docs/updates.md)). Write the release notes and the issue forms in English. Only the UI is German.
- Use a separate Git worktree for each change.

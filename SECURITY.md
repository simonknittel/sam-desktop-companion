# Security policy

## Report a vulnerability

Report a security problem only through the [private vulnerability reporting](https://github.com/simonknittel/sam-desktop-companion/security/advisories/new) of GitHub. Do not report it in a public issue, a pull request or a comment.

Write into the report:

- The version of the program (the tab "Einstellungen" shows it) and the operating system.
- The steps that show the problem.
- What an attacker can do with the problem.

When you do not know whether a problem is in the program or in SAM, report it here.

## Scope

In scope:

- The program (`sam-desktop-companion.exe` and `sam-desktop-companion-x86_64.AppImage`) and its code in this repository.
- The update function: the check for a new release, the download and the replacement of the program file.
- The signature of the releases: the release manifest, its minisign signature and the public keys in the program.
- The release workflow and the other workflows of this repository.

Out of scope:

- SAM itself, also its relay service and its sign-in. The code of SAM is in the [SAM repository](https://github.com/simonknittel/sam).
- The Windows program has no code signing certificate.

## Supported versions

Only the newest release gets security fixes. The program offers the update itself (see [Updates](./README.md#updates)).

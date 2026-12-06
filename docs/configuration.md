# Configuration

## SAM address and settings

| Environment variable | Read at | Content |
| - | - | - |
| `SAM_DEFAULT_BASE_URL` | The build | The SAM address of the program. The build sets it. The value is not in the repository. |
| `SAM_BASE_URL` | The start | Replaces the SAM address, for example `http://localhost:3000` for the local stack. |

Without both variables, the program does not start. The address is an origin with `https` (for example `https://sam.example.com`), or with `http` for a loopback host.

Each SAM address has its own settings folder and its own entry in the credential store of the operating system, thus the local stack and production never share data. The settings folder is `sam-desktop-companion/<scheme>_<host>_<port>` in `%LOCALAPPDATA%` on Windows and in `~/.config` on Linux. It contains the settings, the files of the local access layer, the lock of the single copy, the icon of the notifications (Windows), the diagnostics log of the last 7 days and, after a click on "Lizenzen", the notices of the third-party licenses.

## Command line of the program

| Argument | Content |
| - | - |
| `--autostart` | The start with the operating system: after the onboarding and while the option "Beim Schließen im Infobereich weiterlaufen" is on, the program opens no window and stays in the tray. Else the window opens. A Linux desktop without a tray (a host of the StatusNotifierItem protocol) shows the window after 5 seconds. |
| `--updated` | The start of the new version after an update (see [Updates](./updates.md#installation)): the window tells the new version. |
| `--sam-base-url <address>` | Replaces `SAM_BASE_URL`. The entries of the autostart and of the URL scheme have it for an address that is not the address of the build, because the registry of Windows cannot set an environment variable. |
| `<URL>` | The URL of a link, as the last argument. The settings URL (the open URL of the shared definitions, `desktop_companion_open_url` in `catalog.json`, with the path `/settings`, also with a trailing slash) shows the window with the tab "Einstellungen". Each other URL acts like a start without a URL. The program ignores each argument after the URL, and writes no URL into the log. |

## Updates (debug builds)

Only debug builds read these variables. A release build always uses the release address and the release keys of [Updates](./updates.md).

| Environment variable | Content |
| - | - |
| `SAM_DESKTOP_COMPANION_UPDATE_BASE_URL` | The folder of the release files, with `http` or `https`, for example `http://127.0.0.1:8765/`. Without it, a debug build does not look for updates. |
| `SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY` | One more trusted key for the release manifest: the second line of a `.pub` file of minisign. |

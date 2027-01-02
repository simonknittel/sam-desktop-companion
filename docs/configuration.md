# Configuration

## SAM address and settings

| Environment variable | Read at | Content |
| - | - | - |
| `SAM_DEFAULT_BASE_URL`, `SAM_DEFAULT_AUTH_URL`, `SAM_DEFAULT_API_URL` | The build | The addresses of SAM, of its authentication service and of its API service. The build sets them. The values are not in the repository. |
| `SAM_BASE_URL`, `SAM_AUTH_URL`, `SAM_API_URL` | The start | Replace the addresses, for example with `http://localhost:3000`, `http://localhost:5240` and `http://localhost:5230` for the local stack. |

The program takes all three addresses from the same source: the [command line](#command-line-of-the-program), else the start, else the build. Without them, or with only one or two of a source, it does not start. Each address is an origin with `https` (for example `https://sam.example.com`), or with `http` for a loopback host.

Each SAM address has its own settings folder and its own entry of the sign-in in the credential store of the operating system, thus the local stack and production never share data. Only the passphrase of Game Telemetry is the same for all SAM addresses, because it is a setting of the game on this computer. The settings folder is `sam-desktop-companion/<scheme>_<host>_<port>` in `%LOCALAPPDATA%` on Windows and in `~/.config` on Linux. It contains the settings, the files of the local access layer, the action log, the lock of the single copy, the icon of the notifications (Windows), the diagnostics log of the last 7 days and, after a click on "Lizenzen", the notices of the third-party licenses.

## Network

- Windows checks the certificates, and downloads a root certificate that is not installed yet. When the download is off (the policy `DisableRootAutoUpdate`), the owner must install the root certificate.
- The connections to SAM, to the relay service and to GitHub use the manual proxy of the Windows settings ("Use a proxy server") with its exceptions. The environment variables `HTTPS_PROXY` and `NO_PROXY` replace it, also on Linux. The program reads the settings at its start. It does not support an automatic configuration script (PAC), and no proxy that needs the Windows sign-in. The browser of the sign-in has its own settings.
- The connection to the game never uses a proxy.

## Passphrase of Game Telemetry

The program keeps the passphrase of Game Telemetry (see [gRPC connector](./connectors.md#grpc-connector)) in the credential store of the operating system: the service `SAM Desktop Companion`, the user `Game Telemetry`. On Windows, the entry stays on this computer (`Local`). The program reads the entry at its start, and replaces it at each click on "Speichern". Without a credential store, or after a failed write, the passphrase stays only in memory until the program ends, and the part "Verbindung" shows a note. A sign-out does not remove the passphrase. The program never writes the passphrase into a file or a log.

## Action log

The runtime writes each action request of SAM with its result into `action_log.jsonl` in the settings folder (see [Game actions](./connectors.md#game-actions)), also a refused request. The file has one JSON object on each line:

```json
{"received_at":"2026-12-18T15:00:00.250Z","completed_at":"2026-12-18T15:00:00.410Z","citizen_id":"<citizen id>","request_id":"<request id>","action_name":"v_lights_on","hold_milliseconds":null,"result":"applied","reason":null}
```

| Field | Content |
| - | - |
| `received_at`, `completed_at` | The arrival of the request and the end of its check or call, in UTC with milliseconds |
| `citizen_id` | The citizen of the sign-in, thus the owner of the runtime |
| `request_id` | The id of the request of SAM. SAM has the same id in its action log. |
| `action_name` | The name of the game action, for example `v_self_destruct` |
| `hold_milliseconds` | The hold time of the request, or `null` |
| `result`, `reason` | The result that went to SAM (`applied`, `refused`, `expired` or `failed`) and its reason, or `null` for `applied` |

Before a write to a file of 1 MiB or more, the runtime renames the file to `action_log.1.jsonl` (in place of the previous one) and starts a new file. Thus the two files have the newest 1 to 2 MiB of the log. The program does not read the files.

## Command line of the program

| Argument | Content |
| - | - |
| `--autostart` | The start with the operating system: after the onboarding and while the option "Beim Schließen im Infobereich weiterlaufen" is on, the program opens no window and stays in the tray. Else the window opens. A Linux desktop without a tray (a host of the StatusNotifierItem protocol) shows the window after 5 seconds. |
| `--updated` | The start of the new version after an update (see [Updates](./updates.md#installation)): the window tells the new version. |
| `--sam-base-url <address>`, `--sam-auth-url <address>`, `--sam-api-url <address>` | Replace `SAM_BASE_URL`, `SAM_AUTH_URL` and `SAM_API_URL`. The entries of the autostart and of the URL scheme have them for addresses that are not the addresses of the build, because the registry of Windows cannot set an environment variable. |
| `<URL>` | The URL of a link, as the last argument. The program ignores the URL and each argument after it: the start is like a start without a URL. |

## Updates (debug builds)

Only debug builds read these variables. A release build always uses the release address and the release keys of [Updates](./updates.md).

| Environment variable | Content |
| - | - |
| `SAM_DESKTOP_COMPANION_UPDATE_BASE_URL` | The folder of the release files, with `http` or `https`, for example `http://127.0.0.1:8765/`. Without it, a debug build does not look for updates. |
| `SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY` | One more trusted key for the release manifest: the second line of a `.pub` file of minisign. |

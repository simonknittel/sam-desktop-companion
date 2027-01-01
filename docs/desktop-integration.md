# Desktop integration

## URL scheme and second start

Each website can open a link of the scheme, thus a URL only shows the window. It never starts, stops, changes or logs in anything.

- At each start, the program registers the scheme of the shared definitions (`desktop_companion_url_scheme`) for the user, without the rights of an administrator. One scheme has one program: the last start wins, also for a different SAM address.
  - Windows: the key `HKCU\Software\Classes\<scheme>` with `URL Protocol`, `DefaultIcon` and `shell\open\command` (the program file, `--sam-base-url` for an address that is not the address of the build, and `"%1"`).
  - Linux: the file `sam-desktop-companion.desktop` in `~/.local/share/applications` with `MimeType=x-scheme-handler/<scheme>` and `Icon=sam-desktop-companion`, and the default handler of `x-scheme-handler/<scheme>` in `~/.config/mimeapps.list`. The program writes its icon to `~/.local/share/icons/hicolor/256x256/apps/sam-desktop-companion.png`. A desktop on Wayland shows the name and the icon of this desktop file for the window. Without the icon file, the scheme works, and the desktop shows a generic icon.
- A second start for the same settings folder (with or without a URL) asks the running copy to show its window, and ends. When the running copy does not confirm, the second start shows a message. A second start with `--autostart` ends without a message.
- The endpoint of this hand-over is local, and only the user reaches it. Its name has a hash of the path of the settings folder. On Linux, it is a socket in the folder `sam-desktop-companion` of `$XDG_RUNTIME_DIR` (without that variable: the folder `handover` of the settings folder), with the folder mode 0700 and the socket mode 0600. On Windows, it is a named pipe that refuses remote clients. The running copy accepts only one fixed request (show the window) of a maximum of 64 bytes.

## Run in the background

- While the option "Beim Schließen im Infobereich weiterlaufen" in the tab "Einstellungen" is on (off by default) and the onboarding is done, closing the window keeps the program in the tray. Else, closing the window quits the program. The menu of the tray icon opens the window and quits the program. A click on the icon opens the window.
- Without a tray (on Linux: no session bus, or no host of the StatusNotifierItem protocol, for example GNOME without an extension), closing the window quits the program, and the tab "Einstellungen" does not show the option "Beim Schließen im Infobereich weiterlaufen".
- The first run in the background (the window closes, or a start with the operating system, each while the option is on and the onboarding is done) shows a notification of the operating system, only once: the settings keep its time. A failed notification writes a warning into the diagnostics log, and the next run in the background tries again. On Windows, a click opens the open URL of the URL scheme, thus the window.
- These notifications show only while the window is not active: closed, minimized or behind a different program. Thus the owner also sees them with the window behind the game. On Windows, a click opens the open URL of the URL scheme, thus the window.

  | Event | Number of notifications |
  | - | - |
  | The sign-in ends, for example after a sign-out in SAM | One for each ended sign-in |
  | A check finds a new version (see [Updates](./updates.md#offer)) | One for each version |
  | The relay service refuses the version of the program ("update necessary") | One for each start, until the update |
  | The connection ends because the user has no access | One for each ended connection. The program does not connect again by itself. |

  A lost connection shows no notification, because the program connects again. The tray icon and the window show the state.
- The notifications:
  - Windows: a toast. A program without a package needs an AppUserModelID, thus the program writes the key `HKCU\Software\Classes\AppUserModelId\SAM.DesktopCompanion` (with `.<folder name of the settings folder>` for an address that is not the address of the build) with `DisplayName` and `IconUri`. The icon is the file `notification-icon.png` in the settings folder.
  - Linux: `Notify` of `org.freedesktop.Notifications` on the session bus. A click does nothing.
- The option "Mit dem System starten" in the tab "Einstellungen" writes a value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows, and the file `sam-desktop-companion.desktop` in `~/.config/autostart` on Linux. A SAM address that is not the address of the build has its own entry. The program writes the entry again at each start while the option is on, because a portable program can move.

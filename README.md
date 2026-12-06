<img src="./crates/app/assets/icon.svg" alt="Logo of SAM" width="64" height="64">

# SAM Desktop Companion

A program for Windows and Linux that connects the Star Citizen game client with SAM. It reads the data of the game on your computer, and uploads only the data that you permit. SAM shows the data, for example in the Log Analyzer and in the aUEC Wallet.

## Features

- **Sign-in with SAM:** you sign in with your SAM account in your browser.
- **Game Logs:** the program reads the log files of Star Citizen and uploads the new entries of the types that you select.
- **Older Game Logs:** you can upload the entries of older log files for a date range.
- **Live data:** the program reads the live data of the gRPC interface of the game (for example the health, the ship and the aUEC balance), and uploads it only while you permit it.
- **Telemetry setup:** the program turns the gRPC interface of the game on or off in `USER.cfg`, and makes a backup copy of the file first.
- **All environments:** the program reads each environment of the Star Citizen folder (for example LIVE and PTU), and uploads the data of the environment that you play.
- **Run in the background:** the program can start with the operating system and stay in the tray when you close its window.
- **Notifications:** a notification of the operating system tells you when your sign-in ended.
- **Links from SAM:** a link in SAM opens the window of the program.

## Usage

The program is portable: it needs no installation.

1. Start `sam-desktop-companion.exe`. Windows shows a warning at the first start, because the program has no code signing certificate.
2. Do the steps of the onboarding: "Anmelden" and "Star-Citizen-Ordner wählen".
3. In the tab "Connectors", select the data that the program uploads:
   - Sub-tab "Game Logs": select the types under "Typen hochladen".
   - Sub-tab "Telemetry (gRPC)": click "Telemetrie aktivieren" for the environment that you play, turn on "Live-Daten hochladen", and start Star Citizen again.
4. Optional: in the tab "Einstellungen", turn on "Mit dem System starten" and "Beim Schließen im Infobereich weiterlaufen".

## Documentation

- [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#desktop-companion) (SAM repository): the architecture, the decisions and the protocol.
- [Architecture](./docs/architecture.md): the structure of the repository, the look and the assets.
- [Configuration](./docs/configuration.md): the SAM address, the settings folder and the command line.
- [Connectors](./docs/connectors.md): the runtime, the log file connector and the gRPC connector.
- [Desktop integration](./docs/desktop-integration.md): the URL scheme, the tray, the notifications and the start with the operating system.
- [Reproducible builds](./docs/reproducible-builds.md): the release build of the Windows program.
- [Contributing](./CONTRIBUTING.md): the setup of WSL2 and Windows, the commands and the continuous integration.

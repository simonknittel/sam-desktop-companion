# Connectors

## Runtime

- After the sign-in, the runtime always runs, until a sign-out or the quit of the program. The log file connector needs the Star Citizen folder. Without it, the runtime connects to SAM and runs the gRPC connector with the port 2942, and the frame blocks have no environment, no build and no game version. After the setup (the sign-in and the Star Citizen folder), the header of the section "Konto" in the tab "Einstellungen" and the tooltip of the tray icon show the state of the connection to SAM.

## Log file connector

- The runtime uploads automatically only the entries from the start of its reading (also after a different Star Citizen folder) and from the end of a switch, of the types that are on. The entries that wait for a reconnect stay only in memory, up to 50,000 entries, and go up after the reconnect. During a reconnect, the new entries wait for the `welcome` of the next connection. Thus an entry does not go up when the owner turns off its type during the reconnect. A connection that ends without a reconnect (for example after a refused token) removes them, and a quit or a crash loses them: nothing of the live upload is on the disk. Older entries go up only with the request under "Ältere Game Logs hochladen". The days of its date range are days in Europe/Berlin, like in the Log Analyzer of SAM. A log file that cannot be read does not stop the count: the diagnostics log gets the number of these files.

## gRPC connector

The sub-tab "Game Telemetry" of the tab "Connectors" shows the connector. It is the first sub-tab, and the window shows it first. It reads `TelemetryStream` of the gRPC interface of the game ("Game Telemetry") on `127.0.0.1` (see [The gRPC interface of the game client](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/grpc-interface.md)), and uploads the messages without a change as frames. SAM decodes the frames and derives the states (see [The gRPC connector](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#the-grpc-connector) and [Field mappings of the gRPC frames](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#field-mappings-of-the-grpc-frames) of the concept). The program has no definitions of the messages. The connector supports only Star Citizen 5.0 and later.

- The owner sets "Game Telemetry" to "Yes" in the settings of the game: Options → "Comms, FOIP, VR & Head Tracking", at the bottom of the list (see [Enable Game Telemetry](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/grpc-interface.md#enable-game-telemetry)). The program does not change `USER.cfg`.
- Each call to the game sends the passphrase of Game Telemetry in the metadata `authorization: Bearer <passphrase>`. The owner copies the passphrase in the settings of the game ("Game Telemetry Passphrase"), and gives it in the part "Verbindung" of the sub-tab. The program removes the spaces and the line breaks around the text. It accepts a maximum of 128 characters, and only visible ASCII characters and spaces. The program does not write the passphrase into a log. For the storage of the passphrase, see [Configuration](./configuration.md#passphrase-of-game-telemetry).
- Without a passphrase, the connector does not call the game. When the game refuses the passphrase (`UNAUTHENTICATED`), the connector stops. It does not try the same passphrase again until the owner saves a passphrase again, also the same passphrase. Each new passphrase starts a new try at once, but not earlier than 1 second after the refusal.
- For up to 1 second after a burst of wrong passphrases, the game refuses each call, also with the correct passphrase (`RESOURCE_EXHAUSTED`). Then the connector tries again after 1 second, like the official SDK.
- Before each try, the connector takes the environment folder of the Star Citizen folder whose `Game.log` changed last (only the time of the file, never its content). The port comes from `USER.cfg` of this folder (`grpc.client.server.port`, from 1024 to 65535 like in the game), else 2942. The program reads only this line of the file. A line `key=value` can have spaces around `=`, the letter case of a key has no effect, a line that starts with `;`, `--`, `//` or `#` is a comment, one of these markers after a space starts a comment at the end of a line, and the last line of a key wins. The frame blocks of the connection get the name of the folder as the environment (for example `LIVE`), and `RequestedP4ChangeNum` and `Version` of `build_manifest.id` of the folder as the build and the game version. The checks of `shared/definitions/log-file-header.json` apply to the three values, and a value that is not valid is null. Thus the owner can play LIVE and the PTU with the same port.
- The connector runs while the runtime runs. It reads only the framing of gRPC (5 bytes before each message), and is connected to the game from the first valid message. A stream without data for 5 seconds ends. The program does not detect the process of the game. Thus the connector tries 1 second after the start of the runtime, and then in a cycle with the reconnect backoff of the official SDK: the delay starts at 1 second and doubles with each try up to 30 seconds, with a random jitter of up to 20 % in each direction. The end of a connection starts the cycle again. A compressed message or a message above 1 MiB stops the connector until the next start of the program, and the sub-tab shows a note.
- The header of the part "Verbindung" shows one state:
  - "Verbunden": the connector is connected to the game.
  - "Passphrase fehlt": the program has no passphrase. While the program reads the passphrase from the credential store at the start, the header shows "Nicht verbunden".
  - "Passphrase falsch": the game refused the passphrase, for the stream or for an action. The part also shows a note.
  - "Passphrase fehlt im Spiel": the game has no passphrase yet (`UNAVAILABLE`). The part also shows a note. The connector tries again in its cycle.
  - "Nicht verbunden": else, for example while the game does not run or Game Telemetry is off.
- The part "Verbindung" has a short instruction for the settings of the game, a masked field for the passphrase and the button "Speichern" (also the key Enter). A valid passphrase empties the field. The part then shows "Passphrase gespeichert", or a note when the passphrase lasts only until the program ends. The part never shows the saved passphrase.
- The part "Daten hochladen" of the sub-tab has the switch "Live-Daten hochladen". It is off by default. Its value is in the file of the local access layer (`grpc_upload_turned_on_at`, the time when the owner turned it on). While the switch is off, or a switch of the organization stops the uploads, no frame leaves the computer. While it is on, all data of the interface goes up, also the fields whose meaning is not known.
- The runtime announces the connector only while it is connected to the game, without capabilities: the relay service takes them from the catalog, also the action capability `game_actions` (see [Announcement](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#announcement) of the concept). The local access layer of the announcement has the switch "Live-Daten hochladen" as the rule of the connector (`connector_rules`), and the switch "Aktionen aus SAM erlauben" as the rule of `game_actions` (`action_rules`). The channel sends a maximum of one `announce` each second with a burst of 4, below the rate of the relay service.
- The channel accepts a frame only while the upload is permitted. It sends the frames in two lanes (see [Data flow](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/data-flow.md)). The history lane always runs. The live lane runs only while SAM asks for it. The rules for both lanes:
  - The messages are binary (the format is in [`binaryUpMessages.ts`](https://github.com/simonknittel/sam/blob/main/pnpm-monorepo/packages/domain/src/remoteControlProgram/binaryUpMessages.ts) of SAM), and each message has its own compression of its frames (the format is in [`grpcFrameBlock.ts`](https://github.com/simonknittel/sam/blob/main/pnpm-monorepo/packages/domain/src/remoteControlProgram/grpcFrameBlock.ts) of SAM).
  - A frame that is byte-identical to the frame before it does not go up (for the main menu, see [Main menu and stop of the game](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/grpc-interface.md#main-menu-and-stop-of-the-game)). The history lane has some exceptions (see below).
  - A frame above `maximum_frame_bytes` of the catalog does not go up (see [Limits](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#limits) of the concept).
  - The times of a message count back from its upload (`sent_at`) with the monotonic clock of the computer. Thus a correction of the system time does not change them. On Linux, this clock does not count the sleep of the computer, on Windows it does.
  - The channel asks the local access layer again immediately before each message. It removes the waiting frames of both lanes when the owner turns off the switch, and when a switch of the organization stops the uploads.
- The history lane (`grpc_frame_block`) puts the frames into blocks:
  - A block goes up `history_block_milliseconds` (20 seconds) after its first frame, also when the game then repeats this frame. A block with `maximum_frames_per_block` or `maximum_block_bytes` goes up earlier. A different call of `TelemetryStream`, a frame above the limit, and a pause above the stale time of the states also end a block.
  - A repeated frame moves the end of the block (`observed_until`). While the game sends only the same frame, the channel sends a block without frames each `unchanged_interval_milliseconds` of the connector. Thus SAM can tell an unchanged game from a closed game. When the game changes earlier, the block without frames does not go up, and the time of the next block counts from the first repeat. Thus the time between two blocks stays below the stale time of the states.
  - The channel sends a maximum of one block in `minimum_upload_interval_milliseconds` (1 second) of the connector, without a burst. It sends the next block only after the `ack` of the block before it, because SAM needs the frames in their order.
  - Without a connection, or while SAM does not answer, the blocks wait in memory. Each of these blocks starts with the current frame, also when it is a repeat. Thus SAM can read it without the blocks before it.
  - The blocks of the last `buffer_milliseconds` (10 minutes) wait for the next connection. The oldest blocks go up first, one each second. The channel also removes them when it does not connect again (for example after a refused token). A crash of the program loses them.
  - When the game stops, the last block goes up at once. Until then, the announcement keeps the connector, because the relay service refuses the frames of a connector that is not in the announcement.
  - At a quit of the program, at a sign-out and before a different Star Citizen folder, the channel also sends the open block at once, and waits a maximum of 1 second for its `ack`. Then it removes the blocks that did not go up, for example after a long time without a connection.
  - Each call of `TelemetryStream` has its own `stream_id`, and the frames have numbers from 0. After the channel removed the blocks, the next frame also starts a new stream. A gap in the numbers tells SAM that frames are missing. Also a frame above `maximum_frame_bytes` leaves a gap.
  - A block that the relay service refused with a temporary error (`internal_error`, `token_not_valid` or `rate_limit_exceeded`) goes up again after the delay. After `capability_not_announced`, it waits for the `ack` of the next `announce`. After each refusal and each lost connection, the next frame goes up also when it is a repeat: SAM can have lost its values.
  - After `message_not_valid` or `entries_not_valid`, no frame goes up until the next connection, also not in the live lane: the relay service counts each refusal as an error, and too many errors close the connection, also for the log entries.
- The live lane (`grpc_live_frames`) gives the viewers the current values:
  - It is off at the start of each connection. The message `live_lane` of SAM turns it on with an interval, changes the interval, or turns it off.
  - At its start, the last received frame goes up at once, also when it did not change for some time. After the game stopped, there is no such frame.
  - A message has all changed frames since the message before it, because the game sends some values in only one frame. Above `maximum_frames_per_live_message` or `maximum_block_bytes`, it has the newest frames. Without a changed frame, no message goes up. The first changed frame after the interval goes up at once.
  - The relay service does not answer a live message, and the channel does not send it again. Nothing of the live lane waits for the next connection: the blocks of the history lane have the same frames.
  - On a slow connection, the frames wait in the lane, and the older ones go away. The channel sends a WebSocket ping after each live message, and the next live message only after the pong, or after 5 seconds without it. Thus usually only one live message is on its way, and the other messages do not wait behind old values. A live message also waits until the socket has the other messages.
- The diagnostics log gets the counts of the frames that do not go up, never a frame.

## Game actions

The owner and the citizens with a grant of the owner can trigger the actions of the game from SAM (protocol 6, see [Action lifecycle](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#action-lifecycle) of the concept). The runtime gets each request as an `action_request`, and calls `TriggerGameAction` of the game (see [TriggerGameAction](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/grpc-interface.md#triggergameaction)).

- The part "Aktionen" of the sub-tab "Game Telemetry" has the switch "Aktionen aus SAM erlauben". It is off by default. Its value is in the file of the local access layer (`game_actions_turned_on_at`, the time when the owner turned it on). A failed write of the file turns it off.
- In the game, the setting "Game Telemetry Actions" must also be "Yes".
- The list of the actions belongs to SAM (`game_actions` of its catalog, also `v_self_destruct`). The runtime does not check the name of an action against a list: it sends each name of 1 to 128 characters to the game, and the game refuses a name that it does not know (`unknown_action`). Thus a new action of the game needs no new version of the program.
- The runtime applies one action after the other, with a maximum of 16 waiting requests.
- The runtime checks each request in this sequence. The first check that fails gives the result:

  | Check | Result | Reason |
  | - | - | - |
  | The time to live ended since the arrival of the request. The runtime measures only the time on this computer. | `expired` | `time_to_live_ended` |
  | The switch "Aktionen aus SAM erlauben" is off. | `refused` | `actions_off` |
  | The program has no passphrase. | `failed` | `passphrase_missing` |
  | The game refused the passphrase. | `failed` | `passphrase_wrong` |
  | The connector is not connected to the game. | `failed` | `game_not_connected` |
  | 16 requests wait already. | `refused` | `too_many_requests` |

- The runtime does the checks again immediately before the call, because the switch, the passphrase or the connection can change while a request waits. The call sends the name and the hold time. The game must answer in 5 seconds and the hold time. The answer gives the result:

  | Answer of the game | Result | Reason |
  | - | - | - |
  | Status 1 | `applied` | None |
  | Status 2 to 7 | `failed` | `unknown_action`, `action_map_inactive`, `rate_limited`, `failed`, `hold_not_allowed`, `filtered` |
  | A different status | `failed` | `status_<status>` |
  | `UNAUTHENTICATED` | `failed` | `passphrase_wrong`. The connector then shows "Passphrase falsch", and the next requests fail without a call until the owner saves a passphrase. |
  | A different gRPC status | `failed` | `grpc_status_<status>` |
  | No connection | `failed` | `game_not_connected` |
  | No answer in time | `failed` | `game_not_answered` |
  | An answer that is not valid | `failed` | `response_not_valid` |

- The runtime does not send a hold time to the game when the request has none. It sends the hold time also for an action that is not holdable: the game then answers status 6 (`hold_not_allowed`).
- The channel sends each `action_result` after an acknowledged `announce`, a maximum of 4 results at the same time. It keeps a result without an `ack` for 2 minutes, a maximum of 100 results, and sends it again after a reconnect. For a request with the same `request_id`, the runtime sends the result again for 2 minutes, without a second call to the game.
- The runtime writes each request with its result into the local action log (see [Configuration](./configuration.md#action-log)). A failed write shows a note above the tabs. The diagnostics log gets the name of each action and its result, never the passphrase.

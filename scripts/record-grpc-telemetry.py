"""Records the raw messages of TelemetryStream of the gRPC interface of the
game client, without a decode. It is a research tool for the field map in
docs/architecture/remote-control-program/grpc-interface.md of SAM, for example
for a new build of the game. The program does not use it.

Usage: record-grpc-telemetry.py <output.jsonl> <seconds> <environment> <scenario text> [address]

- <environment>: the environment folder of the game, for example LIVE or PTU
- It needs grpcio 1.71.0 and Game Telemetry on in the settings of the game
  (see docs/architecture/remote-control-program/grpc-interface.md of SAM).
- Star Citizen 5.0 refuses each call without the passphrase of Game Telemetry.
  Give it in the environment variable SAM_GAME_TELEMETRY_PASSPHRASE. The
  script sends it only to the game, and does not write it into a file or to
  the output.
- The first line is a header. Each line after the header:
  {"offset_ms": <int>, "message": <base64>}. The last line tells how the
  stream ended. A file <output.jsonl>.stop stops the recording.
- The messages contain the wallet balance and the entity ids of the game.
"""

import base64
import datetime
import json
import os
import re
import sys
import time

import grpc

METHOD = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream"
PASSPHRASE_VARIABLE = "SAM_GAME_TELEMETRY_PASSPHRASE"


def identity(value):
    return value


def call_metadata():
    """The metadata of the call: the passphrase, if the environment has one"""
    passphrase = os.environ.get(PASSPHRASE_VARIABLE, "").strip()
    if not passphrase:
        return None
    return (("authorization", f"Bearer {passphrase}"),)


def main():
    if len(sys.argv) not in (5, 6):
        sys.exit("Usage: record-grpc-telemetry.py <output.jsonl> <seconds> <environment> <scenario text> [address]")
    output, seconds, environment, scenario = sys.argv[1], float(sys.argv[2]), sys.argv[3], sys.argv[4]
    address = sys.argv[5] if len(sys.argv) > 5 else "127.0.0.1:2942"
    # The rule of game_environment in shared/definitions/log-file-header.json
    if not re.fullmatch(r"[A-Z][A-Z0-9._-]{0,31}", environment):
        sys.exit(f"'{environment}' is not the name of an environment folder, for example LIVE.")
    channel = grpc.insecure_channel(address)
    call = channel.unary_stream(METHOD, request_serializer=identity, response_deserializer=identity)
    start = time.monotonic()
    count = 0
    with open(output, "w", encoding="utf-8") as file:
        file.write(json.dumps({
            "recorded_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
            "environment": environment,
            "scenario": scenario,
            "method": METHOD,
        }) + "\n")
        stream = call(b"", timeout=seconds, metadata=call_metadata())
        end = {"end": "timeout"}
        try:
            for message in stream:
                offset = round((time.monotonic() - start) * 1000)
                file.write(json.dumps({"offset_ms": offset, "message": base64.b64encode(message).decode()}) + "\n")
                count += 1
                file.flush()
                if os.path.exists(output + ".stop"):
                    end = {"end": "stopped"}
                    stream.cancel()
                    break
        except grpc.RpcError as error:
            if error.code() not in (grpc.StatusCode.DEADLINE_EXCEEDED, grpc.StatusCode.CANCELLED):
                offset = round((time.monotonic() - start) * 1000)
                end = {"end": "error", "offset_ms": offset, "code": error.code().name, "details": error.details()}
        file.write(json.dumps(end) + "\n")
    print(f"{count} messages in {time.monotonic() - start:.1f} s, end: {end}")


if __name__ == "__main__":
    main()

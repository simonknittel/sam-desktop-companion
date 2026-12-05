"""Records the raw messages of TelemetryStream of the gRPC interface of the
game client, without a decode. It is the recorder of the research of LIVE
4.10.3 (the field map in docs/remote-control-program/grpc-interface.md of
SAM), for the research of a different build, for example the PTU.

Usage: record-grpc-telemetry.py <output.jsonl> <seconds> <scenario text> [address]

- It needs grpcio (the research used 1.71.0) and the gRPC interface of the
  game (USER.cfg, see docs/remote-control-program/grpc-interface.md of SAM).
- The first line is a header. Each line after the header:
  {"offset_ms": <int>, "message": <base64>}. The last line tells how the
  stream ended. A file <output.jsonl>.stop stops the recording.
- The messages contain the wallet balance and the entity ids of the game.
"""

import base64
import datetime
import json
import os
import sys
import time

import grpc

METHOD = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream"


def identity(value):
    return value


def main():
    output, seconds, scenario = sys.argv[1], float(sys.argv[2]), sys.argv[3]
    address = sys.argv[4] if len(sys.argv) > 4 else "127.0.0.1:2942"
    channel = grpc.insecure_channel(address)
    call = channel.unary_stream(METHOD, request_serializer=identity, response_deserializer=identity)
    start = time.monotonic()
    count = 0
    with open(output, "w", encoding="utf-8") as file:
        file.write(json.dumps({
            "recorded_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
            "environment": "LIVE",
            "scenario": scenario,
            "method": METHOD,
        }) + "\n")
        stream = call(b"", timeout=seconds)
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

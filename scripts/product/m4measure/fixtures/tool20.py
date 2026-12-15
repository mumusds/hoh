"""Tool20MiB (TEST-012-01) input for the recorded 0.174.0 App Server fake.

Only the command completion is synthetic. This generates frames, not a measurement.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import string


RECORDING = (Path(__file__).resolve().parents[4]
             / "tests/fixtures/protocol/codex/0.174.0/app-server-read-file-success/stdout.jsonl")
PREFIX = b'{"method":"item/completed","params":{"item":{"type":"commandExecution",'
# hoh-agents/src/public_stream.rs, SECRET_KEYWORDS (ASCII case-insensitive).
KEYWORDS = ("authorization:", "bearer ", "api_key", "api-key", "apikey", "password",
            "access_token", "secret", "private_key", "token=")
LINES = 327_680
SIZE = 20 << 20


def _require(valid, reason):
    if not valid:
        raise ValueError(reason)


def _unique(pairs):
    obj = dict(pairs)
    _require(len(obj) == len(pairs), "duplicate decoded key")
    return obj


def _small_strings(value):
    if isinstance(value, str):
        _require(len(value.encode()) <= 4096, "another string exceeds 4 KiB")
    elif isinstance(value, dict):
        for name, child in value.items():
            _small_strings(name)
            _small_strings(child)
    elif isinstance(value, list):
        for child in value:
            _small_strings(child)


def _body(marker):
    alphabet = string.ascii_lowercase * 3
    yield marker + alphabet[:39] + "\n"
    for i in range(1, LINES - 1):
        start = i % 26
        yield f"{i:010d} " + alphabet[start:start + 52] + "\n"
    start = (LINES - 1) % 26
    yield f"{LINES - 1:010d} " + alphabet[start:start + 29] + marker


def _verify(lines, marker):
    """Check the serialized frames, including the driver and reducer prerequisites."""
    _require(re.fullmatch(r"HOH-T20-[0-9a-f]{16}", marker), "marker format")
    line = lines[26]
    _require(line.startswith(PREFIX), "wrong CR-041 prefix")
    _require(line.endswith(b"\n") and len(line) - 1 <= 256 << 20, "frame size or termination")
    frames = [json.loads(raw, object_pairs_hook=_unique) for raw in lines]
    start, done = frames[25]["params"], frames[26]["params"]
    _require(frames[25]["method"] == "item/started" and start["item"]["type"] == "commandExecution",
             "missing command start")
    item_id = done["item"]["id"]
    _require(0 < len(item_id.encode()) <= 256 and start["item"]["id"] == item_id, "command id")
    for field, request in (("thread", 1), ("turn", 2)):
        replies = [f for f in frames if f.get("id") == request]
        _require(len(replies) == 1 and "error" not in replies[0] and "method" not in replies[0],
                 "missing unique success response")
        expected = replies[0]["result"][field]["id"]
        _require(isinstance(expected, str) and expected and
                 start[field + "Id"] == expected == done[field + "Id"], "wrong routing")
    text = done["item"].pop("aggregatedOutput")
    _small_strings(frames)
    _require([f.get("method") for f in frames].count("turn/completed") == 1
             and frames[-1]["method"] == "turn/completed" and b'"aggregatedOutput"' not in lines[-1]
             and marker.encode() not in lines[-1], "turn/completed repeated command output")

    body = text.encode("ascii")
    _require(len(body) == SIZE and text.count("\n") == LINES - 1, "decoded body length or line count")
    _require(len(json.dumps(text)) - 2 == 21_299_199, "escaped body length")
    _require(text.startswith(marker) and text.endswith(marker) and text.count(marker) == 2,
             "markers must occur exactly at 0 and 20971496")
    lower = text.lower()
    _require(not any(word in lower for word in KEYWORDS), "redaction keyword in filler")
    _require(body[63::64] == b"\n" * (LINES - 1) + marker[-1:].encode(), "line boundary or final LF")
    return dict(marker=marker, body_sha256=hashlib.sha256(body).hexdigest(),
                body_bytes=len(body), lines=LINES)


def produce(out: Path, seed: str) -> dict:
    """Write JSONL to out and return the marker and decoded body facts."""
    _require(re.fullmatch(r"[0-9a-fA-F]+", seed), "seed must be hexadecimal")
    marker = "HOH-T20-" + hashlib.sha256(seed.lower().encode("ascii")).hexdigest()[:16]
    lines = RECORDING.read_bytes().splitlines(keepends=True)
    completion = json.loads(lines[26], object_pairs_hook=_unique)
    completion["params"]["item"]["aggregatedOutput"] = "".join(_body(marker))
    # Insertion order is part of the reader's CR-041 recognition rule.
    lines[26] = json.dumps(completion, separators=(",", ":")).encode() + b"\n"
    summary = _verify(lines, marker)
    with Path(out).open("wb") as stream:
        stream.writelines(lines)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--seed", required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(produce(args.out, args.seed)))
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()

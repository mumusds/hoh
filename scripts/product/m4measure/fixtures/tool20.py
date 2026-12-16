"""20 or 100 MiB Tool (TEST-012-01, TEST-064-02) input for the recorded 0.174.0 App Server fake.

Only the command completion is synthetic. This generates frames, not a measurement.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import string
import time


RECORDING = (Path(__file__).resolve().parents[4]
             / "tests/fixtures/protocol/codex/0.174.0/app-server-read-file-success/stdout.jsonl")
PREFIX = b'{"method":"item/completed","params":{"item":{"type":"commandExecution",'
# hoh-agents/src/public_stream.rs, SECRET_KEYWORDS (ASCII case-insensitive).
KEYWORDS = ("authorization:", "bearer ", "api_key", "api-key", "apikey", "password",
            "access_token", "secret", "private_key", "token=")
SIZE = 20 << 20
SIZES = (SIZE, 100 << 20)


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


def _markers(nonce, size):
    if size == SIZE:
        x = "HOH-T20-" + nonce
        return [(0, x), (size - len(x), x)]
    last = "M4T10-LAST-" + nonce
    return [(0, "M4T10-FIRST-" + nonce), (size // 2, "M4T10-MIDDLE-" + nonce),
            (size - len(last), last)]


def _body(size, markers):
    """64-byte rows, overwriting only the marked bytes of the fixed-width vector."""
    alphabet = string.ascii_lowercase * 3
    count = size // 64
    first, last = markers[0][1], markers[-1][1]
    yield first + alphabet[len(first) - 24:39] + "\n"
    middle = markers[1] if len(markers) == 3 else None
    for i in range(1, count - 1):
        start = i % 26
        line = f"{i:010d} " + alphabet[start:start + 52] + "\n"
        if middle and i == middle[0] // 64:
            pos, marker = middle[0] % 64, middle[1]
            line = line[:pos] + marker + line[pos + len(marker):]
        yield line
    start = (count - 1) % 26
    yield f"{count - 1:010d} " + alphabet[start:start + 53 - len(last)] + last


def _verify(lines, marker, size=SIZE):
    """Check the serialized frames, including the driver and reducer prerequisites."""
    prefix = "HOH-T20-" if size == SIZE else "M4T10-FIRST-"
    _require(re.fullmatch(prefix + r"[0-9a-f]{16}", marker), "marker format")
    markers = _markers(marker[-16:], size)
    for i, raw in enumerate(lines):
        if i != 26:
            _require(raw.endswith(b"\n") and len(raw) - 1 <= 1 << 20, "ordinary frame size or termination")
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
             and all(x.encode() not in lines[-1] for _, x in markers),
             "turn/completed repeated command output")

    body = text.encode("ascii")
    count = size // 64
    _require(len(body) == size and text.count("\n") == count - 1, "decoded body length or line count")
    _require(len(json.dumps(text)) - 2 == size + count - 1, "escaped body length")
    for pos, marker in markers:
        _require(text.startswith(marker, pos) and text.count(marker) == (2 if size == SIZE else 1),
                 "marker position or multiplicity")
    lower = text.lower()
    _require(not any(word in lower for word in KEYWORDS), "redaction keyword in filler")
    _require(body[63::64] == b"\n" * (count - 1) + markers[-1][1][-1:].encode(), "line boundary or final LF")
    return dict(marker=markers[0][1], body_sha256=hashlib.sha256(body).hexdigest(),
                body_bytes=len(body), lines=count)


def produce(out: Path, seed: str, *, size: int = SIZE) -> dict:
    """The legacy 20 MiB wire and summary keys stay valid with or without --bytes."""
    _require(type(size) is int and size in SIZES, "expected 20 or 100 MiB")
    _require(re.fullmatch(r"[0-9a-fA-F]+", seed), "seed must be hexadecimal")
    nonce = hashlib.sha256(seed.lower().encode("ascii")).hexdigest()[:16]
    markers = _markers(nonce, size)
    lines = RECORDING.read_bytes().splitlines(keepends=True)
    completion = json.loads(lines[26], object_pairs_hook=_unique)
    completion["params"]["item"]["aggregatedOutput"] = "".join(_body(size, markers))
    # Insertion order is part of the reader's CR-041 recognition rule.
    lines[26] = json.dumps(completion, separators=(",", ":")).encode() + b"\n"
    del completion
    summary = _verify(lines, markers[0][1], size)
    with Path(out).open("wb") as stream:
        stream.writelines(lines)
    if size == SIZE:
        return summary
    with Path(out).open("rb") as stream:
        frame_sha = hashlib.file_digest(stream, "sha256").hexdigest()
    names = ("first", "middle", "last")
    summary.update(kind="tool", bytes=size, sha256=summary["body_sha256"], frame_sha256=frame_sha,
                   markers=[dict(name=name, text=x, byte_offset=pos)
                            for name, (pos, x) in zip(names, markers, strict=True)])
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--seed", required=True)
    parser.add_argument("--bytes", type=int, choices=SIZES, default=SIZE)
    args = parser.parse_args()
    try:
        started = time.monotonic_ns()
        summary = produce(args.out, args.seed, size=args.bytes)
        if args.bytes != SIZE:
            summary["elapsed_s"] = (time.monotonic_ns() - started) / 1e9
        print(json.dumps(summary))
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()

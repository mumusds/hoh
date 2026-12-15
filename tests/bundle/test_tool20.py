"""P1 (TEST-012-01 fixture, synthetic on recorded frames). No TUI measurement."""
import hashlib
import importlib.util
import json
from pathlib import Path
import string
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PRODUCER = ROOT / "scripts/product/m4measure/fixtures/tool20.py"
RECORDING = ROOT / "tests/fixtures/protocol/codex/0.174.0/app-server-read-file-success/stdout.jsonl"
PREFIX = b'{"method":"item/completed","params":{"item":{"type":"commandExecution",'
KEYWORDS = (b"authorization:", b"bearer ", b"api_key", b"api-key", b"apikey", b"password",
            b"access_token", b"secret", b"private_key", b"token=")


def unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate decoded key")
    return obj


def string_sizes(value):
    if isinstance(value, str):
        yield len(value.encode())
    elif isinstance(value, list):
        for item in value:
            yield from string_sizes(item)
    elif isinstance(value, dict):
        for key, item in value.items():
            yield from string_sizes(key)
            yield from string_sizes(item)


class Tool20(unittest.TestCase):
    def test_012_01_tool20mib_producer_frame_is_cr041_reducible(self):
        # Red on the pre-E tree. Read the file the CLI actually writes, independently of its self-check.
        self.assertTrue(PRODUCER.is_file(), "Tool20MiB producer is missing")
        with tempfile.NamedTemporaryFile(prefix="tool20-", suffix=".jsonl") as out:
            result = subprocess.run([sys.executable, str(PRODUCER), "--out", out.name,
                                     "--seed", "1234abcd"], capture_output=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stderr.decode()[:500])
            summary = json.loads(result.stdout)
            lines = out.readlines()
        original = RECORDING.read_bytes().splitlines(keepends=True)
        self.assertEqual(lines[:26], original[:26])
        self.assertEqual(lines[27:], original[27:])
        self.assertTrue(lines[26].startswith(PREFIX), "CR-041 commandExecution prefix")
        self.assertTrue(lines[26].endswith(b"\n"))
        self.assertLessEqual(len(lines[26]) - 1, 256 << 20)
        frames = [json.loads(line, object_pairs_hook=unique) for line in lines]
        start, done = (frames[i]["params"] for i in (25, 26))
        body = done["item"].pop("aggregatedOutput").encode()
        old = json.loads(original[26])
        old["params"]["item"].pop("aggregatedOutput")
        self.assertTrue(frames[26] == old, "only aggregatedOutput may change")
        self.assertLessEqual(max(string_sizes(frames)), 4096)
        self.assertEqual(start["item"]["id"], done["item"]["id"])
        for field, request_id in (("thread", 1), ("turn", 2)):
            ids = [f["result"][field]["id"] for f in frames if f.get("id") == request_id]
            self.assertEqual(ids, [start[field + "Id"]])
            self.assertEqual(ids, [done[field + "Id"]])
        self.assertEqual(frames[-1]["method"], "turn/completed")
        self.assertNotIn(b'"aggregatedOutput"', lines[-1])
        self.assertEqual(len(body), 20_971_520)
        marker = body[:24]
        self.assertRegex(marker, rb"^HOH-T20-[0-9a-f]{16}$")
        self.assertEqual(body.find(marker, 1), 20_971_496)
        self.assertEqual(body.count(marker), 2)
        self.assertNotIn(marker, lines[-1])
        self.assertEqual(summary, dict(marker=marker.decode(), body_sha256=hashlib.sha256(body).hexdigest(),
                                       body_bytes=len(body), lines=327_680))
        lower = body.lower()
        for word in KEYWORDS:
            self.assertTrue(word not in lower, "redaction keyword in decoded output")
        alphabet = string.ascii_lowercase.encode() * 3
        self.assertEqual(body[:64], marker + alphabet[:39] + b"\n")
        for i in range(1, 327_680):
            pos = i * 64
            fill = alphabet[i % 26:]
            suffix = fill[:52] + b"\n" if pos < 20_971_456 else fill[:29] + marker
            self.assertEqual(body[pos:pos + 64], b"%010d " % i + suffix, i)


    def test_importable_producer_binds_the_seed_and_rejects_bad_input(self):
        spec = importlib.util.spec_from_file_location("tool20", PRODUCER)
        producer = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(producer)
        with tempfile.NamedTemporaryFile(prefix="tool20-", suffix=".jsonl") as out:
            path = Path(out.name)
            with self.assertRaisesRegex(ValueError, "hexadecimal"):
                producer.produce(path, "not-hex")
            first = producer.produce(path, "a0")
            self.assertEqual(first, producer.produce(path, "A0"))
            other = producer.produce(path, "b1")
            self.assertNotEqual(first["marker"], other["marker"])
            self.assertNotEqual(first["body_sha256"], other["body_sha256"])
            lines = path.read_bytes().splitlines(keepends=True)
        # Escaped and literal spellings of the same key must not produce a grant.
        lines[25] = lines[25].replace(b'"turnId":', br'"turn\u0049d":1,"turnId":')
        with self.assertRaisesRegex(ValueError, "duplicate decoded key"):
            producer._verify(lines, other["marker"])


if __name__ == "__main__":
    unittest.main(verbosity=2)

"""FLAKE-127: a scope directory nobody may list is an incomplete look, not the end of the guardian.

The cgroup root here is a fake directory. Nothing in this module chmods a real scope.
"""
from __future__ import annotations

import errno
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "product" / "m4measure"))

import admission  # noqa: E402
import guardian  # noqa: E402
import lifecycle  # noqa: E402
import scopes  # noqa: E402


class UnlistableScope(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-flake127-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "cg"
        self.root.mkdir()
        self.patch = patch.object(lifecycle, "CGROUP_ROOT", self.root)
        self.patch.start()
        self.addCleanup(self.patch.stop)

    def test_flake127_an_unlistable_scope_is_incomplete_and_the_guardian_lives(self) -> None:
        # 0o111: the owner can traverse the directory and cannot list it. members() used to let
        # PermissionError out of the top open, and serve() then ended.
        parent = self.root / "user@1.service" / "app.slice"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        scope = parent / "x.scope"
        scope.mkdir()
        (scope / "cgroup.procs").write_text("")
        path = "/user@1.service/app.slice/x.scope"
        watch.rescan()
        ident = lifecycle.cgroup_id(path)
        self.assertIsNotNone(ident)
        assert ident is not None
        self.assertIn((path, ident), watch.pending)
        scope.chmod(0o111)
        self.addCleanup(scope.chmod, 0o755)
        seen = scopes.look(path, os.getpid())
        self.assertEqual(seen["state"], "incomplete", seen)
        self.assertIn("unreadable", seen)
        watch.pending[(path, ident)] = time.monotonic() - scopes.YOUNG_S - 1
        state = Path(self.tmp.name) / "state"
        state.mkdir()
        guard = guardian.Guardian(state, state / "sock")
        guard.hello = {
            "declared_cgroups": [],
            "runner": {"pid": os.getpid(), "start": "1"},
            "exec_id": "flake127",
            "cpus": [0],
            "deadlines": {
                "work_mono": time.monotonic() + 3600,
                "cleanup_mono": time.monotonic() + 3600,
                "proof_s": 1,
            },
        }
        guard.manifest = lifecycle.Manifest({})
        guard.watch = watch
        guard.next_sample = time.monotonic() + 3600

        def stop(_reason: str) -> None:
            guard.over = True
            guard.proof = {"ok": True}

        guard.start_cleanup = stop  # type: ignore[method-assign]
        # serve() installs its SIGTERM handler on the thread it runs in. This test stops it by guard.term.
        sig = patch("guardian.signal.signal", lambda *_a, **_k: None)
        sig.start()
        self.addCleanup(sig.stop)
        box: dict[str, object] = {}

        def serve() -> None:
            try:
                box["code"] = guard.serve()
            except BaseException as exc:  # noqa: BLE001 -- the failure under test is this escape
                box["exc"] = exc

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline and "exc" not in box:
            if guard.events.is_file() and '"incomplete"' in guard.events.read_text(errors="replace"):
                break
            time.sleep(0.05)
        self.assertNotIn("exc", box, box.get("exc"))
        text = guard.events.read_text(errors="replace") if guard.events.is_file() else ""
        self.assertIn('"state": "incomplete"', text, text)
        self.assertTrue(thread.is_alive(), "the guardian ended while the scope was unlistable")
        guard.term = True
        thread.join(5)
        self.assertFalse(thread.is_alive(), "serve did not return after the stop")
        self.assertNotIn("exc", box)
        self.assertEqual(box.get("code"), 0, box)

    def test_flake127_a_missing_scope_is_still_gone(self) -> None:
        self.assertIsNone(scopes.members("/user@1.service/app.slice/missing.scope", (0, 0)))
        self.assertEqual(scopes.look("/user@1.service/app.slice/missing.scope", os.getpid())["state"], "gone")

    def test_flake127_an_unlistable_slice_does_not_end_the_watch(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        blocked = parent / "hid.slice"
        blocked.mkdir()
        blocked.chmod(0o111)
        self.addCleanup(blocked.chmod, 0o755)
        watch.rescan()
        self.assertIn("/user@1.service/hid.slice", watch.watched)
        self.assertNotIn("/user@1.service/hid.slice", {path for path, _ident in watch.pending})
        self.assertTrue(watch.faults, "a later unlistable slice was not recorded")

    def test_r350_a_fault_after_the_start_is_written_to_the_journal(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        blocked = parent / "hid.slice"
        blocked.mkdir()
        blocked.chmod(0o111)
        self.addCleanup(blocked.chmod, 0o755)
        state = Path(self.tmp.name) / "state"
        state.mkdir()
        guard = guardian.Guardian(state, state / "sock")
        guard.watch = watch
        guard.manifest = lifecycle.Manifest({})
        guard.first_sights(rescan=True)
        journal = state / "guardian.jsonl"
        text = journal.read_text(encoding="utf-8") if journal.is_file() else ""
        self.assertIn("hid.slice", text, text)
        self.assertIn("watch_fault", text, text)

    def _guard(self, name: str, watch: scopes.Watch) -> tuple[guardian.Guardian, Path]:
        state = Path(self.tmp.name) / name
        state.mkdir()
        guard = guardian.Guardian(state, state / "sock")
        guard.watch = watch
        guard.manifest = lifecycle.Manifest({})
        return guard, state

    def test_r451_a_unit_unlistable_after_the_trigger_is_in_the_journal(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        blocked = parent / "hid.slice"
        blocked.mkdir()
        blocked.chmod(0o111)
        self.addCleanup(blocked.chmod, 0o755)
        guard, state = self._guard("r451", watch)
        guard.listed_after_trigger()
        journal = state / "guardian.jsonl"
        text = journal.read_text(encoding="utf-8") if journal.is_file() else ""
        self.assertIn("watch_fault", text, text)
        self.assertIn("/user@1.service/hid.slice", text, text)

    def test_r452_colon_names_are_two_paths_once_each(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        names = ("dbus-:1.2-org.a@0.service", "dbus-:1.2-org.b@0.service")
        for name in names:
            (parent / name).mkdir()
        real = lifecycle.cgroup_id

        def cid(path: str, *args: object, **kwargs: object) -> object:
            if "dbus-:1.2-" in path:
                raise PermissionError(13, "Permission denied", path)
            return real(path, *args, **kwargs)

        guard, state = self._guard("r452", watch)
        with patch.object(lifecycle, "cgroup_id", cid):
            guard.first_sights(rescan=True)
            guard.first_sights(rescan=True)
        journal = state / "guardian.jsonl"
        text = journal.read_text(encoding="utf-8") if journal.is_file() else ""
        rows = [json.loads(line) for line in text.splitlines() if line.strip()]
        paths = [row.get("path") for row in rows if row.get("event") == "watch_fault"]
        expect = [f"/user@1.service/{name}" for name in names]
        self.assertEqual(sorted(paths), sorted(expect), text)

    def test_r451_an_unwritable_journal_ends_nothing(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        blocked = parent / "hid.slice"
        blocked.mkdir()
        blocked.chmod(0o111)
        self.addCleanup(blocked.chmod, 0o755)
        guard, state = self._guard("r451journal", watch)
        journal = state / "guardian.jsonl"
        if journal.exists():
            journal.unlink()
        journal.mkdir()
        guard.first_sights(rescan=True)
        guard.listed_after_trigger()
        self.assertIs(guard.watch, watch)


class LookCloses(unittest.TestCase):
    """R-252, R-254: an OSError that is not a removed cgroup stays inside the look, and a watch that cannot list a
    slice at the start raises instead of beginning from an empty baseline."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hoh-r252-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "cg"
        self.root.mkdir()
        self.patch = patch.object(lifecycle, "CGROUP_ROOT", self.root)
        self.patch.start()
        self.addCleanup(self.patch.stop)
        self.scope_path = "/user@1.service/app.slice/x.scope"
        self.scope = self.root / "user@1.service" / "app.slice" / "x.scope"
        self.scope.mkdir(parents=True)
        (self.scope / "cgroup.procs").write_text("")
        (self.scope / "sub").mkdir()
        (self.scope / "sub" / "cgroup.procs").write_text("")

    def test_r252_scope_modes_and_emfile_do_not_escape_look(self) -> None:
        me = os.getpid()
        for mode in (0o444, 0o600, 0o666, 0o111, 0o000):
            self.scope.chmod(mode)
            self.addCleanup(self.scope.chmod, 0o755)
            with self.subTest(mode=oct(mode)):
                seen = scopes.look(self.scope_path, me)
                self.assertEqual(seen["state"], "incomplete", seen)
                self.assertIn("unreadable", seen)
            self.scope.chmod(0o755)
        real = os.open
        for errno_value, state in ((errno.EMFILE, "incomplete"), (errno.ENODEV, "gone")):
            calls = {"n": 0}

            def fake(*args: object, _errno: int = errno_value, **kwargs: object) -> int:
                calls["n"] += 1
                if calls["n"] == 2:
                    raise OSError(_errno, os.strerror(_errno))
                return real(*args, **kwargs)

            with self.subTest(call=2, err=errno.errorcode[errno_value]):
                with patch.object(os, "open", fake):
                    seen = scopes.look(self.scope_path, me)
                self.assertEqual(seen["state"], state, seen)
        parent = self.scope.parent
        for mode in (0o444, 0o000):
            parent.chmod(mode)
            self.addCleanup(parent.chmod, 0o755)
            with self.subTest(slice_mode=oct(mode)):
                seen = scopes.look(self.scope_path, me)
                self.assertEqual(seen["state"], "incomplete", seen)
                unit = scopes.look_unit(self.scope_path, (1, 1))
                self.assertEqual(unit["state"], "incomplete", unit)
            parent.chmod(0o755)

    def test_r252_a_listed_but_unstatable_slice_is_not_a_new_candidate(self) -> None:
        parent = self.scope.parent
        parent.chmod(0o444)
        self.addCleanup(parent.chmod, 0o755)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        self.assertIn(self.scope_path, watch.baseline)
        self.assertNotIn(self.scope_path, [path for path, _ident in watch.pending])
        self.assertTrue(watch.faults)
        parent.chmod(0o755)
        watch.rescan()
        self.assertNotIn(self.scope_path, [path for path, _ident in watch.pending])

    def test_r252_guardian_identity_error_is_incomplete(self) -> None:
        parent = self.root / "user@1.service"
        parent.mkdir(parents=True, exist_ok=True)
        watch = scopes.Watch("/user@1.service")
        self.addCleanup(watch.close)
        path = self.scope_path
        ident = (1, 2)
        watch.pending[(path, ident)] = time.monotonic() - scopes.YOUNG_S - 1
        state = Path(self.tmp.name) / "state"
        state.mkdir()
        guard = guardian.Guardian(state, state / "sock")
        guard.hello = {
            "declared_cgroups": [],
            "runner": {"pid": os.getpid(), "start": "1"},
            "exec_id": "r252",
            "cpus": [0],
        }
        guard.manifest = lifecycle.Manifest({})
        guard.watch = watch
        observed = {"state": "observed", "dev": ident[0], "ino": ident[1], "members": [{"pid": 9, "start": "1", "cgroup": path, "chain": []}]}

        def boom(_path: str) -> tuple[int, int]:
            raise PermissionError(errno.EACCES, "identity stat", path)

        with patch.object(scopes, "look", return_value=observed), patch.object(
            admission, "descent", return_value=None
        ), patch.object(lifecycle, "cgroup_id", side_effect=boom), patch.object(
            guard.manifest, "scope_states", return_value={path.rsplit("/", 1)[1]: {"LoadState": "loaded"}}
        ):
            guard.first_sights(final=True)
        self.assertTrue(guard.sights, "the sight was not recorded")
        self.assertEqual(guard.sights[0]["state"], "incomplete", guard.sights[0])
        self.assertTrue(guard.sights[0].get("replaced_after_answer"))

    def test_r351_a_thread_id_does_not_make_a_live_cgroup_gone(self) -> None:
        held = threading.Event()

        def nap() -> None:
            held.wait(30)

        thread = threading.Thread(target=nap)
        thread.start()
        self.addCleanup(held.set)
        self.addCleanup(thread.join, 5)
        tid = thread.native_id
        self.assertIsNotNone(tid)
        assert tid is not None
        with self.assertRaises(OSError) as caught:
            os.pidfd_open(tid)
        self.assertEqual(caught.exception.errno, errno.ENOENT)
        (self.scope / "cgroup.procs").write_text(f"{os.getpid()}\n{tid}\n", encoding="utf-8")
        seen = scopes.look(self.scope_path, os.getpid())
        self.assertNotEqual(seen["state"], "gone", seen)
        self.assertIn("this process could not be held", str(seen), seen)

    def test_r254_an_unlistable_slice_at_the_start_raises(self) -> None:
        parent = self.scope.parent
        parent.chmod(0o111)
        self.addCleanup(parent.chmod, 0o755)
        with self.assertRaises(PermissionError):
            scopes.Watch("/user@1.service")


if __name__ == '__main__':
    unittest.main()

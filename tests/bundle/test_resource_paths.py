"""Product agents must not be sent looking for HoH development-kit files."""
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[2]
# Exact kit basenames only: terminal-width's source/build filenames belong to ordinary projects too.
# References to tools/terminal-width remain forbidden through the tools/ path prefix below.
DEV_FILENAMES = {"BUNDLE-MANIFEST.json", "KIT_VERSION"}
DEV_FILENAMES.update(path.name for pattern in ("tools/*.py", "contracts/*.json", "contracts/sql/*.sql")
                     for path in ROOT.glob(pattern) if path.is_file())
DEV_PATH = re.compile(
    r"(?<![\w/-])(?:"
    r"CONTRACT(?:\.md)?(?![\w-])|AGENTS\.md|CLAUDE\.md|LAUNCH_PROMPT\.md|RESUME_PROMPT\.md|goal\.md|"
    r"\.hoh-dev(?:/[\w./*-]*)?|"
    r"(?:docs|contracts|tools|scripts|crates|research|tests)/[\w./*-]*|"
    r"resources/(?:templates|prompts)/[\w./*-]*|"
    r"(?:ADR|CR)-\d+|"
    + "(?:" + "|".join(re.escape(name) for name in sorted(DEV_FILENAMES, key=lambda name: (-len(name), name)))
    + r")(?![\w.-])"
    r")"
)


def development_references(text):
    return [(number, match.group())
            for number, line in enumerate(text.splitlines(), 1)
            for match in DEV_PATH.finditer(line)]


class ProductResourcePaths(unittest.TestCase):
    def test_guard_allows_generic_project_filenames(self):
        self.assertEqual(development_references(
            "请阅读用户项目中的 README.md、Cargo.toml、main.rs 和 lib.rs。"), [])

    def test_046_01_053_03_prompts_and_skills_have_no_development_repo_paths(self):
        hits = []
        files = sorted(path for folder in ("prompts", "skills")
                       for path in (ROOT / "resources" / folder).rglob("*")
                       if path.is_file())
        self.assertGreater(len(files), 0)
        for path in files:
            hits.extend(f"{path.relative_to(ROOT)}:{line}: {reference}"
                        for line, reference in development_references(path.read_text()))
        self.assertEqual(hits, [], "Development-only resource references:\n" + "\n".join(hits))

    def test_guard_recognizes_development_paths_and_keeps_product_artifact_paths(self):
        for reference in ("CONTRACT.md", "CONTRACT", "AGENTS.md", "goal.md", "docs/07", "docs/24 §2.6",
                          "contracts/*.schema.json", "tools/agent_task.py", "scripts/check.sh",
                          "research/SOURCES.md", ".hoh-dev/evidence", "crates/hoh-core",
                          "tests/check-plan.json", "resources/templates/architecture.md",
                          "resources/prompts/qa.md"):
            with self.subTest(reference=reference):
                self.assertTrue(development_references(f"请读取 `{reference}`。"))
        for reference in ("resources/skills/research/SKILL.md", ".hoh/objects/ab/cd",
                          ".hoh/attempts/attempt/result.jsonl", "本轮任务上下文的输出 Schema"):
            with self.subTest(reference=reference):
                self.assertEqual(development_references(reference), [])

    def test_guard_rejects_development_ids_and_bare_kit_filenames(self):
        names = {"ADR-028", "CR-001", "agent_task.py", "run_check.py", "release_gate.py",
                 "protocol.schema.json", "BUNDLE-MANIFEST.json", "KIT_VERSION",
                 "tools/terminal-width", "tools/terminal-width/README.md",
                 "tools/terminal-width/Cargo.toml", "tools/terminal-width/src/main.rs",
                 "tools/terminal-width/src/lib.rs"}
        names.update(path.name for pattern in ("tools/*.py", "contracts/*.json", "contracts/sql/*.sql")
                     for path in ROOT.glob(pattern) if path.is_file())
        for reference in sorted(names):
            with self.subTest(reference=reference):
                self.assertTrue(development_references(f"请读取 `{reference}`。"), reference)

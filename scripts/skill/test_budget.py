"""Exercise the checker on an installation and small boundary cases."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from shutil import copytree
from tempfile import TemporaryDirectory
import unittest

import tiktoken

from check_budget import WORKFLOWS, check


class SkillBudget(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "installed" / "norn"
        self.guides = self.root / "references"
        self.entry = self.root / "SKILL.md"

    def run_check(self, workflows, *problems):
        out, err = StringIO(), StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            result = check(self.root, workflows)
        self.assertEqual(result, int(bool(problems)), err.getvalue())
        for problem in problems:
            self.assertIn(problem, err.getvalue())
        return out.getvalue()

    def fixture(self, entry, *guides):
        self.guides.mkdir(parents=True, exist_ok=True)
        links = "---\nname: café\n---\n"
        for i, count in enumerate(guides):
            name = f"{i}.md"
            links += f"[open](references/{name})\n"
            (self.guides / name).write_bytes(b" note" * count)
        prefix = len(tiktoken.get_encoding("o200k_base").encode_ordinary(links))
        self.assertLess(prefix, entry)
        self.entry.write_bytes(links.encode() + b" note" * (entry - prefix))

    def test_entry_includes_metadata_and_single_guide_route(self):
        self.fixture(600, 900)
        report = self.run_check({})
        self.assertIn("SKILL.md: 600/600", report)
        self.assertIn("references/0.md: 900/1000", report)
        self.assertIn("1500/1500", report)
        self.fixture(601, 400)
        self.run_check({}, "SKILL.md: 601/600")
        self.fixture(600, 901)
        self.run_check({}, "references/0.md", "1501/1500")

    def test_guide_independently_of_workflow(self):
        self.fixture(300, 1000)
        self.run_check({})
        self.fixture(300, 1001)
        self.run_check({}, "references/0.md: 1001/1000")

    def test_combined_workflow_counts_each_file_once(self):
        jobs = {"find then edit": ["0.md", "1.md", "0.md"]}
        self.fixture(450, 550, 500)
        self.run_check(jobs)
        self.fixture(450, 550, 501)
        self.run_check({})
        self.run_check(jobs, "find then edit", "1501/1500", "0.md", "1.md")

    def test_missing_entry_and_missing_guides(self):
        self.run_check({}, "SKILL.md")
        self.root.mkdir(parents=True)
        self.entry.write_text("# Norn")
        self.run_check({}, "references/")

    def test_missing_direct_link_and_missing_workflow_step(self):
        self.fixture(300, 500)
        (self.guides / "orphan.md").write_text("[missing](missing.md)")
        self.run_check({"edit": ["absent.md"]}, "unlinked", "orphan.md",
                       "missing.md", "edit", "absent.md")

    def test_broken_entry_and_outside_target(self):
        self.fixture(300, 500)
        (self.root.parent / "outside.md").write_text("not installed")
        self.entry.write_text("[gone](references/gone.md)\n[outside](../outside.md)")
        self.run_check({}, "gone.md", "../outside.md")

    def test_links_must_stay_within_the_counted_guides(self):
        self.fixture(300, 500)
        (self.root / "README.md").write_text("installation only")
        (self.guides / "0.md").write_text("[more](../README.md)")
        self.run_check({}, "references/0.md", "../README.md")

    def test_an_indirect_link_does_not_make_a_guide_discoverable(self):
        self.fixture(300, 500)
        (self.guides / "0.md").write_text("[more](more.md)")
        (self.guides / "more.md").write_text("more")
        self.run_check({}, "references/more.md: unlinked")

    def test_complete_installed_tree(self):
        source = Path(__file__).resolve().parents[2] / "skills/norn"
        copytree(source, self.root, symlinks=True)
        self.run_check(None)
        for job in ("find then edit", "bulk edit", "inspect schema then create",
                    "interrupted edit", "interrupted field edit", "interrupted bulk edit",
                    "interrupted creation"):
            with self.subTest(job=job):
                loaded = "\n".join((self.guides / name).read_text() for name in WORKFLOWS[job])
                self.assertIn("norn validate ", loaded)
                self.assertIn("MCP · `validate`", loaded)
                self.assertIn("report.by_kind", loaded)

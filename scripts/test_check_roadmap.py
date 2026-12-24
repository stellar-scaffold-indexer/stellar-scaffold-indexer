"""Tests for check_roadmap.py, run against real, throwaway git repositories.

Usage:  python3 -m unittest discover -s scripts
"""
import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "check_roadmap.py"


class RoadmapCheck(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.repo = pathlib.Path(folder.name)
        self.git("init", "-q", "-b", "main")
        self.commit("start", "ROADMAP.md", "README.md")
        self.git("checkout", "-q", "-b", "work")

    def git(self, *args):
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"]
        subprocess.run(["git", *identity, *args], cwd=self.repo, check=True, capture_output=True)

    def commit(self, message, *files):
        for name in files:
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("a", encoding="utf-8") as f:
                f.write(message + "\n")
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)

    def check(self, base="main"):
        return subprocess.run(
            [sys.executable, str(SCRIPT), base], cwd=self.repo, capture_output=True, text=True
        )

    def test_a_change_without_the_roadmap_fails_and_says_what_to_do(self):
        self.commit("change code", "app/a.ts")
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("Roadmap: none - ", result.stderr)

    def test_a_change_with_the_roadmap_passes(self):
        self.commit("change code", "app/a.ts", "ROADMAP.md")
        self.assertEqual(self.check().returncode, 0)

    def test_the_roadmap_may_be_updated_in_another_commit_of_the_same_branch(self):
        self.commit("change code", "app/a.ts")
        self.commit("tick the item", "ROADMAP.md")
        self.assertEqual(self.check().returncode, 0)

    def test_a_reason_in_an_empty_commit_passes(self):
        self.commit("fix a typo", "README.md")
        self.commit("Roadmap: none - fixes a typo")
        self.assertEqual(self.check().returncode, 0)

    def test_no_reason_given_fails(self):
        self.commit("fix a typo\n\nRoadmap: none", "README.md")
        self.assertEqual(self.check().returncode, 1)

    def test_the_phrase_inside_a_sentence_does_not_count(self):
        self.commit("explain that Roadmap: none - x is allowed", "README.md")
        self.assertEqual(self.check().returncode, 1)

    def test_another_file_called_roadmap_does_not_count(self):
        self.commit("change docs", "docs/ROADMAP.md")
        self.assertEqual(self.check().returncode, 1)

    def test_a_roadmap_change_on_main_does_not_count_for_the_branch(self):
        self.commit("change code", "app/a.ts")
        self.git("checkout", "-q", "main")
        self.commit("someone else's update", "ROADMAP.md")
        self.git("checkout", "-q", "work")
        self.assertEqual(self.check().returncode, 1)

    def test_an_unknown_base_is_an_error_not_a_pass(self):
        self.assertNotEqual(self.check("no-such-branch").returncode, 0)

    def test_a_dependabot_change_needs_no_roadmap_line_but_a_mixed_one_does(self):
        self.commit("Bump a library", "go.sum")
        self.git("commit", "--amend", "--no-edit", "--author", "dependabot[bot] <bot@example.invalid>")
        self.assertEqual(self.check().returncode, 0)
        self.commit("Change something by hand", "README.md")
        self.assertEqual(self.check().returncode, 1)


if __name__ == "__main__":
    unittest.main()

import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


main = runpy.run_path(str(Path(__file__).with_name("omp-sandbox")))["main"]


class LauncherTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(
            dir="/tmp/opencode" if Path("/tmp/opencode").is_dir() else None
        )
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def invoke(self, *args):
        def backend(command, cwd, env):
            self.assertEqual(cwd, self.root)
            config = Path(env["AGENT_SANDBOX_CONFIG_DIR"]) / "config.toml"
            self.assertIn('network = "allowlist"', config.read_text())
            self.assertIn("ro=true", config.read_text())
            self.command = command
            return 17

        with (
            patch.dict(os.environ, HOME=str(self.root)),
            patch.object(sys, "argv", ["omp-sandbox", *args]),
            patch.object(os, "geteuid", return_value=1000),
            patch("shutil.which", side_effect=lambda tool: "/bin/" + tool),
            patch.object(
                subprocess, "check_output", side_effect=[str(self.root), "sha", ""]
            ),
            patch.object(subprocess, "call", side_effect=backend),
        ):
            (self.root / ".git").mkdir(exist_ok=True)
            self.assertEqual(main(), 17)
            return self.command

    def test_named_launch(self):
        self.assertEqual(
            self.invoke("-n", "demo", "--", "-p", "two words"),
            [
                "/bin/agent-sandbox",
                "-n",
                "demo",
                "--git",
                "worktree",
                "--profile=",
                "--",
                "/usr/local/bin/omp",
                "--approval-mode",
                "yolo",
                "-p",
                "two words",
            ],
        )

    def test_auto_name(self):
        self.assertRegex(self.invoke()[2], r"^omp-[a-f0-9]{10}$")

    def test_management(self):
        self.assertEqual(self.invoke("--list")[1:], ["worktree", "list"])
        self.assertEqual(self.invoke("--stop", "demo")[1:], ["stop", "-n", "demo"])

    def test_refuse_overrides(self):
        (self.root / ".agent-sandbox").mkdir()
        with patch("sys.stderr"), self.assertRaises(SystemExit):
            self.invoke()
        self.assertFalse(hasattr(self, "command"))

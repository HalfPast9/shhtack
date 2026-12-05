"""The docker shim that shhtack-run puts first on PATH: every run/create joins the capped slice."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SHIM = Path(__file__).resolve().parent.parent / "libexec" / "shim" / "docker"


class DockerShim(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.real = Path(self.tmp.name) / "docker"
        self.real.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')  # stands in for docker: echoes its args
        self.real.chmod(0o755)

    def tearDown(self):
        self.tmp.cleanup()

    def args(self, *argv):
        env = dict(os.environ, SHHTACK_REAL_DOCKER=str(self.real), SHHTACK_SLICE="test.slice")
        out = subprocess.run([str(SHIM), *argv], env=env, capture_output=True, text=True, check=True)
        return out.stdout.splitlines()

    def test_run_gets_cgroup_parent_after_subcommand(self):
        self.assertEqual(self.args("run", "--rm", "img"), ["run", "--cgroup-parent=test.slice", "--rm", "img"])

    def test_create_and_container_run(self):
        self.assertEqual(self.args("create", "img")[:2], ["create", "--cgroup-parent=test.slice"])
        self.assertEqual(self.args("container", "run", "img")[:3], ["container", "run", "--cgroup-parent=test.slice"])

    def test_global_options_before_subcommand(self):
        self.assertEqual(self.args("--context", "x", "--debug", "run", "img"),
                         ["--context", "x", "--debug", "run", "--cgroup-parent=test.slice", "img"])

    def test_explicit_cgroup_parent_kept(self):
        self.assertEqual(self.args("run", "--cgroup-parent=mine", "img"), ["run", "--cgroup-parent=mine", "img"])

    def test_other_commands_untouched(self):
        for argv in (["build", "-t", "x", "."], ["ps", "-a"], ["compose", "up"], ["image", "run"]):
            self.assertEqual(self.args(*argv), argv)

    def test_args_with_spaces_survive(self):
        self.assertEqual(self.args("run", "img", "sh", "-c", "echo a  b")[-1], "echo a  b")

    def test_refuses_without_real_docker(self):
        env = {k: v for k, v in os.environ.items() if k != "SHHTACK_REAL_DOCKER"}
        self.assertNotEqual(subprocess.run([str(SHIM), "ps"], env=env, capture_output=True).returncode, 0)


if __name__ == "__main__":
    unittest.main()

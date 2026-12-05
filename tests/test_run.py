"""shhtack-run's admission: the 10 s gap between admissions applies only while agent work still runs in the slice."""
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

RUN = Path(__file__).resolve().parent.parent / "bin" / "shhtack-run"


def has_user_systemd():
    try:
        return subprocess.run(["systemctl", "--user", "show-environment"], capture_output=True, timeout=5).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


@unittest.skipUnless(has_user_systemd(), "admission runs only under a systemd user manager")
class Admission(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        cg = subprocess.run(["systemctl", "--user", "show", "shhtack-work.slice", "-p", "ControlGroup", "--value"],
                            capture_output=True, text=True).stdout.strip()
        if not cg:
            self.skipTest("shhtack-work.slice has no cgroup yet: run shhtack-run once first")
        self.slice = root / "cg" / cg.lstrip("/")
        (self.slice / "run-x.scope").mkdir(parents=True)
        self.state = root / "state" / "shhtack"
        self.state.mkdir(parents=True)
        (self.state / "admit.last").write_text(f"{int(time.time())}\n")  # something was just admitted
        self.env = {**os.environ, "SHHTACK_CGROUP_ROOT": str(root / "cg"), "XDG_STATE_HOME": str(root / "state")}

    def start(self):
        return subprocess.Popen([str(RUN), "true"], env=self.env, stderr=subprocess.PIPE, text=True)

    def test_starts_at_once_when_the_last_job_has_finished(self):
        (self.slice / "run-x.scope" / "cgroup.procs").write_text("")
        t0 = time.monotonic()
        proc = self.start()
        self.assertEqual(proc.wait(timeout=8), 0)
        self.assertLess(time.monotonic() - t0, 3)

    def test_waits_for_a_job_admitted_but_not_in_the_slice_yet(self):
        # Seen in a measured burst: two jobs started together were both admitted, because the first
        # hadn't reached the slice when the second checked. The admitted pid closes that window.
        (self.slice / "run-x.scope" / "cgroup.procs").write_text("")
        (self.state / "admit.last").write_text(f"{int(time.time())} {os.getpid()}\n")
        proc = self.start()
        time.sleep(3)
        self.assertIsNone(proc.poll(), "admitted inside the gap while the last admitted job was alive")
        proc.kill()
        proc.wait()

    def test_waits_out_the_gap_while_a_job_still_runs(self):
        (self.slice / "run-x.scope" / "cgroup.procs").write_text(f"{os.getpid()}\n")
        proc = self.start()
        time.sleep(3)
        self.assertIsNone(proc.poll(), "admitted inside the 10 s gap while the slice was busy")
        proc.kill()
        proc.wait()


if __name__ == "__main__":
    unittest.main()

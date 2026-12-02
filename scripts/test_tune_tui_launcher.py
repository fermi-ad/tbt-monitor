#!/usr/bin/env python3
"""Exercise rootless launcher storage, pinning and concurrent releases locally."""

import json
import os
from pathlib import Path
import pty
import shutil
import subprocess
import sys
import tempfile
import time
import unittest


LAUNCHER = Path(__file__).with_name("launch-tune-tui").resolve()
REGISTRY = "adregistry.fnal.gov/instrumentation/tune-tui@sha256:"
CURRENT = "a" * 64
UPGRADE = "b" * 64
UNTRACKED = "c" * 64


def executable(path, source):
    path.write_text(source)
    path.chmod(0o700)


class LauncherTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="tune-tui-launch-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.scratch_account = self.root / "scratch-user"
        self.scratch_account.mkdir()
        self.scratch = self.scratch_account / "tune-tui"
        self.home = self.root / "home"
        self.home.mkdir()
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.fake = self.root / "fixture"
        self.fake.mkdir()

        executable(self.tools / "id", "#!/bin/sh\nprintf '%s\\n' 10001\n")
        executable(
            self.tools / "df",
            '''#!/bin/sh
printf 'Filesystem 1024-blocks Used Available Capacity Mounted\\n'
printf '/dev/scratch 9000000 1000000 %s 1%% /scratch\\n' "$FIXTURE_FREE_KIB"
''',
        )
        if not shutil.which("flock"):
            executable(
                self.tools / "flock",
                f"#!{sys.executable}\n"
                + '''import fcntl
import sys

options = sys.argv[1:-1]
operation = fcntl.LOCK_EX
if "--shared" in options:
    operation = fcntl.LOCK_SH
if "--unlock" in options:
    operation = fcntl.LOCK_UN
if "--nonblock" in options:
    operation |= fcntl.LOCK_NB
try:
    fcntl.flock(int(sys.argv[-1]), operation)
except BlockingIOError:
    sys.exit(1)
''',
            )
        executable(
            self.tools / "podman",
            f"#!{sys.executable}\n"
            + '''import json
import os
from pathlib import Path
import sys
import time

fixture = Path(os.environ["FIXTURE_ROOT"])
args = sys.argv[1:]
first = next(i for i, arg in enumerate(args) if not arg.startswith("--"))
switches, command, options = args[:first], args[first], args[first + 1:]
cache_name = next(arg.split("=", 1)[1] for arg in switches if arg.startswith("--imagestore="))
cache = Path(cache_name)
event = {
    "switches": switches, "command": command, "args": options,
    "home": os.environ["HOME"], "tmpdir": os.environ["TMPDIR"],
    "config": os.environ["XDG_CONFIG_HOME"], "runtime": os.environ["XDG_RUNTIME_DIR"],
    "auth": os.environ.get("REGISTRY_AUTH_FILE"),
}
with (fixture / "podman.log").open("a") as log:
    print(json.dumps(event), file=log)
image = next(arg for arg in options if "@sha256:" in arg)
digest = image.rsplit(":", 1)[-1]
image_path = cache / digest
if command == "pull":
    image_path.touch()
elif command == "image" and options[0] == "exists":
    sys.exit(0 if image_path.exists() else 1)
elif command == "image" and options[0] == "rm":
    image_path.unlink()
elif command == "run":
    assert image_path.exists()
    if contents := os.environ.get("FIXTURE_EXPORT"):
        export_mount = next(arg[len("--volume="):-len(":/exports:rw")]
                            for arg in options if arg.endswith(":/exports:rw"))
        (Path(export_mount) / "orbit-reference.json").write_text(contents)
    if os.environ.get("FIXTURE_HOLD") == digest:
        (fixture / "active").touch()
        deadline = time.monotonic() + 15
        while not (fixture / "release").exists():
            if time.monotonic() >= deadline:
                sys.exit("timed out waiting for fixture release")
            time.sleep(0.01)
else:
    sys.exit("unexpected Podman invocation")
''',
        )

    def invocation(self, digest, *args, free=9000000, hold="", launcher=LAUNCHER,
                   graphics="", export=""):
        env = os.environ.copy()
        for key in ("REGISTRY_AUTH_FILE", "TUNE_TUI_IMAGE", "TUNE_TUI_MIN_FREE_KIB",
                    "TUNE_TUI_GRAPHICS"):
            env.pop(key, None)
        env.update(
            PATH=f"{self.tools}:{env['PATH']}",
            HOME=str(self.home),
            XDG_CONFIG_HOME=str(self.home / ".config"),
            XDG_RUNTIME_DIR=str(self.root / "host-runtime"),
            FIXTURE_ROOT=str(self.fake),
            FIXTURE_FREE_KIB=str(free),
            FIXTURE_HOLD=hold,
            FIXTURE_EXPORT=export,
        )
        if digest:
            env["TUNE_TUI_IMAGE"] = REGISTRY + digest
        if graphics:
            env["TUNE_TUI_GRAPHICS"] = graphics
        command = [
            "/bin/bash", "-c", 'source "$1"; launch "$2" "${@:3}"', "launcher-test",
            str(launcher), str(self.scratch_account), *args,
        ]
        return command, env

    def run_launcher(self, digest, *args, **kwargs):
        command, env = self.invocation(digest, *args, **kwargs)
        return subprocess.run(command, env=env, capture_output=True, text=True, timeout=15)

    def events(self):
        log = self.fake / "podman.log"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def test_pinned_cold_and_warm_launch_keep_storage_in_scratch(self):
        host_credentials = self.root / "host-runtime" / "containers" / "auth.json"
        host_credentials.parent.mkdir(parents=True)
        host_credentials.write_text("{}")
        result = self.run_launcher(CURRENT, "--once", "--screen", "saved")
        self.assertEqual(result.returncode, 0, result.stderr)
        result = self.run_launcher(CURRENT, "--once", free=64)
        self.assertEqual(result.returncode, 0, result.stderr)

        events = self.events()
        self.assertEqual([event["command"] for event in events], ["image", "pull", "run", "image", "run"])
        first_run = events[2]
        self.assertEqual(first_run["args"][-4:], [REGISTRY + CURRENT, "--once", "--screen", "saved"])
        self.assertIn("--pull=never", first_run["args"])
        self.assertIn("--network=host", first_run["args"])
        self.assertIn("--read-only", first_run["args"])
        self.assertEqual(first_run["auth"], str(host_credentials))
        self.assertIn(f"--volume={self.home / '.config/tune-tui'}:/config:rw", first_run["args"])
        self.assertIn(f"--volume={self.scratch / 'exports'}:/exports:rw", first_run["args"])
        self.assertIn(f"--volume={first_run['tmpdir']}:/session:rw", first_run["args"])
        self.assertFalse(any(arg.startswith("--env=TUNE_TUI_GRAPHICS=") for arg in first_run["args"]))
        for entry in events:
            for field in ("home", "tmpdir", "config", "runtime"):
                self.assertTrue(Path(entry[field]).is_relative_to(self.scratch))
            for flag in ("root", "imagestore", "runroot", "tmpdir", "volumepath"):
                value = next(s[len(flag) + 3:] for s in entry["switches"] if s.startswith(f"--{flag}="))
                self.assertTrue(Path(value).is_relative_to(self.scratch), (flag, value))
        self.assertEqual(list(self.scratch.joinpath("sessions").iterdir()), [])
        self.assertEqual(sorted(p.relative_to(self.home).as_posix() for p in self.home.rglob("*")),
                         [".config", ".config/tune-tui"])

    def test_exports_persist_between_sessions_and_graphics_override_is_forwarded(self):
        result = self.run_launcher(CURRENT, graphics="kitty", export='{"orbit":"DISPLAY"}')
        self.assertEqual(result.returncode, 0, result.stderr)
        result = self.run_launcher(CURRENT)
        self.assertEqual(result.returncode, 0, result.stderr)

        runs = [entry["args"] for entry in self.events() if entry["command"] == "run"]
        self.assertIn("--env=TUNE_TUI_GRAPHICS=kitty", runs[0])
        export = self.scratch / "exports/orbit-reference.json"
        self.assertEqual(export.read_text(), '{"orbit":"DISPLAY"}')
        self.assertEqual(list(self.scratch.joinpath("sessions").iterdir()), [])
        self.assertFalse(any(self.home.rglob("orbit-reference.json")))

    def test_exports_directory_rejects_symlink_outside_scratch(self):
        self.scratch.mkdir()
        self.scratch.joinpath("exports").symlink_to(self.home, target_is_directory=True)
        result = self.run_launcher(CURRENT)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Scratch directory is a symlink", result.stderr)
        self.assertEqual(self.events(), [])
        self.assertEqual(list(self.home.iterdir()), [])

    def test_insufficient_scratch_stops_before_pull_and_leaves_home_untouched(self):
        result = self.run_launcher(CURRENT, "--once", free=300)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Insufficient scratch", result.stderr)
        self.assertEqual([entry["command"] for entry in self.events()], ["image"])
        self.assertEqual(list(self.home.iterdir()), [])
        self.assertEqual(list(self.scratch.joinpath("sessions").iterdir()), [])

    def test_terminal_launch_requests_a_podman_pty_and_forwards_term(self):
        command, env = self.invocation(CURRENT, "--screen", "saved")
        env["TERM"] = "xterm-ghostty"
        master, slave = pty.openpty()
        try:
            result = subprocess.run(command, env=env, stdin=slave, stdout=slave,
                                    stderr=subprocess.PIPE, text=True, timeout=15)
        finally:
            os.close(slave)
            os.close(master)
        self.assertEqual(result.returncode, 0, result.stderr)
        args = self.events()[-1]["args"]
        self.assertIn("--interactive", args)
        self.assertIn("--tty", args)
        self.assertIn("--env=TERM=xterm-ghostty", args)

    def test_pin_file_carries_release_space_budget(self):
        launcher = self.root / "launch-tune-tui"
        shutil.copyfile(LAUNCHER, launcher)
        self.root.joinpath("tune-tui.image").write_text(f"{REGISTRY}{CURRENT} 786432\n")
        result = self.run_launcher("", "--once", free=600000, launcher=launcher)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("786432 KiB required", result.stderr)
        result = self.run_launcher("", "--once", free=800000, launcher=launcher)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_reclaim_waits_for_active_prior_release_and_ignores_other_images(self):
        command, env = self.invocation(CURRENT, "--once", hold=CURRENT)
        running = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 8
            while not self.fake.joinpath("active").exists():
                if running.poll() is not None or time.monotonic() > deadline:
                    self.fail("first launch did not start its Podman session")
                time.sleep(0.02)
            cache = self.scratch / "imagestore"
            cache.joinpath(UNTRACKED).touch()
            result = self.run_launcher(UPGRADE, "--once")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(cache.joinpath(CURRENT).exists())
            self.assertTrue(cache.joinpath(UPGRADE).exists())
            self.assertTrue(cache.joinpath(UNTRACKED).exists())
        finally:
            self.fake.joinpath("release").touch()
            _, stderr = running.communicate(timeout=15)
        self.assertEqual(running.returncode, 0, stderr)
        result = self.run_launcher(UPGRADE, "--once")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(cache.joinpath(CURRENT).exists())
        self.assertTrue(cache.joinpath(UNTRACKED).exists())
        removed = [e["args"][-1] for e in self.events() if e["command"] == "image" and e["args"][0] == "rm"]
        self.assertEqual(removed, [REGISTRY + CURRENT])


if __name__ == "__main__":
    unittest.main()

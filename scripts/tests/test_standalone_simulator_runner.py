"""Exercise the standalone runner without compiling the SDK or opening a socket."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


RUNNER = Path(__file__).resolve().parents[1] / "test-standalone-simulator.sh"


class StandaloneSimulatorRunnerTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.log_dir = self.root / "logs"
        self.log_dir.mkdir()
        self.env = dict(os.environ, TMPDIR=str(self.log_dir), B2SIM_URL="")
        self.env["TEST_SIM_ARGS"] = str(self.root / "simulator.args")
        self.env["TEST_SIM_PID_FILE"] = str(self.root / "simulator.pid")
        self.env["PATH"] = f"{self.root}:{self.env['PATH']}"
        cargo = self.root / "cargo"
        cargo.write_text("#!/bin/bash\nexit 42\n")
        cargo.chmod(0o700)

    def run_runner(self, *args):
        return subprocess.run(
            ["bash", str(RUNNER), *map(str, args)], env=self.env,
            capture_output=True, text=True, timeout=10,
        )

    def test_rejects_non_loopback_origin_before_cargo(self):
        for origin in ["http://0.0.0.0:18080", "http://127.0.0.1.attacker.invalid:18080", "http://127.0.0.1:0", "http://localhost", "http://localhost:000", "http://127.0.0.1:65536", "http://127.0.0.1:99999"]:
            with self.subTest(origin=origin):
                self.env["B2SIM_URL"] = origin
                result = self.run_runner()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("loopback", result.stderr)

    def test_maximum_port_reaches_cargo(self):
        self.env["B2SIM_URL"] = "http://127.0.0.1:65535"
        self.assertEqual(self.run_runner().returncode, 42)

    def test_failed_suite_reaps_simulator_and_removes_log(self):
        checkout = self.root / "simulator"
        helper = checkout / "bin/lib/simulator.sh"
        helper.parent.mkdir(parents=True)
        helper.write_text('''
SIM_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
sim_start() {
    "$SIM_ROOT/bin/simulator/serve.mjs" >"$1" 2>&1 &
    SIM_PID=$!
    sim_wait "$1"
}
sim_wait() {
    # Wait until the stub has observed its arguments before sim_stop kills it.
    while [ ! -f "$TEST_SIM_ARGS" ]; do
        kill -0 "$SIM_PID" || return 1
        sleep 0.01
    done
    echo "$SIM_PID" > "$TEST_SIM_PID_FILE"
    B2SIM_URL=http://127.0.0.1:18080
}
sim_stop() {
    kill -TERM "$SIM_PID"
    wait "$SIM_PID"
}
''')
        server = checkout / "bin/simulator/serve.mjs"
        server.parent.mkdir()
        server.write_text("""#!/bin/bash
printf '%s\\n' "$@" > "$TEST_SIM_ARGS.tmp"
mv "$TEST_SIM_ARGS.tmp" "$TEST_SIM_ARGS"
exec sleep 30
""")
        server.chmod(0o700)
        result = self.run_runner(checkout)
        self.assertEqual(result.returncode, 42, result.stderr)
        self.assertEqual(list(self.log_dir.iterdir()), [])
        self.assertEqual(
            (self.root / "simulator.args").read_text().splitlines(), ["--host", "127.0.0.1"]
        )
        pid = int((self.root / "simulator.pid").read_text())
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)

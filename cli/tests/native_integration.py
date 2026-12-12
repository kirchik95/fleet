"""Run the original CLI scenarios with the native binary and isolated fake workers.

Usage: python3 -B cli/tests/native_integration.py /path/to/fleet-next-rs [test names]
       python3 -B cli/tests/native_integration.py --compat /path/to/fleet [test names]
"""
import os
from pathlib import Path
import sys
import unittest


def launch(binary):
    root = Path(os.environ["FLEET_FAKE_ROOT"]).resolve().parent
    options = ["--config", os.environ["FLEET_CONFIG"], "--ssh", os.environ["FLEET_SSH"],
               "--session", os.environ["FLEET_SESSION"], "--state-dir", os.environ["FLEET_STATE_DIR"]]
    if os.environ.get("FLEET_RSYNC"):
        options.extend(["--rsync-bin", os.environ["FLEET_RSYNC"]])
    for key in ["FLEET_CONFIG", "FLEET_SSH", "FLEET_RSYNC", "FLEET_STATE_DIR", "FLEET_TOOLCHAIN"]:
        if os.environ.get(key) and Path(os.environ[key]).resolve().parent != root:
            raise RuntimeError(f"Expected temporary {key}")
    args = sys.argv[1:]
    if os.environ.get("FLEET_TEST_COMPAT"):
        # No translation of arguments or setting defaults on behalf of the executable.
        os.execv(binary, [binary, *args])
    if args[0] == "toolchain":
        args[1:1] = ["--file", os.environ["FLEET_TOOLCHAIN"]]
    if args[0] == "run":
        args[1:1] = ["--caller", os.environ["FLEET_CALLER"]]
    os.execv(binary, [binary, *options, "--allow-write", *args])


if __name__ == "__main__":
    if os.environ.get("FLEET_NATIVE_TEST_CHILD"):
        launch(os.environ["FLEET_NATIVE_TEST_CHILD"])

    import test_fleet

    for key in list(os.environ):
        if key.startswith("FLEET_"):
            del os.environ[key]
    compatible = sys.argv[1:2] == ["--compat"]
    if compatible:
        sys.argv.pop(1)
        os.environ["FLEET_TEST_COMPAT"] = "1"
    os.environ["FLEET_NATIVE_TEST_CHILD"] = str(Path(sys.argv.pop(1)).resolve(strict=True))
    os.environ["DOCKER_HOST"] = "unix:///nonexistent-fleet-next.sock"
    test_fleet.CLI_PATH = Path(__file__).resolve()
    test_fleet.FleetIntegrationTests.program = "fleet" if compatible else "fleet-next-rs"
    tests = unittest.defaultTestLoader.getTestCaseNames(test_fleet.FleetIntegrationTests)
    suite = unittest.TestSuite(test_fleet.FleetIntegrationTests(test) for test in tests
                               if (not sys.argv[1:] or test[5:] in sys.argv[1:]))
    if suite.countTestCases() != (len(sys.argv) - 1 or len(tests)):
        raise SystemExit("Unknown or duplicate test name")
    sys.exit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())

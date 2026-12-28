import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import proof  # noqa: E402

DIM, BOLD, GREEN, YELLOW, GREY = "\x1b[2m", "\x1b[1m", "\x1b[32m", "\x1b[33m", "\x1b[90m"
PLAIN, FG = "\x1b[22m", "\x1b[39m"


def vitest_summary(files, passed, skipped=0):
    """The end of a coloured `vitest run`, as a terminal shows it."""
    total = f"{GREY} ({passed + skipped}){FG}\n"
    left_out = f"{DIM} | {PLAIN}{YELLOW}{skipped} skipped{FG}" if skipped else ""
    return (f"{DIM} Test Files {PLAIN} {BOLD}{GREEN}{files} passed{FG}{PLAIN}{GREY} ({files}){FG}\n"
            f"{DIM}      Tests {PLAIN} {BOLD}{GREEN}{passed} passed{FG}{PLAIN}{left_out}{total}"
            f"{DIM}   Duration {PLAIN} 1.20s\n")


class Smoke(unittest.TestCase):
    def test_coloured_summaries_add_up_with_and_without_skips(self):
        # One log holding two coloured runs: only the first skipped anything.
        log = vitest_summary(4, 41, skipped=2) + "\n" + vitest_summary(1, 7)
        self.assertEqual(proof.tests_run(log, proof.VITEST), (48, 2))
        # The "Test Files" lines count files, not tests, and are left alone.
        self.assertEqual(proof.tests_run(vitest_summary(9, 3, skipped=5), proof.VITEST), (3, 5))


if __name__ == "__main__":
    unittest.main()

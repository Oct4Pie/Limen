"""Exercise the production VKD3D-Proton deadline estimator on the host."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PATCH = ROOT / "patches/proton-exp11/0025-vkd3d-frame-deadline-wait.patch"
HEADER = "libs/vkd3d/limen_deadline_wait.h"

CASES = r"""
#include <assert.h>
#include "libs/vkd3d/limen_deadline_wait.h"

int main(void)
{
    struct limen_deadline_wait wait = {0};
    uint64_t now = 1000000000;
    unsigned int i;

    limen_deadline_wait_update(&wait, 0, 8333333, now);
    assert(limen_deadline_wait_margin(&wait) == 2000000);
    limen_deadline_wait_observe(&wait, 9999, 10000);
    assert(limen_deadline_wait_margin(&wait) == 25000);
    limen_deadline_wait_observe(&wait, 60000, 10000);
    assert(limen_deadline_wait_margin(&wait) == 75000);
    limen_deadline_wait_observe(&wait, UINT64_MAX, 10000);
    assert(limen_deadline_wait_margin(&wait) == 2000000);

    for (i = 0; i < 31; ++i)
        limen_deadline_wait_observe(&wait, 12000, 10000);
    assert(limen_deadline_wait_margin(&wait) == 2000000);
    limen_deadline_wait_observe(&wait, 12000, 10000);
    assert(limen_deadline_wait_margin(&wait) == 27000);

    /* A new interval invalidates the wait-worker history. */
    limen_deadline_wait_update(&wait, 1, 16666667, now += 8333333);
    assert(limen_deadline_wait_margin(&wait) == 2000000);
    limen_deadline_wait_observe(&wait, 12000, 10000);
    limen_deadline_wait_update(&wait, 1, 16666667, now += 16666667);
    assert(limen_deadline_wait_margin(&wait) == 27000);

    /* A visibility change also invalidates history at the same interval. */
    limen_deadline_wait_update(&wait, 2, 16666667, now += 16666667);
    assert(limen_deadline_wait_margin(&wait) == 2000000);
    limen_deadline_wait_observe(&wait, 12000, 10000);
    limen_deadline_wait_update(&wait, 2, 16666667, now += 100000001);
    assert(limen_deadline_wait_margin(&wait) == 2000000);

    /* A frame gap at a low cap uses four intervals instead of the 100 ms floor. */
    limen_deadline_wait_observe(&wait, 12000, 10000);
    limen_deadline_wait_update(&wait, 2, 100000000, now += 150000000);
    assert(limen_deadline_wait_margin(&wait) == 27000);
    limen_deadline_wait_update(&wait, 2, 100000000, now += 400000001);
    assert(limen_deadline_wait_margin(&wait) == 2000000);
}
"""


class Vkd3dDeadlineWaitTests(unittest.TestCase):
    def test_estimator_margins_and_resets(self):
        with tempfile.TemporaryDirectory() as temporary:
            subprocess.run(["git", "apply", f"--include={HEADER}", PATCH],
                           cwd=temporary, check=True)
            source = Path(temporary) / "test.c"
            source.write_text(CASES)
            subprocess.run([os.environ.get("CC", "cc"), "-std=c99", "-Wall",
                            "-Wextra", "-Werror", "test.c", "-o", "test"],
                           cwd=temporary, check=True)
            subprocess.run(["./test"], cwd=temporary, check=True)


if __name__ == "__main__":
    unittest.main()

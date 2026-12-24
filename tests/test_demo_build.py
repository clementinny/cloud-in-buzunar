"""The public demo in docs/demo must match the templates and scripts it is built from."""
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless((ROOT / "docs/demo").is_dir(), "This copy has no published demo")
class DemoBuildTests(unittest.TestCase):
    def test_the_published_demo_is_up_to_date(self):
        result = subprocess.run([sys.executable, "scripts/build-demo.py", "--check"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()

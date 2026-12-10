"""Zero-console desktop launcher for TidyDrive (runs cleanly under pythonw.exe)."""

import os
import sys
from pathlib import Path

os.environ.setdefault("PYTHONUTF8", "1")
_SRC_DIR = str(Path(__file__).resolve().parent / "src")
if _SRC_DIR not in sys.path:
    sys.path.insert(0, _SRC_DIR)

from disk_cleaner.app import launch_desktop_app

if __name__ == "__main__":
    launch_desktop_app()

"""Run a command with a disposable, loopback-only PostgreSQL database for gwad."""

import os
from pathlib import Path
import subprocess
import sys

from gwad_postgres import disposable_database

if __name__ == "__main__":
    if sys.argv[1:2] != ["--"] or len(sys.argv) < 3:
        sys.exit(f"Usage: python3 {Path(__file__).name} -- COMMAND [ARGS...]")
    with disposable_database() as url:
        sys.exit(subprocess.call(sys.argv[2:], env={**os.environ, "GWAD_DATABASE_URL": url,
                                                   "GWAD_TEST_DATABASE_URL": url}))

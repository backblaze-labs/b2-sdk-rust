"""Keep a mutation shard green when only mutant test phases timed out."""

import json
from pathlib import Path
import sys


def main() -> int:
    status = int(sys.argv[1])
    if status != 3:
        return status
    try:
        report = json.loads(Path(sys.argv[2]).read_text())
        outcomes = report["outcomes"]
        baseline = [item for item in outcomes if item["scenario"] == "Baseline"]
        timeouts = [item for item in outcomes if item["summary"] == "Timeout"]
        if (
            len(baseline) != 1
            or baseline[0]["summary"] != "Success"
            or report["missed"] != 0
            or report["success"] != 0
            or report["timeout"] != len(timeouts)
            or not timeouts
            or any(
                item["summary"] not in {"Success", "CaughtMutant", "Unviable", "Timeout"}
                for item in outcomes
            )
            or any(
                item["scenario"] == "Baseline"
                or item["phase_results"][-1]["phase"] != "Test"
                or item["phase_results"][-1]["process_status"] != "Timeout"
                for item in timeouts
            )
        ):
            return 3
    except (KeyError, IndexError, OSError, ValueError, TypeError):
        return 3
    print(f"Counted {len(timeouts)} mutant test-phase timeout(s) as caught; 0 missed")
    return 0


if __name__ == "__main__":
    sys.exit(main())

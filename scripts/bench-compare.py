#!/usr/bin/env python3
"""The frame benchmark's results (scripts/bench.sh), as tables: each
scenario's readings, the median over a label's runs, and with a second
label the change from the first to it.

    scripts/bench-compare.py <label> [other label]

reads target/bench/<label>-<n>.json. Standard library only.
"""

import json
import statistics
import sys
from pathlib import Path

BENCH = Path(__file__).resolve().parent.parent / "target" / "bench"

# What each row shows, and how to read it from a scenario.
METRICS = [
    ("frames drawn", lambda s: s["draws"]),
    ("draw total, ms", lambda s: s["draw_ms"]["total"]),
    ("draw p50, ms", lambda s: s["draw_ms"].get("p50")),
    ("draw p95, ms", lambda s: s["draw_ms"].get("p95")),
    ("draw max, ms", lambda s: s["draw_ms"].get("max")),
    ("  layout, ms", lambda s: s["layout_ms"]),
    ("  prepaint, ms", lambda s: s["prepaint_ms"]),
    ("  paint, ms", lambda s: s["paint_ms"]),
    ("present total, ms", lambda s: s["present_ms"]["total"]),
    ("main thread CPU, ms", lambda s: s["main_cpu_ms"]),
    ("process CPU, ms", lambda s: s["process_cpu_ms"]),
    ("GPU, %", lambda s: s["gpu_percent"]),
    ("wall, ms", lambda s: s["wall_ms"]),
]


def runs(label):
    files = sorted(BENCH.glob(f"{label}-*.json"))
    if not files:
        sys.exit(f"bench-compare: no runs of {label} in {BENCH}")
    return [json.loads(f.read_text()) for f in files]


def median(values):
    values = [v for v in values if isinstance(v, (int, float))]
    return statistics.median(values) if values else None


def reading(label_runs, scenario, read):
    return median(
        read(s) for run in label_runs for s in run["scenarios"] if s["name"] == scenario
    )


def fmt(value):
    if value is None:
        return "—"
    return f"{value:.0f}" if abs(value) >= 100 else f"{value:.2f}"


def main():
    labels = sys.argv[1:3]
    if not labels:
        sys.exit(__doc__)
    results = {label: runs(label) for label in labels}
    print(", ".join(f"{label}: {len(r)} runs" for label, r in results.items()))
    scenarios = [s["name"] for s in results[labels[0]][0]["scenarios"]]
    for scenario in scenarios:
        print(f"\n## {scenario}\n")
        head = "| | " + " | ".join(labels) + (" | change |" if len(labels) == 2 else " |")
        print(head)
        print("|---|" + "---:|" * (len(labels) + (len(labels) == 2)))
        for name, read in METRICS:
            values = [reading(results[label], scenario, read) for label in labels]
            row = f"| {name} | " + " | ".join(fmt(v) for v in values) + " |"
            if len(labels) == 2:
                a, b = values
                row += f" {(b / a - 1) * 100:+.0f}% |" if a and b is not None else " — |"
            print(row)
    for key, name in [("private_memory_mb", "private memory, MB"), ("peak_resident_mb", "peak resident, MB")]:
        values = ", ".join(f"{label} {fmt(median(r.get(key) for r in results[label]))}" for label in labels)
        print(f"\n{name}: {values}")


if __name__ == "__main__":
    main()

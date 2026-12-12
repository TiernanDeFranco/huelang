"""Compare matching metrics from two representative Hue benchmark runs."""

import argparse
import csv
from pathlib import Path


def load(path, metric):
    with path.open(encoding="utf-8-sig", newline="") as handle:
        rows = csv.DictReader(handle)
        result = {}
        for row in rows:
            if row["metric"] != metric:
                continue
            scenario = row["scenario"]
            if scenario in result:
                raise ValueError(f"{path}: duplicate {scenario}, {metric}")
            result[scenario] = (
                int(row["samples"]),
                float(row["median"]),
                float(row["p95"]),
            )
    if not result:
        raise ValueError(f"{path}: no rows for {metric}")
    return result


def compare(baseline, improved, metric):
    first = load(baseline, metric)
    second = load(improved, metric)
    if first.keys() != second.keys():
        raise ValueError("runs must contain identical scenarios")
    print(f"### {metric}")
    print()
    print("| Scenario | Samples | Baseline median | Current median | Baseline p95 | Current p95 |")
    print("| --- | ---: | ---: | ---: | ---: | ---: |")
    for scenario, (n, old_median, old_p95) in first.items():
        new_n, new_median, new_p95 = second[scenario]
        if n != new_n:
            raise ValueError(f"{scenario}: sample count differs ({n} vs {new_n})")
        print(
            f"| {scenario} | {n} | {old_median:.3f} | {new_median:.3f} | "
            f"{old_p95:.3f} | {new_p95:.3f} |"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("improved", type=Path)
    parser.add_argument("--metric", default="wall_ms")
    args = parser.parse_args()
    try:
        compare(args.baseline, args.improved, args.metric)
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()

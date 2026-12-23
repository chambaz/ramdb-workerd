"""Print medians of runs. Do not pool latency percentiles across clients or trials."""

import json
import sys
from pathlib import Path
from statistics import median

for file in sys.argv[1:]:
    rows = list(map(json.loads, Path(file).read_text().splitlines()))
    print(
        file,
        len(rows),
        "rows,",
        sum(row.get("ops", 0) for row in rows),
        "timed requests",
    )
    print("ms case mode req/s p50_ms p99_ms PUT/k GET/k bytes/op MiB fds CPU")
    for ms in sorted(set(row["delay"] for row in rows)):
        for case in dict.fromkeys(row["case"] for row in rows):
            for mode in ("stock", "ramdb", "packed"):
                batch = [
                    row
                    for row in rows
                    if (row["delay"], row["case"], row["mode"]) == (ms, case, mode)
                ]
                if not batch:
                    continue
                if case == "recovery":
                    print(
                        ms,
                        mode,
                        "first / all s",
                        [
                            (
                                round(r["first_s"], 3),
                                round(r["full_s"], 3),
                                r["transient"],
                            )
                            for r in batch
                        ],
                    )
                    continue

                def mid(key):
                    return median(r[key] for r in batch)

                def per(method):
                    if batch[0]["s3"] is None:
                        return float("nan")
                    return median(r["s3"].get(method, 0) / r["ops"] for r in batch)

                print(
                    f"{ms} {case:6} {mode:5} {mid('rps'):7.0f} {mid('p50'):7.2f} {mid('p99'):7.2f} {1000*per('PUT'):7.1f} {1000*per('GET'):7.1f} {per('upload'):7.1f} {mid('rss'):6.1f} {mid('files'):4.0f} {mid('cores'):4.2f}"
                )

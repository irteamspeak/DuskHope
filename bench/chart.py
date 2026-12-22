#!/usr/bin/env python3
"""Draw docs/benchmark.svg from a results folder: python3 bench/chart.py bench/2026-12-23"""
import csv, statistics, sys
from collections import defaultdict
from pathlib import Path

rows = defaultdict(list)
for r in csv.DictReader(open(Path(sys.argv[1]) / "runs.csv")):
    rows[(int(r["clients"]), int(r["speakers"]), r["server"])].append(r)

CASES = [((0, 0), "No users"), ((30, 0), "30 silent"), ((10, 1), "10, 1 speaking"),
         ((30, 1), "30, 1 speaking"), ((30, 5), "30, 5 speaking")]
SERVERS = [("dusk", "DuskHope", "#257de0"), ("ts", "TeamSpeak 3", "#f47230")]
PANELS = [("rss_mib", "Memory", "MiB, lower is better"),
          ("tx_kbyte_s", "Server upload", "kB/s, lower is better"),
          ("cpu_pct", "CPU", "% of one core, lower is better; line = lowest to highest run")]
W, LEFT, RIGHT, BAR, GAP, ROW = 760, 130, 70, 13, 2, 42
INK, MUTED = "#191919", "#666666"

def label(v):
    return f"{v:.0f}" if v >= 20 or v == 0 else f"{v:.1f}"

def bar(x, y, w, color):
    r = min(4, w / 2)  # rounded at the data end only, square on the baseline
    return (f'<path fill="{color}" d="M{x} {y}h{w - r:.1f}q{r} 0 {r} {r}v{BAR - 2 * r:.1f}'
            f'q0 {r} {-r} {r}H{x}z"/>')

out, y = [], 28
for i, (_, name, color) in enumerate(SERVERS):
    x = LEFT + i * 130
    out.append(f'<rect x="{x}" y="{y - 10}" width="12" height="12" rx="3" fill="{color}"/>'
               f'<text x="{x + 18}" y="{y}" fill="{INK}">{name}</text>')
y += 30
for key, title, unit in PANELS:
    stats = {}
    for case, _ in CASES:
        for s, _, _ in SERVERS:
            v = [float(r[key]) for r in rows[(*case, s)]]
            stats[case, s] = (statistics.median(v), min(v), max(v))
    top = max(hi if key == "cpu_pct" else mid for mid, lo, hi in stats.values())
    scale = (W - LEFT - RIGHT) / top
    out.append(f'<text x="16" y="{y}" fill="{INK}" font-size="15" font-weight="600">{title}</text>'
               f'<text x="{LEFT}" y="{y}" fill="{MUTED}">{unit}</text>')
    y += 14
    start = y
    for case, name in CASES:
        out.append(f'<text x="{LEFT - 10}" y="{y + BAR + 5}" fill="{MUTED}" text-anchor="end">{name}</text>')
        for i, (s, server, color) in enumerate(SERVERS):
            mid, lo, hi = stats[case, s]
            by, w = y + i * (BAR + GAP), mid * scale
            out.append(f"<g><title>{server}, {name}: {label(mid)} {unit.split(',')[0]}</title>")
            if w > 0:
                out.append(bar(LEFT, by, round(max(w, 1), 1), color))
            end = w
            if key == "cpu_pct" and hi > lo:
                m = by + BAR / 2
                out.append(f'<path stroke="{INK}" stroke-width="1" d="M{LEFT + lo * scale:.1f} {m}'
                           f'H{LEFT + hi * scale:.1f}m0 -3v6M{LEFT + lo * scale:.1f} {m - 3}v6"/>')
                end = hi * scale
            out.append(f'<text x="{LEFT + end + 6:.1f}" y="{by + BAR - 2}" fill="{INK}">{label(mid)}</text></g>')
        y += ROW
    out.append(f'<path stroke="#d0d0d0" d="M{LEFT} {start - 4}V{y - 8}"/>')
    y += 24

svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{y}" viewBox="0 0 {W} {y}" '
       f'font-family="system-ui,-apple-system,Segoe UI,sans-serif" font-size="12" role="img" '
       f'aria-label="DuskHope and TeamSpeak 3 server memory, upload and CPU. The same figures are in the table below.">'
       f'<rect width="{W}" height="{y}" rx="8" fill="#ffffff"/>{"".join(out)}</svg>\n')
Path(__file__).resolve().parent.parent.joinpath("docs/benchmark.svg").write_text(svg)

"""Score one session of VODKA's base presents, optionally exporting ordered samples.

No dependencies. Give a launcher log (last Play session) or redirect stderr
from a single local runtime. Set LARP_LOG_FRAME_INTERVALS=1 before starting
for frame-level statistics. Older logs provide five-second aggregates only.
"""
import argparse
import csv
import json
import math
from pathlib import Path
import re
from statistics import median

STAMP = re.compile(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)")
WINDOW = re.compile(
    r"times between presents over (\d+) frames: shortest [\d.]+ ms, median ([\d.]+), "
    r"95th percentile ([\d.]+), 99th ([\d.]+), longest ([\d.]+); "
    r"change from one to the next: median ([\d.]+) ms, 95th percentile ([\d.]+), "
    r"largest [\d.]+; total interval (\d+) us"
)
CHUNK = re.compile(
    r"base intervals v1 end_us=(\d+) count=(\d+) offset=(\d+) samples_us=(\[\d+(?:, \d+)*\])\s*$"
)
TOTALS = re.compile(
    r"base counters v1 end_us=(\d+) frames=(\d+) draws=(\d+) dropped=(\d+) indirect=(\d+) copies=(\d+)\s*$"
)
DRAWS = re.compile(r"\b(\d+) draws/frame; dropped per frame: ([\d.]+) without a host pipeline")
HITCH = re.compile(r"hitch: frame interval exceeded threshold (.*)")
COUNTER = re.compile(r"(\w+)=([\d.]+)")
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def last_session(lines):
    # Only keep diagnostic lines, never configuration, paths or unrelated
    # launch output. A truncated earlier run must not poison the latest one.
    kept = []
    status = "runtime log, verify exit separately"
    started = False
    for text in lines:
        text = ANSI.sub("", text)
        if text.startswith("[launcher] Play • "):
            kept.clear()
            started = True
            status = "launcher session incomplete"
        elif text.startswith("[launcher] Play "):
            status = ("launcher finished" if text.strip() == "[launcher] Play finished"
                      else "launcher session did not finish normally")
        elif any(token in text for token in ("base counters v1 ", "base intervals v1 ", "times between presents over ",
                                             "draws/frame;", "hitch: frame interval exceeded threshold")):
            kept.append(text)
        elif not kept and STAMP.search(text):
            kept.append(text)
    return kept, status if started else "runtime log, verify exit separately"


def parse(lines):
    """Reject partial, misordered and internally inconsistent raw blocks."""
    windows = []
    pending = []
    frames = []
    block = None
    total = 0
    start = None
    counters = None
    lines, status = last_session(lines)
    for text in lines:
        stamp = STAMP.search(text)
        if not start and stamp:
            start = stamp[1]
        if hit := HITCH.search(text):
            pending.append({key: float(value) for key, value in COUNTER.findall(hit[1])})
        if "base counters v1 " in text:
            record = TOTALS.search(text)
            if not record or counters or block:
                raise ValueError("missing or repeated report after counters")
            counters = dict(zip(("end_us", "frames", "draws", "dropped", "indirect", "copies"),
                                map(int, record.groups())))
        if "base intervals v1 " in text:
            chunk = CHUNK.search(text)
            if not chunk:
                raise ValueError("malformed interval block")
            marker, count, offset = map(int, chunk.groups()[:3])
            if offset != len(frames) or (block and block != (marker, count)):
                raise ValueError("missing, repeated or misordered interval chunk")
            if not counters or marker != counters["end_us"]:
                raise ValueError("intervals without corresponding counters")
            part = json.loads(chunk[4])
            if len(part) != min(128, count - offset) or any(x > 0xFFFFFFFF for x in part):
                raise ValueError("invalid sample count or duration")
            block = (marker, count)
            frames.extend(part)
        if window := WINDOW.search(text):
            count = int(window[1])
            elapsed = int(window[8])
            if count < 2 or elapsed <= 0:
                raise ValueError("invalid reporting window")
            if bool(counters) != bool(block) or (block and (
                block[0] < elapsed or block[1] != count or len(frames) != count or sum(frames) != elapsed
                or counters["frames"] != count + int(not windows)
            )):
                raise ValueError("raw intervals disagree with total or count")
            if windows and bool(block) != bool(windows[-1]["samples"]):
                raise ValueError("incomplete frame data across windows")
            if block and windows:
                # Each integer sample omits less than a microsecond. Larger
                # steps signal a dropped window or an unrelated session.
                drift = block[0] - windows[-1]["end_us"] - elapsed
                if not -1 <= drift <= count + 1:
                    raise ValueError("monotonic discontinuity between windows")
            total += elapsed
            windows.append(dict(
                frames=count, us=elapsed, end_us=block[0] if block else total,
                utc=stamp[1] if stamp else None,
                median_ms=float(window[2]), p95_ms=float(window[3]), p99_ms=float(window[4]),
                worst_ms=float(window[5]), change_ms=float(window[6]), change95_ms=float(window[7]),
                draws=None, dropped=None, samples=frames, hitches=pending, counters=counters, status=status,
            ))
            block, frames, pending, counters = None, [], [], None
        if (draw := DRAWS.search(text)) and windows and windows[-1]["draws"] is None:
            windows[-1].update(draws=int(draw[1]), dropped=float(draw[2]))
    if block or counters:
        raise ValueError("partial final frame block")
    if not windows:
        raise ValueError("no complete reporting windows in the last session")
    return start, windows


def quantile(xs, ratio):
    """Match the runtime's nearest ranked observation, rounding halves up."""
    return sorted(xs)[int((len(xs) - 1) * ratio + 0.5)]


def one_second_range(samples, starts):
    """Slide one second from each frame boundary within contiguous intervals.

    Include the fraction of the final frame inside the second. Filtered-out
    windows break the series. A short span alone has no one-second rate.
    """
    low, high = math.inf, 0
    for start, end in zip(starts, starts[1:] + [len(samples)]):
        stop, elapsed = start, 0
        for first in range(start, end):
            while elapsed < 1_000_000 and stop < end:
                elapsed += samples[stop]
                stop += 1
            if elapsed < 1_000_000:
                break
            fps = stop - first - (elapsed - 1_000_000) / samples[stop - 1]
            low, high = min(low, fps), max(high, fps)
            elapsed -= samples[first]
    if not math.isfinite(low):
        return None, None
    return round(low, 3), round(high, 3)


def score(windows, skip=0, duration=None, min_draws=0):
    if skip < 0 or not math.isfinite(skip) or min_draws < 0 or (
        duration is not None and (duration <= 0 or not math.isfinite(duration))
    ):
        raise ValueError("invalid selection")
    exact = bool(windows[0]["samples"])
    lower = round(skip * 1e6)
    upper = lower + round(duration * 1e6) if duration is not None else None
    if upper is not None and windows[-1]["end_us"] < upper:
        raise ValueError("requested interval exceeds the last complete report")
    count, elapsed, rows, jumps, selected, events = 0, 0, [], [], [], []
    previous = None
    starts = []
    complete = []
    for w in windows:
        draws = w["counters"]["draws"] / w["counters"]["frames"] if exact else (w["draws"] or 0)
        if min_draws and draws < min_draws:
            previous = None
            continue
        begin = w["end_us"] - w["us"]
        if exact:
            cursor = begin
            n = 0
            for sample in w["samples"]:
                cursor += sample
                if cursor - sample < lower or (upper is not None and cursor > upper):
                    previous = None
                    continue
                if previous is not None:
                    jumps.append(abs(sample - previous))
                else:
                    starts.append(len(rows))
                previous = sample
                rows.append((cursor, sample))
                n += 1
                elapsed += sample
            count += n
            if not n:
                continue
        else:
            if begin < lower or (upper is not None and w["end_us"] > upper):
                continue
            elapsed += w["us"]
            count += w["frames"]
        selected.append(w)
        # Hitch detail lines carry no monotonic marker. Only include them
        # for complete windows, never guess their position in a partial one.
        if begin >= lower and (upper is None or w["end_us"] <= upper):
            complete.append(w)
            events.extend(w["hitches"])
    if not elapsed:
        raise ValueError("no complete samples in selection")
    summary = dict(
        outcome=windows[0]["status"], frame_source="base meter, not displayed frames",
        source="ordered intervals" if exact else "window totals",
        time_origin="meter start" if exact else "first complete window",
        skip_seconds=skip, duration_limit=duration, min_draws=min_draws,
        windows_used=len(selected), windows_total=len(windows),
        frames=count, measured_seconds=round(elapsed / 1e6, 6),
        base_fps=round(count * 1e6 / elapsed, 3),
        mean_ms=round(elapsed / count / 1000, 3),
        last_window_utc=selected[-1]["utc"],
        full_windows=len(complete),
        hitch_log_events_full_windows=len(events),
        hitch_max_wait_ms={key: max((e.get(key, 0) for e in events), default=0)
                           for key in ("gpu_wait_ms", "pso_wait_ms", "thin_wait_ms", "prep_ms")},
    )
    if exact:
        if complete:
            totals = {field: sum(w["counters"][field] for w in complete)
                      for field in ("frames", "draws", "dropped", "indirect", "copies")}
            summary["counters_full_windows"] = totals
            summary["draws_per_frame_full_windows"] = round(totals["draws"] / totals["frames"], 2)
            summary["copies_per_frame_full_windows"] = round(totals["copies"] / totals["frames"], 2)
        samples = [v for _, v in rows]
        low, high = one_second_range(samples, starts)
        slow = sorted(samples, reverse=True)[:math.ceil(count / 100)]
        hitches = sum(v >= 65000 for v in samples)
        over = sum(v > 10000 for v in jumps)
        summary.update(
            best_ms=min(samples) / 1000,
            slowest_one_percent_fps=round(1_000_000 * len(slow) / sum(slow), 2),
            low_one_second_fps=low, high_one_second_fps=high,
            within_60_fps_budget_percent=round(100 * sum(t * 60 <= 1_000_000 for t in samples) / count, 2),
            within_30_fps_budget_percent=round(100 * sum(t * 30 <= 1_000_000 for t in samples) / count, 2),
            median_ms=quantile(samples, .5) / 1000, p95_ms=quantile(samples, .95) / 1000,
            p99_ms=quantile(samples, .99) / 1000, p999_ms=quantile(samples, .999) / 1000,
            worst_ms=max(samples) / 1000,
            ge_50_ms_per_minute=round(sum(v >= 50000 for v in samples) * 60e6 / elapsed, 2),
            ge_100_ms_per_minute=round(sum(v >= 100000 for v in samples) * 60e6 / elapsed, 2),
            hitches_ge_65_ms=hitches, hitches_per_minute=round(hitches * 60e6 / elapsed, 2),
            median_change_ms=quantile(jumps, .5) / 1000 if jumps else None,
            p95_change_ms=quantile(jumps, .95) / 1000 if jumps else None,
            consecutive_pairs=len(jumps), jumps_gt_10_ms=over,
            jump_percent=round(100 * over / len(jumps), 3) if jumps else None,
        )
    else:
        summary["rounded_draw_snapshots"] = sum(w["dropped"] is not None for w in selected)
        summary["rounded_snapshots_showing_drops"] = sum(bool(w["dropped"]) for w in selected)
        summary.update(worst_ms=max(w["worst_ms"] for w in selected))
        for field in ("median_ms", "p95_ms", "p99_ms", "change_ms", "change95_ms"):
            summary["median_of_window_" + field] = round(median(w[field] for w in selected), 3)
    return summary, rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--skip", type=float, default=0, help="skip this many seconds")
    parser.add_argument("--duration", type=float, help="fixed duration following --skip")
    parser.add_argument("--min-draws", type=int, default=0, help="filter by draw snapshot, for exploration only")
    parser.add_argument("--csv", type=Path, help="new CSV of raw samples, if available")
    args = parser.parse_args()
    try:
        with args.log.open(encoding="utf-8-sig", errors="replace") as stream:
            start, windows = parse(stream)
        result, records = score(windows, args.skip, args.duration, args.min_draws)
        if args.csv:
            if not records:
                raise ValueError("no raw intervals; enable LARP_LOG_FRAME_INTERVALS=1 on the next run")
            with args.csv.open("x", encoding="utf-8", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["end_us", "interval_us"])
                writer.writerows(records)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print(json.dumps(dict(session_utc=start, **result), indent=2))


if __name__ == "__main__":
    main()

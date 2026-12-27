"""Self-contained fixtures for frame_report.py. Run with Python -I -B."""
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("frame_report", Path(__file__).resolve().parents[1] / "frame_report.py")
report = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(report)


def window(values, end=None, draws=7000):
    log = []
    if end is not None:
        total = len(values) + int(end == sum(values))
        log.append(f"base counters v1 end_us={end} frames={total} draws={draws * total} "
                   f"dropped=1 indirect=0 copies={38 * total}")
        for offset in range(0, len(values), 128):
            log.append(f"base intervals v1 end_us={end} count={len(values)} offset={offset} "
                       f"samples_us={values[offset:offset+128]}")
    log.append(f"times between presents over {len(values)} frames: shortest 1.0 ms, median 2.0, "
               "95th percentile 3.0, 99th 4.0, longest 5.0; change from one to the next: "
               f"median 0.3 ms, 95th percentile 0.6, largest 1.1; total interval {sum(values)} us")
    log.append(f"99.9 fps, 12.3 ms/frame, {draws} draws/frame; dropped per frame: 0 without a host pipeline")
    return log


class Reports(unittest.TestCase):
    def test_last_session_weighted_window_totals(self):
        log = window([10000] * 100) + ["[launcher] Play • vodka.exe"]
        log += ["hitch: frame interval exceeded threshold dt_ms=98.2 thin_wait_ms=82.5"]
        log += window([10000] * 50) + window([30000] * 50) + ["[launcher] Play finished"]
        _, data = report.parse(log)
        result, records = report.score(data)
        self.assertEqual(records, [])
        self.assertEqual(result["frames"], 100)
        self.assertEqual(result["base_fps"], 50)
        self.assertNotIn("p99_ms", result)
        self.assertNotIn("slowest_one_percent_fps", result)
        self.assertNotIn("high_one_second_fps", result)
        self.assertEqual(result["hitch_max_wait_ms"]["thin_wait_ms"], 82.5)
        self.assertEqual(report.score(data, skip=.5)[0]["frames"], 50)

    def test_ordered_samples_and_window_boundary(self):
        log = window([10000] * 130, 1300000) + window([65000, 55000, 10000], 1430000)
        _, data = report.parse(log)
        result, rows = report.score(data)
        self.assertEqual(len(rows), 133)
        self.assertEqual(result["consecutive_pairs"], 132)
        self.assertEqual(result["counters_full_windows"]["dropped"], 2)
        self.assertEqual(result["copies_per_frame_full_windows"], 38)
        self.assertEqual(result["hitches_ge_65_ms"], 1)
        self.assertEqual(result["jumps_gt_10_ms"], 2)
        self.assertEqual(result["worst_ms"], 65)
        self.assertEqual(result["median_ms"], 10)
        self.assertEqual(report.score(data, 1.30, .12)[1], [(1365000, 65000), (1420000, 55000)])
        with self.assertRaises(ValueError):
            report.score(data, duration=2)

    def test_no_fake_jumps_across_filtered_out_windows(self):
        log = window([10000] * 2, 20000) + window([15000] * 2, 50000, 12) + window([50000] * 2, 150000)
        result, _ = report.score(report.parse(log)[1], min_draws=4000)
        self.assertEqual(result["consecutive_pairs"], 2)
        self.assertEqual(result["jumps_gt_10_ms"], 0)
        self.assertEqual(result["windows_used"], 2)

    def test_sustained_extremes_and_one_percent_lows_use_elapsed_time(self):
        log = window([10000] * 100, 1000000) + window([25000] * 40, 2000000)
        result, _ = report.score(report.parse(log)[1])
        self.assertEqual(result["low_one_second_fps"], 40)
        self.assertEqual(result["high_one_second_fps"], 100)
        self.assertEqual(result["slowest_one_percent_fps"], 40)
        self.assertEqual(result["best_ms"], 10)
        self.assertEqual(result["within_60_fps_budget_percent"], 71.43)
        self.assertEqual(result["within_30_fps_budget_percent"], 100.0)
        # Take both longest samples out of 101, average durations first.
        result, _ = report.score(report.parse(window([10000]*99 + [30000, 50000], 1070000))[1])
        self.assertEqual(result["slowest_one_percent_fps"], 25)

    def test_partial_last_frame_and_short_or_interrupted_sequences(self):
        result, _ = report.score(report.parse(window([600000, 500000], 1100000))[1])
        self.assertEqual(result["low_one_second_fps"], 1.8)
        self.assertEqual(result["high_one_second_fps"], 1.8)
        log = window([10000] * 60, 600000) + window([10000] * 20, 800000, 0)
        log += window([10000] * 60, 1400000)
        result, _ = report.score(report.parse(log)[1], min_draws=1000)
        self.assertIsNone(result["high_one_second_fps"])
        self.assertIsNone(result["low_one_second_fps"])
        result, _ = report.score(report.parse(log)[1])
        self.assertEqual(result["high_one_second_fps"], 100)
        self.assertEqual(result["low_one_second_fps"], 100)

    def test_partial_previous_session_and_crash_status(self):
        log = window([10000] * 8, 80000)[:2] + ["[launcher] Play • vodka.exe"]
        log += window([10000] * 3, 30000) + ["[launcher] Play stopped unexpectedly (1)"]
        result, _ = report.score(report.parse(log)[1])
        self.assertEqual(result["frames"], 3)
        self.assertIn("did not finish", result["outcome"])

    def test_invalid_evidence_is_not_scored(self):
        base = window([10000] * 130, 1300000)
        for log in ([], base[1:], base[:1], base[:1] + base, base + window([10, 20], 2000000),
                    base + window([10, 20]), [base[0], base[1].replace("10000", "9999")] + base[2:],
                    [base[0], base[1].replace("10000", "bad")] + base[2:],
                    [base[0], base[1].replace("[", "[10000, ")] + base[2:],
                    window([10000] * 3, 29999), [base[0].replace("frames=131", "frames=130")] + base[1:]):
            with self.assertRaises(ValueError):
                report.parse(log)


if __name__ == "__main__":
    unittest.main()

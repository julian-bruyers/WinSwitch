"""Check the report evaluator with synthetic data only."""
import contextlib
import io
import unittest
from benchmark import compare, ping
import os


def measurements():
    for run in range(1, 4):
        for direction in ("upload", "download"):
            group = {"run": run, "direction": direction, "start": 10}
            yield dict(group, load=[85] * 120)
            for path in ("reference", "winswitch"):
                for port in (5201, 5202):
                    yield dict(group, client=str(port), port=port, server="lab",
                               rate="260M", path=path, duration=120, lost=0,
                               mbps=250, rtt_ms=[1.0] * 1000)


class Tests(unittest.TestCase):
    def compare(self, rows):
        with contextlib.redirect_stdout(io.StringIO()):
            return compare(rows, ["5201", "5202"])

    def test_exact_limit(self):
        rows = list(measurements())
        self.assertTrue(self.compare(rows))
        rows[-1]["rtt_ms"] = [2.0] * 1000
        self.assertFalse(self.compare(rows))

    def test_underperforming_client(self):
        rows = list(measurements())
        rows[-1]["mbps"] = 249.999
        self.assertFalse(self.compare(rows))

    def test_missing_data(self):
        with self.assertRaises(KeyError):
            self.compare(list(measurements())[:-1])

    def test_bad_cpu(self):
        rows = list(measurements())
        rows[0]["load"] = [40] * 120
        with self.assertRaises(ValueError):
            self.compare(rows)

    @unittest.skipUnless(os.name == "nt", "Windows ICMP")
    def test_loopback_api(self):
        values, _ = ping("127.0.0.1", 0.02, 0.12)
        self.assertTrue(values)


if __name__ == "__main__":
    unittest.main()

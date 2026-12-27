import sys
import unittest

from trace_io import MAX_BYTES, ROWS, parse_trace, read_trace


class TraceTests(unittest.TestCase):
    def test_canonical(self):
        for sep in (b"\n", b"\r\n"):
            self.assertEqual(len(parse_trace((b"7 64 1514" + sep) * ROWS)), ROWS)

    def test_invalid(self):
        normal = b"0 0 60\n" * ROWS
        for bad in [normal[:-1], normal[:-7], normal + b"0 0 60\n",
                    normal.replace(b"\n", b"\r"), normal.replace(b"\n", b"\r\n", 1),
                    b"X" * (MAX_BYTES + 1)]:
            with self.assertRaises(ValueError):
                parse_trace(bad)
        for row in [b"8 0 0", b"2 65 0", b"0 0 59", b"0 0 1515", b"0 0 060", b"0 0 60\x00"]:
            with self.assertRaises(ValueError):
                parse_trace(row + normal[6:])

    def test_overflow(self):
        with self.assertRaises(ValueError):
            read_trace([sys.executable, "-c", "import sys;sys.stdout.buffer.write(b'X'*1000000)"])

    def test_deadline(self):
        with self.assertRaises(TimeoutError):
            read_trace([sys.executable, "-c", "import time;time.sleep(10)"], timeout=0.3)

    def test_nonzero_exit(self):
        with self.assertRaises(RuntimeError):
            read_trace([sys.executable, "-c", "print('0 0 0\\n'*4096,end='');raise SystemExit(2)"])


if __name__ == "__main__":
    unittest.main()

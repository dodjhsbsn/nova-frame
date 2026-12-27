"""Bound and validate output from both local and remote trace producers."""
import re
import subprocess
import tempfile
import threading

ROWS = 4096
# One decision, two spaces, two depth digits, four wire digits, CRLF.
MAX_BYTES = ROWS * 11
ROW = re.compile(rb"[0-7] (0|[1-9][0-9]?) (0|[1-9][0-9]{1,3})")


def parse_trace(raw):
    if len(raw) > MAX_BYTES or not raw.endswith(b"\n"):
        raise ValueError("Oversized or truncated trace")
    ending = b"\r\n" if raw.endswith(b"\r\n") else b"\n"
    rows = raw[:-len(ending)].split(ending)
    if len(rows) != ROWS:
        raise ValueError("Wrong trace length")
    for index, row in enumerate(rows):
        match = ROW.fullmatch(row)
        if not match:
            raise ValueError(f"Bad trace record at step {index}")
        depth, wire = map(int, match.groups())
        if depth > 64 or (wire and not 60 <= wire <= 1514):
            raise ValueError(f"Out-of-range field at step {index}")
    return rows


def read_trace(command, source=b"", timeout=25):
    # Preload input so even a peer that never reads stdin cannot deadlock us.
    with tempfile.TemporaryFile() as script:
        script.write(source)
        script.seek(0)
        with subprocess.Popen(command, stdin=script, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as proc:
            expired = threading.Event()

            def stop():
                expired.set()
                proc.kill()

            timer = threading.Timer(timeout, stop)
            timer.start()
            try:
                data = proc.stdout.read(MAX_BYTES + 1)
                if len(data) > MAX_BYTES:
                    raise ValueError("Producer exceeded the trace size limit")
                status = proc.wait()
            finally:
                timer.cancel()
                timer.join()
                if proc.poll() is None:
                    proc.kill()
            if expired.is_set():
                raise TimeoutError("Trace producer timed out")
            if status:
                raise RuntimeError(f"Trace producer exited with code {status}")
            return parse_trace(data)

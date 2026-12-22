import os
import sys
import time

path = sys.argv[1]
want_bytes = int(sys.argv[2])
want_files = int(sys.argv[3]) if len(sys.argv) > 3 else 1
limit = float(sys.argv[4]) if len(sys.argv) > 4 else 600.0


def measure():
    if os.path.isfile(path):
        return os.stat(path).st_size, 1
    total = 0
    files = 0
    for root, _, names in os.walk(path):
        for n in names:
            try:
                total += os.stat(os.path.join(root, n)).st_size
                files += 1
            except FileNotFoundError:
                pass
    return total, files


start = time.perf_counter()
first = None
interval = 0.005 if want_files == 1 else 0.05
while time.perf_counter() - start < limit:
    try:
        size, files = measure()
    except FileNotFoundError:
        size, files = 0, 0
    now = time.perf_counter()
    if first is None and size > 0:
        first = now
    if size >= want_bytes and files >= want_files:
        dt = now - first
        print("%.3f %.1f" % (dt, want_bytes / dt / 1e6))
        sys.exit(0)
    time.sleep(interval)
print("timeout %d %d" % (size, files))
sys.exit(1)

import socket
import sys
import threading
import time

PROXY = int(sys.argv[1])
SINK = int(sys.argv[2])
MB = int(sys.argv[3]) if len(sys.argv) > 3 else 1024


def serve():
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", SINK))
    srv.listen()
    while True:
        conn, _ = srv.accept()
        mode = conn.recv(1)
        if mode == b"p":
            while True:
                b = conn.recv(1)
                if not b:
                    break
                conn.sendall(b)
        else:
            total = 0
            while True:
                b = conn.recv(1 << 20)
                if not b:
                    break
                total += len(b)
            conn.sendall(str(total).encode())
        conn.close()


threading.Thread(target=serve, daemon=True).start()
time.sleep(0.3)

c = socket.create_connection(("127.0.0.1", PROXY))
c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
c.sendall(b"p")
rtts = []
for _ in range(10):
    t = time.perf_counter()
    c.sendall(b"x")
    c.recv(1)
    rtts.append((time.perf_counter() - t) * 1000)
c.close()
rtts.sort()
print("rtt_ms median %.1f min %.1f max %.1f" % (rtts[5], rtts[0], rtts[-1]))

c = socket.create_connection(("127.0.0.1", PROXY))
c.sendall(b"s")
buf = b"\0" * (1 << 20)
t = time.perf_counter()
for _ in range(MB):
    c.sendall(buf)
c.shutdown(socket.SHUT_WR)
got = int(c.recv(64))
dt = time.perf_counter() - t
print("throughput %.0f MB/s for %d MiB (%.2f s, received %d)" % (MB * 1048576 / dt / 1e6, MB, dt, got))

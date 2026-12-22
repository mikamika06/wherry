import json
import os
import shutil
import signal
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CONF = json.loads(Path(os.environ.get("BENCH_CONF", HERE / "conf.json")).read_text())
DISPLAY = CONF["display"]
DATA = Path(CONF["data"])
LOCAL = DATA / "local"
REMOTE = DATA / "remote"
WORK = Path(CONF["work"])
OUT = Path(CONF["out"])
ENV = dict(os.environ, DISPLAY=DISPLAY, SSH_AUTH_SOCK=CONF["agent"])

CASES = {
    "up-1g-lo": ("up", "big-up.bin", "lo", 1073741824, 1),
    "down-1g-lo": ("down", "big-down.bin", "lo", 1073741824, 1),
    "down-256m-wan": ("down", "mid-down.bin", "wan", 268435456, 1),
    "up-256m-wan": ("up", "mid-up.bin", "wan", 268435456, 1),
    "down-site-wan": ("down", "site-down", "wan", None, None),
    "up-site-wan": ("up", "site-up", "wan", None, None),
}
PORTS = {"lo": CONF["port"], "wan": CONF["wan_port"]}


def tree_size(path):
    total = 0
    files = 0
    for root, _, names in os.walk(path):
        for n in names:
            total += os.stat(os.path.join(root, n)).st_size
            files += 1
    return total, files


def xdo(*args):
    return subprocess.run(["xdotool", *map(str, args)], env=ENV, capture_output=True, text=True).stdout.strip()


def wait_window(pid, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        out = xdo("search", "--onlyvisible", "--pid", pid) or xdo("search", "--onlyvisible", "--name", "FileZilla$")
        if out:
            return out.split()[-1]
        time.sleep(0.1)
    raise RuntimeError("no window")


def load():
    return os.getloadavg()[0]


def start(app, link, home):
    port = PORTS[link]
    if app == "filezilla":
        cmd = ["filezilla", "-c", f"0/{link}"]
        env = dict(ENV, HOME=str(home))
    elif app == "wherry":
        cmd = [
            CONF["wherry"],
            "--config-dir",
            str(home / "wherry"),
            f"sftp://wbench@127.0.0.1:{port}{REMOTE}",
            "--local",
            str(LOCAL),
        ]
        env = dict(ENV, HOME=str(home))
    else:
        raise ValueError(app)
    return subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=home)


def fresh_home(app, tag):
    home = WORK / "homes" / tag
    shutil.rmtree(home, ignore_errors=True)
    home.mkdir(parents=True)
    if app == "filezilla":
        shutil.copytree(WORK / "home" / "fz-tpl" / ".config", home / ".config")
        shutil.copytree(WORK / "home" / "fz-tpl" / ".putty", home / ".putty")
    else:
        shutil.copytree(WORK / "home" / "wh-tpl", home / "wherry")
    return home


def clear(path):
    if path.is_dir():
        shutil.rmtree(path)
    elif path.exists():
        path.unlink()


def poll(dst, want_bytes, want_files, limit):
    start = time.perf_counter()
    first = None
    single = want_files == 1
    while time.perf_counter() - start < limit:
        if single:
            size = dst.stat().st_size if dst.exists() else 0
            files = 1 if dst.exists() else 0
        else:
            size, files = tree_size(dst) if dst.exists() else (0, 0)
        now = time.perf_counter()
        if first is None and size > 0:
            first = now
        if size >= want_bytes and files >= want_files:
            return now - first
        time.sleep(0.005 if single else 0.05)
    raise RuntimeError(f"timeout at {size} bytes, {files} files")


def click_row(app, direction, name):
    pos = CONF["rows"][app][direction][name]
    x, y = pos
    xdo("mousemove", x, y)
    time.sleep(0.15)
    xdo("click", 1)
    time.sleep(0.15)
    xdo("click", 3)
    time.sleep(0.6)
    dx, dy = CONF["menu_first"][app]
    xdo("mousemove", x + dx, y + dy)
    time.sleep(0.2)
    xdo("click", 1)


def cpu_stat():
    try:
        rows = dict(line.split() for line in Path("/sys/fs/cgroup/cpu.stat").read_text().splitlines())
        return int(rows["nr_periods"]), int(rows["nr_throttled"])
    except (OSError, KeyError, ValueError):
        return 0, 0


def wait_calm():
    end = time.time() + CONF["calm_wait"]
    while time.time() < end and load() > CONF["calm_load"]:
        time.sleep(5)


def one(app, case, run):
    direction, name, link, size, files = CASES[case]
    src = (LOCAL if direction == "up" else REMOTE) / name
    dst = (REMOTE if direction == "up" else LOCAL) / name
    if size is None:
        size, files = tree_size(src)
    for d, n, *_ in CASES.values():
        clear((REMOTE if d == "up" else LOCAL) / n)
    wait_calm()
    home = fresh_home(app, f"{app}-{case}-{run}")
    load_before = load()
    proc = start(app, link, home)
    try:
        win = wait_window(proc.pid)
        xdo("windowmove", win, 0, 0)
        xdo("windowsize", win, 1200, 800)
        time.sleep(CONF["settle"][link])
        click_row(app, direction, name)
        p0, t0 = cpu_stat()
        dt = poll(dst, size, files, CONF["limit"])
        p1, t1 = cpu_stat()
        time.sleep(1.0)
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    ok, nfiles = tree_size(dst) if dst.is_dir() else (dst.stat().st_size, 1)
    return {
        "app": app,
        "case": case,
        "run": run,
        "seconds": round(dt, 3),
        "mb_per_s": round(size / dt / 1e6, 1),
        "bytes": size,
        "files": files,
        "load": round(load_before, 1),
        "throttled": round((t1 - t0) / max(1, p1 - p0), 2),
        "dst_bytes": ok,
        "dst_files": nfiles,
    }


def main():
    cases = sys.argv[1].split(",")
    runs = int(sys.argv[2])
    apps = sys.argv[3].split(",") if len(sys.argv) > 3 else ["wherry", "filezilla"]
    log = OUT / f"runs-{time.strftime('%Y%m%d-%H%M%S')}.jsonl"
    results = []
    for case in cases:
        for run in range(runs):
            order = apps if run % 2 == 0 else list(reversed(apps))
            for app in order:
                try:
                    r = one(app, case, run)
                except Exception as e:
                    r = {"app": app, "case": case, "run": run, "error": str(e)}
                results.append(r)
                with log.open("a") as f:
                    f.write(json.dumps(r) + "\n")
                print(json.dumps(r), flush=True)
                time.sleep(1.0)
    print("summary")
    for case in cases:
        for app in apps:
            v = [r["mb_per_s"] for r in results if r.get("case") == case and r.get("app") == app and "mb_per_s" in r]
            s = [r["seconds"] for r in results if r.get("case") == case and r.get("app") == app and "seconds" in r]
            if v:
                print(
                    f"{case:16} {app:10} median {statistics.median(v):7.1f} MB/s  {statistics.median(s):7.2f} s"
                    f"  range {min(v):.1f}-{max(v):.1f} MB/s  n={len(v)}"
                )


main()

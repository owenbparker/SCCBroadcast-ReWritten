"""What the fake MediaMTX and FFmpeg share (see README.md): the paths being
"published" to a fake MediaMTX are files in /tmp/fake-mediamtx-<rtmp port>/,
each holding the pid of the process sending it."""

import os
import signal
import sys
import threading
import time
from urllib.parse import quote, unquote, urlparse


def state_dir(port):
    return os.path.join("/tmp", f"fake-mediamtx-{port}")


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    try:   # (a zombie isn't sending anything)
        with open(f"/proc/{pid}/stat") as f:
            return f.read().rsplit(")", 1)[-1].split()[0] != "Z"
    except OSError:
        return True


def published(port):
    """{path: pid} of the paths being sent to the fake MediaMTX on this port."""
    d = state_dir(port)
    out = {}
    try:
        names = sorted(os.listdir(d))
    except OSError:
        return out
    for n in names:
        try:
            with open(os.path.join(d, n)) as f:
                pid = int(f.read().strip() or 0)
        except (OSError, ValueError):
            continue
        if pid and alive(pid):
            out[unquote(n)] = pid
    return out


def publish(port, path):
    d = state_dir(port)
    if not os.path.isdir(d):
        return False
    with open(os.path.join(d, quote(path, safe="")), "w") as f:
        f.write(str(os.getpid()))
    return True


def unpublish(port, path):
    try:
        os.remove(os.path.join(state_dir(port), quote(path, safe="")))
    except OSError:
        pass


def rtmp_parts(url):
    """rtmp://127.0.0.1:1935/live/main -> ("127.0.0.1", 1935, "live/main")."""
    u = urlparse(url)
    return u.hostname, u.port or 1935, u.path.lstrip("/")


def die_with_parent(cleanup=lambda: None):
    """Ends this process when the app that started it is gone (the Python
    app, run as `--part stream`, leaves its children running on Linux), or
    on SIGTERM."""
    parent = os.getppid()

    def bye(*_):
        cleanup()
        os._exit(255)
    signal.signal(signal.SIGTERM, bye)

    def watch():
        while os.getppid() == parent:
            time.sleep(0.2)
        bye()
    threading.Thread(target=watch, daemon=True).start()
    return bye


def say(stream, line):
    stream.write(line + "\n")
    stream.flush()


def now_stamp():
    return time.strftime("%Y/%m/%d %H:%M:%S")


__all__ = ["state_dir", "published", "publish", "unpublish", "rtmp_parts", "die_with_parent", "say", "now_stamp", "sys"]

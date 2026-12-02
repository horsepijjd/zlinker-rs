"""Process accounting and loopback socket measurements used by the benchmark."""

import ctypes
import os
from pathlib import Path
import socket
import statistics
import subprocess
import sys
import time
from contextlib import contextmanager


def sample_process(process):
    """Return accumulated CPU seconds and peak resident bytes for a live child."""
    if os.name == "nt":
        from ctypes import wintypes

        class MemoryCounters(ctypes.Structure):
            _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in
                "peak_rss rss peak_paged paged peak_nonpaged nonpaged swap peak_swap".split()
            ]

        handle = wintypes.HANDLE(int(process._handle))
        times = [wintypes.FILETIME() for _ in range(4)]
        if not ctypes.windll.kernel32.GetProcessTimes(handle, *(ctypes.byref(t) for t in times)):
            raise ctypes.WinError()
        cpu_ticks = sum((t.dwHighDateTime << 32) + t.dwLowDateTime for t in times[2:])
        memory = MemoryCounters()
        memory.size = ctypes.sizeof(memory)
        if not ctypes.windll.psapi.GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.size):
            raise ctypes.WinError()
        return cpu_ticks / 10_000_000, memory.peak_rss
    if sys.platform.startswith("linux"):
        proc = Path("/proc") / str(process.pid)
        # Everything after the command's closing parenthesis starts at field 3.
        fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
        memory = (proc / "status").read_text().splitlines()
        peak = next(int(line.split()[1]) for line in memory if line.startswith("VmHWM:"))
        return cpu, peak * 1024
    raise RuntimeError("Run this benchmark on Linux or Windows")


@contextmanager
def server_process(args, directory):
    with subprocess.Popen(args, cwd=directory, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()


def startup_line(process, prefix):
    line = process.stdout.readline().decode("ascii", errors="replace").strip()
    if not line.startswith(prefix):
        raise RuntimeError("Expected server startup line beginning with " + prefix)
    return line


class Traffic:
    """Count socket payload from the server's point of view."""

    def __init__(self):
        self.rx = 0
        self.tx = 0

    def send(self, sock, payload):
        sock.sendall(payload)
        self.rx += len(payload)

    def receive(self, sock):
        data = sock.recv(65536)
        self.tx += len(data)
        return data

    def read_until(self, sock, end=None):
        data = bytearray()
        while end is None or end not in data:
            chunk = self.receive(sock)
            if not chunk:
                if end is not None:
                    raise RuntimeError("Server closed before the end of the response")
                break
            data.extend(chunk)
        return bytes(data)

class ReliableUdp:
    """Drive the sequenced lobby protocol on an ordered loopback connection."""

    def __init__(self, peer):
        self.peer = peer
        self.send_seq = 0
        self.recv_seq = 0
        self.exchange(Traffic(), b"\x01N", b"\x01")

    def exchange(self, traffic, payload, end):
        traffic.send(self.peer, bytes((1, self.send_seq)) + payload)
        self.send_seq = (self.send_seq + 1) % 256
        reply = bytearray()
        deadline = time.monotonic() + 5
        while end not in reply:
            if time.monotonic() >= deadline:
                raise RuntimeError("UDP benchmark response did not finish")
            try:
                packet = traffic.receive(self.peer)
            except socket.timeout as error:
                raise RuntimeError(f"Incomplete UDP response ending in {bytes(reply[-120:])!r}") from error
            if len(packet) < 3 or packet[0] != 1:
                continue
            seq = packet[1]
            if seq == self.recv_seq:
                reply.extend(packet[2:])
                self.recv_seq = (seq + 1) % 256
                traffic.send(self.peer, bytes((2, seq)))
            elif (self.recv_seq - seq) % 256 < 128:
                traffic.send(self.peer, bytes((2, seq)))
        return bytes(reply)


def add_iterations(parser):
    parser.add_argument("--iterations", type=int, default=1000, help="requests per workload (default 1000)")


def print_header():
    print("| Workload | Requests | Wall s | CPU s | Peak MiB | Req/s | p50 ms | p95 ms | Rx KiB/s | Tx KiB/s |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|", flush=True)


def measure(process, name, iterations, operation):
    operation(Traffic())
    traffic = Traffic()
    cpu_start, _ = sample_process(process)
    wall_start = time.perf_counter()
    latencies = []
    for _ in range(iterations):
        start = time.perf_counter()
        operation(traffic)
        latencies.append(time.perf_counter() - start)
    wall = time.perf_counter() - wall_start
    cpu_end, peak = sample_process(process)
    p50 = statistics.median(latencies)
    p95 = sorted(latencies)[(95 * iterations + 99) // 100 - 1]
    print(
        f"| {name} | {iterations} | {wall:.3f} | {cpu_end - cpu_start:.3f} | {peak / 2**20:.2f} | "
        f"{iterations / wall:.0f} | {p50 * 1000:.3f} | {p95 * 1000:.3f} | "
        f"{traffic.rx / wall / 1024:.2f} | {traffic.tx / wall / 1024:.2f} |",
        flush=True,
    )

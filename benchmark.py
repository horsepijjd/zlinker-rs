"""Measure the release server's protocol workloads in separate OS processes."""
import ctypes
import json
import os
from pathlib import Path
import subprocess
import socket
import tempfile
import threading
import time

root = Path(__file__).resolve().parent
cases = ("connections rooms listing chat settings moderation-disk announcements "
         "pings timeouts frames saves states directory").split()


def observe(p):
    if os.name == "nt":
        from ctypes import wintypes
        class Counters(ctypes.Structure):
            _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in
                "peak_rss rss peak_paged paged peak_nonpaged nonpaged swap peak_swap".split()]
        handle = wintypes.HANDLE(int(p._handle))
        counters = Counters()
        counters.size = ctypes.sizeof(counters)
        peak = 0
        while p.poll() is None:
            if ctypes.windll.psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.size):
                peak = max(peak, counters.peak_rss)
            time.sleep(.005)
        times = [ctypes.c_ulonglong() for _ in range(4)]
        if not ctypes.windll.kernel32.GetProcessTimes(handle, *(ctypes.byref(t) for t in times)):
            raise ctypes.WinError()
        cpu = (times[2].value + times[3].value) / 10000000
    else:
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = os.WEXITSTATUS(status) if os.WIFEXITED(status) else -1
        cpu = usage.ru_utime + usage.ru_stime
        peak = usage.ru_maxrss * (1 if os.uname().sysname == "Darwin" else 1024)
    return cpu, peak


def measure(exe, case):
    with tempfile.TemporaryFile() as log:
        p = subprocess.Popen([str(exe), "--exact", "room::public::tests::bench::benchmark",
                              "--ignored", "--nocapture"], stdout=log, stderr=subprocess.STDOUT,
                             env=dict(os.environ, ZLINKER_BENCH=case))
        cpu, peak = observe(p)
        log.seek(0)
        output = log.read().decode(errors="replace")
        if p.returncode or not peak:
            raise RuntimeError(output)
        row = next(line.split() for line in output.splitlines() if line.startswith("BENCH "))
        rounds, wall = int(row[2]), float(row[3])
        print("| {} | {} | {:.3f} | {:.3f} | {:.2f} | {:,.0f} |".format(
            case, rounds, wall, cpu, peak / 1048576, rounds / wall), flush=True)


def measure_listing_socket(exe, operator=False):
    # Run the production polling loop. Account CPU and memory to the server alone.
    rounds = 1000
    timings = []
    errors = []
    with tempfile.TemporaryDirectory() as tmp:
        server = subprocess.Popen([str(exe), "--public", "--bind", "127.0.0.1:0", "--control"],
                                  cwd=tmp, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL)
        def workload():
            clients = []
            def receive(sock, marker):
                data = bytearray()
                while marker not in data:
                    part = sock.recv(8192)
                    if not part:
                        raise RuntimeError("server disconnected during benchmark")
                    data.extend(part)
            try:
                port = int(server.stdout.readline().split(b":")[-1].split()[0])
                for i in range(33):
                    client = socket.create_connection(("127.0.0.1", port), timeout=5)
                    clients.append(client)
                    client.sendall(b"ID\xde136 \x01\x01")
                    receive(client, b"/HELP FOR COMMANDS")
                    if i < 32:
                        client.sendall(("\x02P%d>/CREATE GAME%02d\0" % (i, i)).encode())
                        receive(client, ("GAME%02d\0" % i).encode())
                start = time.monotonic()
                for _ in range(rounds):
                    if operator:
                        server.stdin.write(b"roster\nsay /INFO #0\n")
                        server.stdin.flush()
                        users = games = 0
                        while True:
                            line = server.stdout.readline()
                            if not line:
                                raise RuntimeError("console disconnected")
                            users += line.startswith(b"op-user ")
                            games += line.startswith(b"op-game ")
                            if line.startswith(b"op-chat ACCESS "):
                                break
                        if (users, games) != (33, 32):
                            raise RuntimeError("incomplete operator roster")
                    else:
                        for page, last in ((1, 9), (2, 20), (3, 31)):
                            client.sendall(f"\x02OBSERVER>/G {page} R\0".encode("ascii"))
                            receive(client, f"GAME{last:02d}\0".encode("ascii"))
                timings.append(time.monotonic() - start)
            except Exception as exc:
                errors.append(exc)
            finally:
                try:
                    server.stdin.write(b"stop\n")
                    server.stdin.flush()
                except OSError:
                    pass
                for sock in clients:
                    sock.close()
        driver = threading.Thread(target=workload)
        driver.start()
        cpu, peak = observe(server)
        driver.join()
        if errors:
            raise errors[0]
        if server.returncode or not peak:
            raise RuntimeError("public socket benchmark failed")
        wall = timings[0]
        name = "admin-console" if operator else "tcp-listing"
        print("| {} | {} | {:.3f} | {:.3f} | {:.2f} | {:,.0f} |".format(
            name, rounds, wall, cpu, peak / 1048576, rounds / wall))


def measure_master_http(directory):
    import hashlib
    from urllib.request import Request, urlopen
    rounds = 300
    token = os.urandom(32).hex()
    with tempfile.TemporaryDirectory() as temp:
        registry = Path(temp)/"master.json"
        registry.write_text(json.dumps({"BENCH": {"host": "127.0.0.1", "port": 7845,
                            "token_sha256": hashlib.sha256(token.encode()).hexdigest()}}))
        config = Path(temp)/"directory-config.json"
        config.write_text('{"netplay_port": 0}')
        server = subprocess.Popen([str(directory.resolve()),str(registry),"--port","0","--config",str(config)],
                                  stdout=subprocess.PIPE,stderr=subprocess.DEVNULL)
        timings, errors = [], []
        def workload():
            try:
                url=server.stdout.readline().decode().split()[-1]
                rooms="".join("{}\t3\t5\t138n\tANY\tCart {}\n".format(i,i) for i in range(32))
                body=(token+"\n96\n"+rooms).encode()
                start=time.monotonic()
                for _ in range(rounds):
                    with urlopen(Request(url+"/heartbeat",data=body),timeout=4) as response:
                        if response.status!=204: raise RuntimeError("heartbeat rejected")
                    with urlopen(url+"/games",timeout=4) as response:
                        if b"/game/31" not in response.read(): raise RuntimeError("incomplete list")
                timings.append(time.monotonic()-start)
            except Exception as exc:
                errors.append(exc)
            finally:
                server.terminate()
        driver=threading.Thread(target=workload)
        driver.start()
        cpu,peak=observe(server)
        driver.join()
        if errors: raise errors[0]
        wall=timings[0]
        print("| master-http | {} | {:.3f} | {:.3f} | {:.2f} | {:,.0f} |".format(
              rounds,wall,cpu,peak/1048576,rounds/wall))


if __name__ == "__main__":
    build = subprocess.check_output(["cargo", "test", "--offline", "--release", "--no-run",
                                     "--message-format=json"], cwd=str(root))
    exe = next(Path(m["executable"]) for m in map(json.loads, build.splitlines())
               if m.get("executable") and m.get("profile", {}).get("test"))
    print("| Workload | Iterations | Wall s | CPU s | Peak MiB | Iterations/s |")
    print("|---|---:|---:|---:|---:|---:|")
    for name in cases:
        measure(exe, name)
    binaries = subprocess.check_output(["cargo", "build", "--bin", "zlinker-rs", "--release",
                                        "--offline", "--message-format=json"], cwd=str(root))
    server = next(Path(m["executable"]) for m in map(json.loads, binaries.splitlines())
                  if m.get("executable"))
    measure_listing_socket(server)
    measure_listing_socket(server, operator=True)
    binary = "zbattle-ii.exe" if os.name == "nt" else "zbattle-ii"
    override = os.environ.get("ZBATTLE_II_SERVER")
    directory = Path(override) if override else root.parent/"ZBattle-II"/"target/release"/binary
    if override or directory.is_file():
        measure_master_http(directory)

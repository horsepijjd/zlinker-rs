"""Exercise publication from the release binary and both public directory pages."""
import argparse
import hashlib
import json
from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

base = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    name="zlinker-rs.exe" if os.name=="nt" else "zlinker-rs"
    bundled=base/name
    parser.add_argument("--server", type=Path, default=bundled if bundled.is_file() else base/"target/release"/name)
    directory = base.parent/"zbattle-ii"
    if not directory.is_dir():
        directory = base.parent/"ZBattle-II"
    parser.add_argument("--directory",type=Path,default=directory/"zbattle.py")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as td:
        work = Path(td)
        token = os.urandom(32).hex()
        registry = work / "directory.json"
        registry.write_text(json.dumps({"Loopback SNES": {"host": "::1", "port": 7845,
                            "token_sha256": hashlib.sha256(token.encode()).hexdigest()}}))
        master = subprocess.Popen([sys.executable, str(args.directory.resolve()), str(registry), "--port", "0"],
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        server = None
        try:
            url = master.stdout.readline().decode().split()[-1]
            try:
                urlopen(Request(url+"/heartbeat", data=b"unregistered\n1\n"), timeout=3)
                raise AssertionError("unapproved server was published")
            except HTTPError as e:
                assert e.code == 403
            cfg = work/"server.conf"
            cfg.write_text("master_url="+url+"/heartbeat\nmaster_token="+token+"\n")
            exe = args.server.resolve()
            server = subprocess.Popen([str(exe),"--config",str(cfg),"--bind","127.0.0.1:0"],
                                      cwd=td,stdout=subprocess.PIPE)
            port = int(server.stdout.readline().split(b":")[-1].split()[0])
            def wait(page, pattern, present=True):
                deadline = time.monotonic()+12
                while time.monotonic()<deadline:
                    body = urlopen(url+page, timeout=3).read()
                    if (pattern in body)==present:
                        return body
                    time.sleep(.2)
                raise AssertionError((page,pattern))
            with socket.create_connection(("127.0.0.1",port),3) as sock:
                sock.sendall(b"ID\xde136 \x01\x01\x02ALICE>/CREATE CART <TEST>\0\x02ALICE>/CON UDP\0")
                body=wait("/games", b"zsnes://[::1]:7845/game/0/udp")
                assert b"CART &lt;TEST&gt;" in body and b"CART <TEST>" not in body
                assert b"Loopback SNES" in wait("/", b"Online servers")
                sock.sendall(b"\x02ALICE>/PW LOCKED\0")
                wait("/games",b"CART &lt;TEST&gt;",False)
            print("Verified authenticated publication, rejected unknown publisher, escaped names, UDP game links and removal of private rooms.")
        finally:
            for process in (server,master):
                if process:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()

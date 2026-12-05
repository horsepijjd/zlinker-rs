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
    directory_name = "zbattle-ii.exe" if os.name == "nt" else "zbattle-ii"
    parser.add_argument("--directory", type=Path, default=directory/"target/release"/directory_name)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as td:
        work = Path(td)
        token = os.urandom(32).hex()
        registry = work / "directory.json"
        registry.write_text(json.dumps({"Loopback SNES": {"host": "::1", "port": 7845,
                            "token_sha256": hashlib.sha256(token.encode()).hexdigest()}}))
        config = work / "directory-config.json"
        config.write_text(json.dumps({"netplay_port": 0}))
        command = [str(args.directory.resolve())]
        if args.directory.suffix == ".py":
            command.insert(0, sys.executable)
        master = subprocess.Popen([*command, str(registry), "--port", "0", "--config", str(config)],
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        server = None
        try:
            url = master.stdout.readline().decode().split()[-1]
            try:
                urlopen(Request(url+"/heartbeat", data=b"unregistered\n1\n"), timeout=3)
                raise AssertionError("unapproved server was published")
            except HTTPError as e:
                assert e.code == 403
            heartbeat = url+"/heartbeat"
            legacy = token.encode()+b"\n1\n"
            with urlopen(Request(heartbeat, data=legacy), timeout=3) as response:
                assert response.status == 204
            old = json.load(urlopen(url+"/api/v1/servers", timeout=3))[0]
            assert old["users"] == 1 and old["user_limit"] is None and old["total_games"] is None
            try:
                urlopen(Request(heartbeat, data=legacy, headers={"X-ZBattle-Stats": "0 1"}), timeout=3)
                raise AssertionError("invalid capacity accepted")
            except HTTPError as error:
                assert error.code == 400
            cfg = work/"server.conf"
            cfg.write_text("master_url="+url+"/heartbeat\nmaster_token="+token+"\nmax_users=32\n")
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
                assert b"<td>[::1]:7845<td>" in body
                assert b"Loopback SNES" in wait("/servers", b"<td>1/32<td>1")
                sock.sendall(b"\x02ALICE>/PW LOCKED\0")
                wait("/games",b"CART &lt;TEST&gt;",False)
                with urlopen(url+"/api/v1/servers", timeout=3) as response:
                    stats = json.load(response)[0]
                assert stats["waiting"] == 0 and stats["user_limit"] == 32 and stats["total_games"] == 1
            print("Verified authenticated publication, rejected unknown publisher, escaped names, UDP game links and removal of private rooms.")
        finally:
            for process in (server,master):
                if process:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()

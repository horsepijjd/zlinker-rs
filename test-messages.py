"""Verify command aliases and message overrides through the public wire protocol."""
import argparse
import os
from pathlib import Path
import socket
import subprocess
import tempfile

root = Path(__file__).resolve().parent


def until(peer, marker):
    result = bytearray()
    while marker not in result:
        data = peer.recv(4096)
        assert data, (marker, bytes(result))
        result.extend(data)
    return result


def run(exe):
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        cfg = work / "server.conf"
        cfg.write_text("messages=custom.properties\n")
        (work / "custom.properties").write_text(
            "welcome=LOCAL WELCOME\nhelp.s=LOCAL START HELP\n"
            "reply.created=ROOM {1} HAS NUMBER {0}\n"
            "report.creator=HOSTED BY {0}\n"
        )
        with subprocess.Popen([str(exe.resolve()), "--bind", "127.0.0.1:0", "--config", str(cfg)],
                              cwd=folder, stdout=subprocess.PIPE) as server:
            try:
                port = int(server.stdout.readline().split(b":")[-1].split()[0])
                with socket.create_connection(("127.0.0.1", port), 5) as peer:
                    peer.sendall(b"ID\xde138n\x01FTESTER\0")
                    hello = until(peer, b"/HELP FOR COMMANDS\0")
                    assert b"HELLO\0" in hello and b"LOCAL WELCOME\0" in hello

                    def command(text, expect):
                        peer.sendall(b"\2TESTER>" + text + b"\0")
                        return until(peer, expect + b"\0")

                    for form in (b"/HELP S", b"/HELP /S"):
                        command(form, b"LOCAL START HELP")
                    command(b"/HELP /Opengames", b"/O [PAGE] [FIELDS] LIST JOINABLE GAMES.")
                    command(b"/CREATE FIXTURE", b"\x38J")
                    for form in (b"/HELP S", b"/HELP /S"):
                        command(form, b"LOCAL START HELP")
                    for form in (b"/G ZR", b"/GAMES ZR"):
                        command(form, b"#0 FIXTURE")
                    for form in (b"/O", b"/OPENGAMES"):
                        command(form, b"NO MATCHING GAMES")
                    report = command(b"/GAMEINFO", b"HOSTED BY TESTER")
                    assert b"ROOM FIXTURE HAS NUMBER" not in report
            finally:
                server.kill()
    print("Verified welcome, help inside and outside a room, both aliases and dynamic overrides.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    name = "zlinker-rs.exe" if os.name == "nt" else "zlinker-rs"
    bundled = root / name
    parser.add_argument("--server", type=Path, default=bundled if bundled.is_file() else root / "target/release" / name)
    run(parser.parse_args().server)

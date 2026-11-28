"""Check ZLinker size rotation, gzip, retention and log filtering with a TCP client."""
import argparse
import gzip
import os
from pathlib import Path
import socket
import subprocess
import tempfile


def run(executable):
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        config, log_config = work/"zlinker.conf", work/"logging.conf"
        config.write_text("logging=logging.conf\n", encoding="utf-8")
        log_config.write_text("file=logs/zlinker.log\nconsole=false\nchat=true\n"
                              "rotate_bytes=180\nkeep_files=3\nkeep_days=1\n", encoding="utf-8")
        logs = work/"logs"
        logs.mkdir()
        expired = logs/"zlinker.log.1.0.gz"
        unrelated = logs/"other.log.1.0.gz"
        expired.write_bytes(b"old archive")
        unrelated.write_bytes(b"keep this file")

        with subprocess.Popen([str(executable.resolve()), "--config", str(config), "--control", "--bind", "127.0.0.1:0"],
                              cwd=directory, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as server:
            try:
                port = int(server.stdout.readline().split(b":")[-1].split()[0])
                with socket.create_connection(("127.0.0.1", port), 5) as client:
                    client.sendall(b"ID\xde138n\x01FPLAYER\0")
                    for i in range(12):
                        client.sendall(b"\2>/CREATE ROOM\0\2>/PW LOG_PASSWORD_SENTINEL\0\2>/L\0")
                    client.sendall(b"\2>VISIBLE CHAT SENTINEL\0\2>/MYIP\0")
                    reply = bytearray()
                    while b"YOUR IP" not in reply:
                        chunk = client.recv(4096)
                        assert chunk, reply
                        reply.extend(chunk)
                    server.stdin.write(b"stop\n")
                    server.stdin.flush()
                    _, errors = server.communicate(timeout=45)
                    assert server.returncode == 0 and b"ZLinker logging:" not in errors, errors
            finally:
                if server.poll() is None:
                    server.kill()

        archives = sorted(logs.glob("zlinker.log.*.gz"))
        assert len(archives) == 3 and not expired.exists() and unrelated.read_bytes() == b"keep this file"
        assert not list(logs.glob("*.part")) and len(list(logs.glob("zlinker.log.*"))) == 3
        text = b"".join(gzip.decompress(path.read_bytes()) for path in archives)+(logs/"zlinker.log").read_bytes()
        assert b"VISIBLE CHAT SENTINEL" in text and b"server stopped by operator" in text
        assert b"LOG_PASSWORD_SENTINEL" not in text
    print("Verified compressed log archives, age and count retention, chat opt-in and password filtering.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    exe = "zlinker-rs.exe" if os.name == "nt" else "zlinker-rs"
    parser.add_argument("--server", type=Path, default=Path(__file__).parent/"target/release"/exe)
    run(parser.parse_args().server)

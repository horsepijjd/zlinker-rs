"""Test same-port TLS, plaintext compatibility, and forced encryption."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile


@contextmanager
def server(executable, folder, config, env=None, private=False):
    with subprocess.Popen(
        [str(executable), "--bind", "127.0.0.1:0", "--crypto-config", str(config)]
        + (["--private"] if private else []),
        cwd=folder, env=env, stdout=subprocess.PIPE, text=True,
    ) as process:
        try:
            first = process.stdout.readline()
            assert first.startswith("ZLinker listening on 127.0.0.1:"), first
            yield int(first.split(":")[1].split()[0])
        finally:
            process.terminate()


def enter(peer, nick):
    peer.sendall(b"ID\xde138n\x01F" + nick + b"\0")
    received = bytearray()
    while b"/HELP FOR COMMANDS\0" not in received:
        part = peer.recv(4096)
        assert part, received
        received.extend(part)


def recv_exact(peer, size):
    buf = bytearray()
    while len(buf) < size:
        data = peer.recv(size - len(buf))
        assert data, buf
        buf.extend(data)
    return bytes(buf)


class SplitPeer:
    def __init__(self, tcp, gameplay):
        self.tcp = tcp
        self.gameplay = gameplay

    @classmethod
    @contextmanager
    def connect(cls, addr, trust):
        with socket.create_connection(addr, 5) as socket_control:
            with trust.wrap_socket(socket_control, server_hostname="localhost") as control:
                request = b"\x7eZNDATA1"
                control.sendall(request[:2])
                control.sendall(request[2:])
                offer = recv_exact(control, 40)
                assert offer.startswith(request)
                with socket.create_connection(addr, 5) as wrong:
                    wrong.sendall(b"\x7fZNGAME1" + bytes(32))
                    assert wrong.recv(1) == b""
                with socket.create_connection(addr, 5) as gameplay:
                    assert gameplay.getsockname()[1] != control.getsockname()[1]
                    gameplay.sendall(b"\x7fZNGAME1" + offer[8:])
                    assert recv_exact(control, 1) == b"\1"
                    with socket.create_connection(addr, 5) as replay:
                        replay.sendall(b"\x7fZNGAME1" + offer[8:])
                        assert replay.recv(1) == b""
                    yield cls(control, gameplay)

    def control(self, payload):
        self.tcp.sendall(b"\0" + len(payload).to_bytes(2, "little") + payload)

    def frame(self, payload):
        self.tcp.sendall(b"\1" + len(payload).to_bytes(2, "little") + payload[:1])
        self.gameplay.sendall(payload[1:2])
        self.gameplay.sendall(payload[2:])

    def records_until(self, marker):
        data = bytearray()
        while marker not in data:
            tag = recv_exact(self.tcp, 3)
            assert tag[0] == 0, tag
            data.extend(recv_exact(self.tcp, int.from_bytes(tag[1:], "little")))
        return bytes(data)

    def receive_frame(self):
        tag = recv_exact(self.tcp, 3)
        assert tag[0] == 1, tag
        flags = recv_exact(self.tcp, 1)
        return flags + recv_exact(self.gameplay, int.from_bytes(tag[1:], "little") - 1)


def check_tcp_data(executable, folder, config, trust):
    config.write_text("mode=data\nforce=true\nshow_user_encryption=true\n"
                      "certificate=server.pem\nprivate_key=server.key\n", encoding="ascii")
    with server(executable, folder, config) as port:
        addr = ("127.0.0.1", port)
        with socket.create_connection(addr, 5) as raw:
            with trust.wrap_socket(raw, server_hostname="localhost") as all_peer:
                all_peer.sendall(b"ID\xde138n\x01F")
                assert all_peer.recv(256) == b""
        with SplitPeer.connect(addr, trust) as peer:
            peer.control(b"ID\xde138n\x01FPLAYER\0")
            peer.records_until(b"/HELP FOR COMMANDS\0")
            peer.control(b"\x02PLAYER>/INFO PLAYER\0")
            peer.records_until(b"ENCRYPTION DATA TLS 1.3")
    with server(executable, folder, config, private=True) as port:
        addr = ("127.0.0.1", port)
        with SplitPeer.connect(addr, trust) as first, SplitPeer.connect(addr, trust) as second:
            first.control(b"ID\xde138n\x01F")
            first.records_until(b"\xde138n")
            second.control(b"ID\xde138n\x01F")
            second.records_until(b"\xde138n")
            for peer in (first, second):
                peer.control(bytes([30, 230, 4, 8]))
            for peer in (first, second):
                peer.records_until(bytes([230, 4, 8]))
            for peer in (first, second):
                peer.control(b"\xe5")
            for peer in (first, second):
                peer.records_until(b"\xe5")
            first.control(b"\x04FIRST>HELLO\0")
            first.frame(b"\x02\x03\xaa\xbb\xcc")
            second.frame(b"\x02\x06\x11\x22\x33")
            assert b"FIRST>HELLO" in second.records_until(b"FIRST>HELLO\0")
            assert first.receive_frame() == b"\x02\x06\x11\x22\x33"
            assert second.receive_frame() == b"\x02\x03\xaa\xbb\xcc"


def run(executable, openssl, dtls_client):
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        key = folder / "server.key"
        certificate = folder / "server.pem"
        config = folder / "crypto.conf"
        subprocess.run(
            [openssl, "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
             "-nodes", "-days", "1", "-subj", "/CN=localhost", "-addext",
             "subjectAltName=DNS:localhost", "-keyout", str(key), "-out", str(certificate)],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20,
        )
        trust = ssl.create_default_context(cafile=str(certificate))
        for force in ("false", "true"):
            config.write_text(
                f"mode=all\nforce={force}\nshow_user_encryption=true\n"
                "certificate=server.pem\nprivate_key=server.key\n"
                "preferred_ciphers=TLS13_AES_256_GCM_SHA384\n",
                encoding="ascii",
            )
            with server(executable, folder, config) as port:
                addr = ("127.0.0.1", port)
                with socket.create_connection(addr, 5) as plain:
                    if force == "false":
                        enter(plain, b"LEGACY")
                    else:
                        plain.sendall(b"ID\xde138n\x01FLEGACY\0")
                        try:
                            assert plain.recv(256) == b""
                        except ConnectionResetError:
                            pass
                with socket.create_connection(addr, 5) as raw:
                    with trust.wrap_socket(raw, server_hostname="localhost") as tls:
                        assert tls.version() == "TLSv1.3"
                        assert tls.cipher()[0] == "TLS_AES_256_GCM_SHA384"
                        enter(tls, b"SECURE")
                # Explicitly cap the client at TLS 1.2 to check the server's floor.
                legacy_tls = ssl.create_default_context(cafile=str(certificate))
                legacy_tls.maximum_version = ssl.TLSVersion.TLSv1_2
                with socket.create_connection(addr, 5) as raw:
                    try:
                        with legacy_tls.wrap_socket(raw, server_hostname="localhost"):
                            raise AssertionError("netplay server accepted TLS 1.2")
                    except (ssl.SSLError, ConnectionResetError):
                        pass
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                    udp.settimeout(0.4)
                    udp.sendto(b"\1\0\1N", addr)
                    if force == "false":
                        assert udp.recv(32) == b"\2\0"
                    else:
                        try:
                            raise AssertionError(f"forced server answered plaintext UDP: {udp.recv(32)!r}")
                        except socket.timeout:
                            pass
                if dtls_client:
                    (folder / "ZNET.CFG").write_text("ZNET1 1 1 0 0" + " 0" * 9 + "\n")
                    subprocess.run([str(dtls_client), str(port)], cwd=folder, check=True, timeout=12)
        if dtls_client:
            config.write_text(
                "mode=data\nforce=true\ncertificate=server.pem\nprivate_key=server.key\n",
                encoding="ascii",
            )
            with server(executable, folder, config) as port:
                (folder / "ZNET.CFG").write_text("ZNET1 2 1 0 0" + " 0" * 9 + "\n")
                output = subprocess.check_output([str(dtls_client), str(port)], cwd=folder, timeout=12)
                assert b"DATA - DTLS 1.3" in output
        check_tcp_data(executable, folder, config, trust)
    print("Verified TLS 1.3 policy, TCP Data pairing and frame delivery, and legacy TCP/UDP on a shared port.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openssl", default="openssl")
    parser.add_argument("--dtls-client", type=Path)
    parser.add_argument("--server", type=Path, default=Path("target/release") /
                        ("zlinker-rs.exe" if os.name == "nt" else "zlinker-rs"))
    args = parser.parse_args()
    run(args.server.resolve(), args.openssl, args.dtls_client and args.dtls_client.resolve())

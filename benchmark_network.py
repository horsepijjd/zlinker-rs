"""Benchmark real TCP and UDP clients against the production ZLinker lobby."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import socket
import tempfile

from benchmark_metrics import ReliableUdp, Traffic, add_iterations, measure, print_header, server_process, startup_line


ROOT = Path(__file__).resolve().parent
GAME_COUNT = 32
HELLO = b"ID\xde136 \x01\x01"
WELCOME = b"/HELP FOR COMMANDS"
# Lobby reports reserve one of the first page's eleven rows for the heading.
PAGES = [(1, 9), (2, 20), (3, 31)]


def benchmark(exe, iterations):
    with tempfile.TemporaryDirectory() as folder, ExitStack() as stack:
        child = stack.enter_context(server_process(
            [str(exe), "--public", "--bind", "127.0.0.1:0"], folder
        ))
        line = startup_line(child, "ZLinker listening on")
        address = ("127.0.0.1", int(line.split()[3].rsplit(":", 1)[1]))
        warmup = Traffic()
        for i in range(GAME_COUNT):
            host = stack.enter_context(socket.create_connection(address, timeout=5))
            warmup.send(host, HELLO)
            warmup.read_until(host, WELCOME)
            warmup.send(host, f"\x02P{i}>/CREATE GAME{i:02d}\0".encode("ascii"))
            warmup.read_until(host, f"GAME{i:02d}\0".encode("ascii"))
        tcp = stack.enter_context(socket.create_connection(address, timeout=5))
        warmup.send(tcp, HELLO)
        warmup.read_until(tcp, WELCOME)
        def tcp_list(traffic):
            for page, last_game in PAGES:
                traffic.send(tcp, f"\x02BENCHTCP>/G {page} R\0".encode("ascii"))
                traffic.read_until(tcp, f"GAME{last_game:02d}\0".encode("ascii"))

        print_header()
        measure(child, "native TCP room list", iterations, tcp_list)

        udp_peer = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
        udp_peer.settimeout(5)
        udp_peer.connect(address)
        udp = ReliableUdp(udp_peer)
        udp.exchange(warmup, HELLO, WELCOME)

        def udp_list(traffic):
            for page, last_game in PAGES:
                udp.exchange(traffic, f"\x02BENCHUDP>/G {page} R\0".encode("ascii"),
                             f"GAME{last_game:02d}\0".encode("ascii"))

        measure(child, "native UDP room list", iterations, udp_list)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    default = ROOT / "target" / "release" / ("zlinker-rs.exe" if os.name == "nt" else "zlinker-rs")
    parser.add_argument("--server", type=Path, default=default)
    add_iterations(parser)
    args = parser.parse_args()
    if args.iterations < 1:
        parser.error("--iterations must be positive")
    benchmark(args.server.resolve(strict=True), args.iterations)


if __name__ == "__main__":
    main()

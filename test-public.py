"""Check native 1.38N identity/ping and stale TCP cleanup over real loopback sockets."""
import argparse
from pathlib import Path
import os
import shutil
import socket
import subprocess
import tempfile
import time

base = Path(__file__).resolve().parent
emulator = Path(os.environ.get("ZSNES_N_DIR", base.parent if (base.parent/"zsnes-1.36").is_dir()
                              else base.parent/"ZSNES-N"))


def command(sock, text):
    sock.sendall(b'\x02OBS>' + text.encode('ascii') + b'\0')


def until(sock, pattern):
    data = bytearray()
    while pattern not in data:
        part = sock.recv(1)
        if not part:
            raise AssertionError("unexpected EOF before " + repr(pattern))
        data.extend(part)
    return bytes(data)


def closed(sock):
    sock.settimeout(2)
    try:
        while sock.recv(8192):
            pass
    except ConnectionResetError:
        pass


def native_host(directory, client_exe, capability):
    work = directory / ('direct-' + capability.decode())
    work.mkdir()
    exe = work / 'host.exe'
    shutil.copyfile(client_exe, exe)
    shutil.copyfile(str(emulator/'zsnes-1.36N'/'zguicfgw.dat'), str(work/'zguicfgw.dat'))
    with socket.socket() as reserve:
        reserve.bind(('127.0.0.1',0))
        port=reserve.getsockname()[1]
    host=subprocess.Popen([str(exe),'/TSCN2','HOST',str(work)],cwd=str(work),
                          env=dict(os.environ,ZSNES_NETPLAY_TEST_PORT=str(port)))
    try:
        end=time.monotonic()+12
        while True:
            try:
                peer=socket.create_connection(('127.0.0.1',port),1)
                break
            except OSError:
                if time.monotonic()>end: raise
                time.sleep(.1)
        with peer:
            peer.settimeout(5)
            data=until(peer,b'138n\x01F')
            assert b'ZSNES\0ID\xde' in data
            time.sleep(.14)
            peer.sendall(b'ID\xde138n\x01' + capability)
            until(peer,b'\x14')
            delay_byte = peer.recv(1)
            assert delay_byte, "native host closed before sending its delay"
            delay = delay_byte[0]
            low, high = (8, 15) if capability == b'F' else (4, 8)
            assert low <= delay <= high, (capability, delay)
            print('Verified direct host ZSNES greeting and native latency selection after a delayed handshake.')
    finally:
        host.kill()
        host.wait()


def native_udp_host(directory, client_exe):
    work = directory/'direct-udp'
    work.mkdir()
    exe = work/'host.exe'
    shutil.copyfile(client_exe, exe)
    shutil.copyfile(str(emulator/'zsnes-1.36N'/'zguicfgw.dat'),str(work/'zguicfgw.dat'))
    with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as temporary:
        temporary.bind(('127.0.0.1',0))
        port=temporary.getsockname()[1]
    host=subprocess.Popen([str(exe),'/USCN2','HOST',str(work)],cwd=str(work),
                          env=dict(os.environ,ZSNES_NETPLAY_TEST_PORT=str(port)))
    try:
        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as peer:
            address=('127.0.0.1',port)
            peer.bind(('127.0.0.1',0))
            peer.settimeout(.25)
            deadline=time.monotonic()+12
            seen={}
            while time.monotonic()<deadline:
                if not seen: peer.sendto(b'\1\0\1N',address)
                try:
                    packet,source=peer.recvfrom(2100)
                except (socket.timeout,ConnectionResetError):
                    continue
                assert source==address, (source,address)
                if packet[0]!=1: continue
                peer.sendto(bytes([2,packet[1]]),address)
                seen[packet[1]]=packet[2:]
                if b'ZSNES\0ID\xde138n' in b''.join(seen[k] for k in sorted(seen)):
                    break
            else: raise AssertionError("missing direct UDP host greeting")
            print('Verified native UDP host greets and acknowledges the client from its advertised port.')
    finally:
        host.kill()
        host.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--client', type=Path, default=emulator/'zsnes-1.38N'/'zsnes138n.exe')
    bundled = base/'zlinker-rs.exe'
    parser.add_argument('--server', type=Path, default=bundled if bundled.is_file() else base/'target/release/zlinker-rs.exe')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        cfg = directory / 'server.conf'
        cfg.write_text('admin=127.0.0.2\nping_seconds=1\ntimeout_seconds=3\nidle_seconds=5\n')
        server = subprocess.Popen([str(args.server.resolve()), '--bind', '127.0.0.1:0',
                                   '--config', str(cfg)], cwd=tmp, stdout=subprocess.PIPE)
        clients = []
        sockets = []
        try:
            addr = ('127.0.0.1', int(server.stdout.readline().split(b':')[-1].split()[0]))
            for nick, protocol in [('NATIVE', 'T'), ('NATIVEUDP', 'U')]:
                work = directory / nick
                work.mkdir()
                exe = work/'client.exe'
                shutil.copy2(args.client, exe)
                env = dict(os.environ, ZSNES_NETPLAY_TEST_PORT=str(addr[1]))
                clients.append(subprocess.Popen([str(exe), '/'+protocol+'CCN2', nick, str(work),
                                                 '127.0.0.1'], cwd=str(work), env=env))
            def connect(hello):
                s = socket.create_connection(addr, 3)
                sockets.append(s)
                s.settimeout(3)
                s.sendall(hello)
                until(s, b'/HELP FOR COMMANDS')
                return s
            observer = connect(b'ID\xde136 \x01\x01')
            idle = connect(b'ID\xde142 \x01\x01')
            silent = connect(b'ID\xde138n\x01N')
            silent.sendall(b'SILENT\0')
            deadline = time.monotonic()+15
            found = set()
            import re
            while time.monotonic()<deadline and len(found)<2:
                for name in ('NATIVE', 'NATIVEUDP'):
                    command(observer,'/INFO '+name)
                    command(observer,'/INFO OBS')
                    response=until(observer,b'OBS 1.36 TCP')
                    if re.search(name.encode()+rb' 1\.38n (?:TCP|UDP) [0-9]+ MS',response):
                        found.add(name)
                time.sleep(.2)
            assert len(found)==2, ('missing native ping', found)
            for _ in range(7):
                command(observer,'/INFO OBS')
                until(observer,b'OBS 1.36 TCP')
                time.sleep(1)
            closed(silent)
            closed(idle)
            for name in found:
                command(observer,'/INFO '+name)
                assert b'MS' in until(observer,b'MS')
            moderator=socket.create_connection(addr,3,source_address=('127.0.0.2',0))
            sockets.append(moderator)
            moderator.sendall(b'ID\xde136 \x01\x01')
            until(moderator,b'/HELP FOR COMMANDS')
            command(moderator,'/NICK ADMIN')
            command(moderator,'/BAN NATIVE 1M')
            assert b'!BANNED FROM SERVER\0' in until(observer,b'BANNED FROM SERVER\0')
            with socket.create_connection(addr,3) as rejected:
                assert until(rejected,b'\0')==b'!BANNED FROM SERVER\0'
            with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as udp:
                udp.bind(('127.0.0.1',0))
                udp.settimeout(3)
                udp.sendto(b'\x01\0\x01N',addr)
                assert udp.recv(100)==b'\x18NBANNED FROM SERVER\0'
            print('Verified active ban notice and TCP/UDP connection rejection reasons.')
            native_host(directory, args.client, b'N')
            native_host(directory, args.client, b'F')
            native_udp_host(directory, args.client)
            print('Native TCP and UDP clients identified themselves and stayed responsive; missing N pong and idle stock sessions expired.')
        finally:
            for s in sockets:
                s.close()
            for p in clients+[server]:
                p.kill()
                p.wait()


if __name__ == '__main__':
    main()

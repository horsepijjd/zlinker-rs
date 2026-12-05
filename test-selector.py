"""Exercise the released Windows selector and zsnes:// links on IPv6 loopback."""
import argparse
import ctypes
from ctypes import wintypes
from pathlib import Path
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import zlib

base = Path(__file__).resolve().parent
default_server = base/"zlinker-rs.exe"
if not default_server.is_file():
    default_server = base/"target/release/zlinker-rs.exe"
emulator = Path(os.environ.get("ZSNES_N_DIR", base.parent if (base.parent/"zsnes-1.36").is_dir()
                              else base.parent/"ZSNES-N"))
ui = ctypes.windll.user32
def send(h, message, wparam, lparam):
    result = wintypes.LPARAM()
    if not ui.SendMessageTimeoutW(h, message, wparam, lparam, 2, 3000, ctypes.byref(result)):
        raise AssertionError("emulator did not process message {} at {}".format(hex(message), hex(lparam)))
    return result.value


def capture(h):
    """Read the emulator client area as top-down, 32-bit BGR pixels."""
    rect = wintypes.RECT()
    ui.GetClientRect(h, ctypes.byref(rect))
    width, height = rect.right, rect.bottom
    if not width or not height:
        return 0, 0, b""
    gdi = ctypes.windll.gdi32
    src = ui.GetDC(h)
    dc = gdi.CreateCompatibleDC(src)
    bmp = gdi.CreateCompatibleBitmap(src, width, height)
    old = gdi.SelectObject(dc, bmp)
    try:
        gdi.BitBlt(dc, 0, 0, width, height, src, 0, 0, 0xcc0020)
        gdi.SelectObject(dc, old)
        info = ctypes.create_string_buffer(40)
        struct.pack_into("<IiiHH", info, 0, 40, width, -height, 1, 32)
        pixels = (ctypes.c_uint32 * (width * height))()
        gdi.GetDIBits(dc, bmp, 0, height, pixels, info, 0)
        return width, height, pixels
    finally:
        gdi.DeleteObject(bmp)
        gdi.DeleteDC(dc)
        ui.ReleaseDC(h, src)


def screen(h):
    """Sample the client area at logical 256 by 224 coordinates."""
    width, height, pixels = capture(h)
    if not pixels:
        return lambda x, y: 0
    return lambda x, y: pixels[(y*height//224)*width + x*width//256]


def screenshot(folder, name, h):
    if folder is None:
        return
    width, height, pixels = capture(h)
    assert width and height, "missing client area for " + name
    folder.mkdir(parents=True, exist_ok=True)
    bgr = bytes(pixels)
    rgb = bytearray(width*height*3)
    rgb[0::3], rgb[1::3], rgb[2::3] = bgr[2::4], bgr[1::4], bgr[0::4]
    stride = width*3
    rows = b"".join(b"\0"+rgb[i:i+stride] for i in range(0,len(rgb),stride))
    def chunk(kind, data):
        return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data))
    header = struct.pack(">IIBBBBB",width,height,8,2,0,0,0)
    (folder/(name+".png")).write_bytes(b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",header)
                                          +chunk(b"IDAT",zlib.compress(rows))+chunk(b"IEND",b""))


def font():
    import re
    src = emulator/"zsnes-1.36"/"src"
    glyphs = (src/"gui"/"gui.asm").read_text(encoding="latin1").split("NEWSYM GUIFontData",1)[1]
    bits = [0]*5 + [int(s,2)>>3 for s in re.findall(r"^\s*db ([01]{8})b",glyphs,re.M)]
    table = (src/"video"/"procvid.asm").read_text(encoding="latin1").split("NEWSYM ASCII2Font",1)[1]
    indices = [int(s,16) for s in re.findall(r"([0-9A-F]{2})h",table.split("NEWSYM",1)[0])]
    return {tuple(bits[5*indices[c]:5*indices[c]+5]):chr(c) for c in range(32,96)}


GLYPHS = font()


def read_line(pixel, x, y, chars=32):
    result=[]
    for i in range(chars):
        pos=x+6*i
        rows=tuple(sum((pixel(pos+j,y+k)!=pixel(pos+5,y+k)) << (4-j) for j in range(5)) for k in range(5))
        result.append(GLYPHS.get(rows,"?"))
    return "".join(result).rstrip()


def matches(h, x, y, text):
    pixel = screen(h)
    shapes = {v:k for k,v in GLYPHS.items()}
    masks = [shapes[ch] for ch in text]
    fg = next(pixel(x+6*i+j,y+k) for i,m in enumerate(masks)
              for k in range(5) for j in range(5) if m[k] & (16 >> j))
    return all((pixel(x+6*i+j,y+k)==fg) == bool(m[k] & (16 >> j))
               for i,m in enumerate(masks) for k in range(5) for j in range(5))


def click(h,x,y):
    pt=y*65536+x
    for press in (0,1,0):
        send(h,0x8089,press,pt)
        time.sleep(.100)


def type_text(h,text):
    for c in text:
        vk = {"/":191, " ":32}.get(c,ord(c))
        send(h,0x100,vk,0)
        time.sleep(.028)


def type_line(h,text):
    type_text(h,text)
    send(h,0x100,13,0)


def wait(fn, description, timeout=15):
    end = time.monotonic()+timeout
    while time.monotonic()<end:
        result = fn()
        if result:
            return result
        time.sleep(.08)
    raise AssertionError(description)


def query(sock, nick, command, marker):
    sock.sendall(b"\2"+nick+b">"+command+b"\0")
    data = bytearray()
    while marker not in data:
        part = sock.recv(8192)
        if not part:
            raise AssertionError("server closed before "+repr(marker))
        data.extend(part)
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path, nargs="?", default=emulator/"zsnes-1.38N"/"zsnes138n.exe")
    parser.add_argument("--server", type=Path, default=default_server)
    parser.add_argument("--screenshots", type=Path)
    options = parser.parse_args()
    def capture_case(name, h):
        screenshot(options.screenshots,name,h)

    def toggle_old_ui(h):
        click(h,208,8); click(h,206,31)
        wait(lambda:matches(h,147,87,"OLD NETPLAY UI"),"missing UI preference")
        click(h,138,86); click(h,242,25)

    def wait_for_nickname(h):
        wait(lambda:matches(h,7,22,"CHANGE NICKNAME"),"missing nickname prompt")
        assert matches(h,12,36,"YOU NEED TO CHANGE YOUR NICKNAME.")
        assert matches(h,12,49,"NEW NICK:")
        assert not matches(h,12,90,"GAME"), "nickname prompt showed game list"

    with tempfile.TemporaryDirectory() as td:
        work = Path(td)
        cfg = work/"server.conf"
        cfg.write_text("ready=false\nmotd=FRIDAY NIGHT\ntimeout_seconds=300\nmodes=normal,chat,tcp\n")
        server = subprocess.Popen([str(options.server.resolve()),"--bind","[::1]:0","--config",str(cfg)],
                                  stdout=subprocess.PIPE,cwd=td)
        clients, sockets = [], []
        def native(args, solo=False):
            path=work/("player"+str(len(clients)))
            path.mkdir()
            exe=path/"client.exe"
            shutil.copyfile(options.client, exe)
            (path/"zsnesw.cfg").write_text("VideoModeWin = 3\n")
            env=dict(os.environ, ZSNES_TEST_GUI_MOUSE="1")
            if solo:
                # Return through the normal netplay menu barrier after 90 input samples.
                args[2] = str(path)
                rom = bytearray(32768)
                rom[:11] = bytes.fromhex("78 18 FB E2 20 A9 81 8D 00 42 CB")
                rom[11:13] = b"\x80\xfd"
                rom[0x100] = 0x40
                rom[0x7fc0:0x7fd5] = b"PUBLIC LOBBY PAD TEST"
                rom[0x7fd5:0x7fdc] = bytes.fromhex("20 00 05 00 01 00 00")
                rom[0x7fdc:0x7fe0] = bytes.fromhex("FF FF 00 00")
                rom[0x7fea:0x7fec] = rom[0x7ffe:] = bytes.fromhex("00 81")
                rom[0x7ffc:0x7ffe] = bytes.fromhex("00 80")
                (path/"sync.sfc").write_bytes(rom)
                (path/"input.bin").write_bytes(bytes(180))
                env.update(ZSNES_NETPLAY_TEST_INPUT=str(path/"input.bin"),
                           ZSNES_NETPLAY_TEST_ROOM="LOAD", ZSNES_NETPLAY_TEST_PLAYERS="1",
                           ZSNES_NETPLAY_TEST_MENU="1")
            if not args[0].startswith("zsnes://"): env["ZSNES_NETPLAY_TEST_PORT"]=str(port)
            p=subprocess.Popen([str(exe)]+args,cwd=str(path),env=env)
            clients.append(p)
            return p
        def selector(p):
            result=[]
            @ctypes.WINFUNCTYPE(wintypes.BOOL,wintypes.HWND,wintypes.LPARAM)
            def visit(h,_):
                pid=wintypes.DWORD()
                ui.GetWindowThreadProcessId(h,ctypes.byref(pid))
                name=ctypes.create_unicode_buffer(64)
                ui.GetClassNameW(h,name,64)
                if pid.value==p.pid and ui.IsWindowVisible(h):
                    assert name.value!="ZSNES138Lobby", "external lobby window appeared"
                    result.append(h)
                return True
            ui.EnumWindows(visit,0)
            return result[0] if result else 0
        try:
            port=int(server.stdout.readline().rsplit(b":",1)[1].split()[0])
            name=b"LONG GAME NAME THAT DOES NOT FIT THE FIXED WIDTH COLUMN"
            for i in range(10):
                s=socket.create_connection(("::1",port),3)
                sockets.append(s)
                nick=b"HOST"+str(i).encode()
                s.sendall(b"ID\xde138n\x01N"+nick+b"\0")
                query(s,nick,b"/CREATE "+(name if i==9 else nick),b"CREATED #")
            observer=sockets[0]
            p=native(["/TCCN2","HOST0",td,"::1"])
            h=wait(lambda:selector(p),"duplicate nickname client did not open")
            wait_for_nickname(h)
            capture_case("selector-change-nickname",h)
            type_line(h,"HOST1")
            wait(lambda:matches(h,12,36,"NICKNAME UNAVAILABLE. TRY AGAIN."),
                 "missing nickname retry after pressing Enter")
            toggle_old_ui(h)
            wait(lambda:matches(h,7,22,"CONNECTED TO [::1]:"+str(port)),
                 "old UI showed the nickname prompt")
            type_line(h,"/NICK HOST2")
            toggle_old_ui(h)
            wait(lambda:matches(h,12,36,"NICKNAME UNAVAILABLE. TRY AGAIN."),
                 "new UI lost nickname restriction after toggling")
            type_text(h,"RENAME")
            click(h,36,68)
            wait(lambda:matches(h,12,90,"GAME"),"Change button did not admit the client")
            p.kill(); p.wait()
            for mode in ("enter","double-click","button"):
                host = "0000:0000:0000:0000:0000:0000:0000:0001" if mode=="button" else "::1"
                p=native(["/TCCN2","PLAYER",td,host])
                h=wait(lambda:selector(p),"native selector did not open")
                x,y=5,20
                def at(dx,dy,chars=32):
                    return read_line(screen(h),x+dx,y+dy,chars)
                def in_lobby_view():
                    return at(7,70,4) == "GAME"
                wait(in_lobby_view, "native game selector")
                def title(width):
                    address = "["+host+"]"
                    suffix = ":"+str(port)
                    room = width-len("CONNECTED TO ")-len(suffix)
                    if len(address)>room:
                        address = address[:room-4]+"...]"
                    return "CONNECTED TO "+address+suffix
                assert matches(h, x+2, y+2, title(38))
                wait(lambda:at(7,80).startswith("HOST0"),"first room should begin with the game name")
                assert not matches(h, x+17, y+185, "1"), "controller displayed before a ROM was loaded"
                wait(lambda:matches(h,x+8,y+59,"_"), "missing lobby caret")
                wait(lambda:not matches(h,x+8,y+59,"_"), "lobby caret did not blink")
                pixels=screen(h)
                assert any("FRIDAY NIGHT" in read_line(pixels,x+7,y+15+8*j) for j in range(5))
                type_line(h,"/MYIP")
                def chat_lines():
                    pixels=screen(h)
                    return [read_line(pixels,x+7,y+15+8*j) for j in range(5)]
                wait(lambda:any("YOUR IP" in row for row in chat_lines()),"chat Enter did not send")
                assert not any("/MYIP" in row or "GAMES:" in row for row in chat_lines())
                for num in range(8):
                    observer.sendall(b"\2HOST0>/MSG PLAYER LINE"+str(num).encode()+b"\0")
                wait(lambda:any("LINE7" in row for row in chat_lines()),"missing lobby messages")
                click(h,x+234,y+17)
                wait(lambda:all("LINE7" not in row for row in chat_lines()),"chat did not scroll up")
                click(h,x+234,y+49)
                wait(lambda:any("LINE7" in row for row in chat_lines()),"chat did not scroll down")
                capture_case("selector-chat-"+mode,h)
                # Toggling during a legacy caret blink used to write to address zero.
                for attempt in range(3):
                    for old_ui in (True, False):
                        toggle_old_ui(h)
                        if old_ui:
                            wait(lambda:not in_lobby_view(),"old UI did not activate")
                            assert matches(h,x+2,y+2,title(29))
                            assert not matches(h,x+6,y+130,"PLAYER SELECT")
                            type_line(h,"/MYIP")
                            time.sleep(.08 * attempt)
                            if attempt==0: capture_case("selector-legacy-"+mode,h)
                        else:
                            wait(lambda:in_lobby_view(),"new UI did not activate")
                # Scroll the native game list by dragging its thumb to the bottom.
                send(h,0x8089,1,(y+90)*65536+x+234)
                time.sleep(.12)
                send(h,0x8089,1,(y+116)*65536+x+234)
                time.sleep(.12)
                send(h,0x8089,0,(y+116)*65536+x+234)
                wait(lambda:"LONG GAME" in at(7,120),"dragging the game list scrollbar failed")
                capture_case("selector-scrolled-"+mode,h)
                click(h,x+15,y+120)
                send(h,0x8089,0,15*65536+5)
                wait(lambda:"CREATOR HOST9" in at(7,148),"game details not loaded")
                assert at(7,132,37).ljust(37)+at(7,140,37)==name.decode(), (at(7,132,37),at(7,140,37))
                assert "1.38N" in at(7,120,37)
                for _ in range(15): click(h,x+234,y+173)
                wait(lambda:any("PADS 1" in at(7,132+i*8,37) for i in range(6)), "selected player controllers missing")
                capture_case("selector-room-details-"+mode,h)
                if mode=="button":
                    observer9=sockets[9]
                    query(observer9,b"HOST9",b"/PW 7845",b"UPDATED")
                    click(h,x+99,y+186)
                    for c in "7845":
                        send(h,0x100,ord(c),0)
                        time.sleep(.05)
                    send(h,0x8089,0,15*65536+5)
                    wait(lambda:matches(h,x+88,y+184,"****"),"password entry is not masked")
                    capture_case("selector-password",h)
                if mode=="enter":
                    send(h,0x100,13,0)
                elif mode=="double-click":
                    click(h,x+15,y+120); click(h,x+15,y+120)
                else:
                    click(h,x+148,y+186)
                wait(lambda:b"#9 2/5" in query(observer,b"HOST0",b"/G ZP",b"#9 "),"join action")
                wait(lambda:not in_lobby_view(),"room still shows selector")
                send(h,0x8089,0,15*65536+5)  # keep the pointer clear of the glyphs
                wait(lambda:matches(h,x+6,y+130,"PLAYER SELECT"),"game controls missing inside a room")
                if mode=="enter":
                    type_line(h,"/GAMEINFO")
                    try:
                        wait(lambda:matches(h,x+7,y+31,"CREATOR HOST9"),"game info did not open in its own window")
                    except AssertionError:
                        capture_case("selector-gameinfo-failure",h)
                        raise
                    capture_case("selector-gameinfo",h)
                    click(h,x+210,y+187)
                    wait(lambda:matches(h,x+6,y+130,"PLAYER SELECT"),"game info Back did not restore the room")
                    type_line(h,"/GAMEINFO")
                    wait(lambda:matches(h,x+7,y+31,"CREATOR HOST9"),"game info did not reopen")
                    send(h,0x100,27,0)
                    wait(lambda:matches(h,x+6,y+130,"PLAYER SELECT"),"Escape did not restore the room")
                type_line(h,"/ME WAVES")
                wait(lambda:any(matches(h,x+8,y+17+row*8,"*PLAYER WAVES") for row in range(12)),
                     "sender did not receive room action")
                capture_case("selector-joined-"+mode,h)
                assert not matches(h,x+9,y+119,"PLAYER>"), "wire prefix left in send box"
                type_line(h,"/L")
                wait(lambda:in_lobby_view(),"leave did not restore lobby")
                capture_case("selector-left-"+mode,h)
                p.kill(); p.wait()
            query(sockets[9],b"HOST9",b"/PW",b"UPDATED")
            p=native(["zsnes://[::1]:"+str(port)+"/game/9/udp"])
            h=wait(lambda:selector(p),"first-use nickname window")
            wait_for_nickname(h)
            type_line(h,"LINKUSER")
            query(observer,b"HOST0",b"/G ZP",b"#9 ")
            deadline=time.monotonic()+12
            while time.monotonic()<deadline:
                if b"#9 2/5" in query(observer,b"HOST0",b"/G ZP",b"#9 "):
                    break
                time.sleep(.2)
            else:
                raise AssertionError("IPv6 UDP game link failed")
            wait(lambda:any(matches(h,x+6,y+130,"PLAYER SELECT") for x,y in ((5,20),(30,30))),
                 "IPv6 UDP link room controls")
            capture_case("selector-ipv6-udp-link",h)
            p.kill(); p.wait()
            def report(command):
                observer.sendall(b"\x02HOST0>"+command+b"\0")
                return query(observer,b"HOST0",b"/MYIP",b"YOUR IP ::1\0")
            solo=native(["/TCCN2","SOLO",td,"::1"], solo=True)
            h=wait(lambda:selector(solo),"solo emulator did not open")
            wait(lambda:b"#10 STARTED" in report(b"/G 2 ZS"),"solo ROM did not start")
            def room_controls():
                return any(matches(h,x+6,y+130,"PLAYER SELECT") for x,y in ((5,20),(30,30)))
            wait(lambda:not room_controls(), "solo client did not enter gameplay")
            wait(room_controls, "room controls after gameplay")
            capture_case("selector-solo-return",h)
            type_line(h,"/L")
            wait(lambda:matches(h,12,90,"GAME"), "solo client did not return to the selector")
            wait(lambda:matches(h,16,205,"1") and matches(h,68,205,"5"), "solo controller checkboxes missing")
            def lobby_has(message):
                px=screen(h)
                return any(message in read_line(px,12,35+8*j,36) for j in range(5))

            type_line(h,"/MODE UDP")
            wait(lambda:lobby_has("GAME MODE DISABLED BY SERVER"),"server allowed disabled game mode")
            capture_case("selector-mode-disabled",h)
            type_line(h,"/MODE P2P TCP")
            wait(lambda:lobby_has("RESTART ZSNES"),"client could select direct mode after playing")
            capture_case("selector-p2p-restart-required",h)
            type_line(h,"/MODE CHAT")
            wait(lambda:lobby_has("MODE CHAT"),"could not switch to chat mode")
            type_line(h,"/GAMEINFO")
            wait(lambda:lobby_has("CONNECTION CHAT"),"chat connection is missing from game info")
            capture_case("selector-gameinfo-chat",h)
            type_line(h,"/STARTMODE ANY")
            wait(lambda:lobby_has("SESSION DEFAULT UPDATED"),"could not set a creator default in the lobby")
            capture_case("selector-session-default",h)
            def red_check(pad):
                px=screen(h)
                return any((px(x,y) & 0xff0000) > 0x900000 and (px(x,y) & 0xffff)<0x4080
                           for x in range(8+(pad-1)*13,15+(pad-1)*13) for y in range(200,212))
            assert red_check(1) and not red_check(3)
            click(h,38,205)
            send(h,0x8089,0,15*65536+5)
            wait(lambda:red_check(3), "could not enable a quasi-room controller")
            capture_case("selector-controller-boxes",h)
            type_line(h,"/J 8")
            wait(lambda:b"P2 SOLO" in report(b"/GAMEINFO #8 U"), "solo client did not rejoin")
            info=report(b"/GAMEINFO #8 U")
            assert b"P2 SOLO" in info and b"PADS 2\0" in info
            wait(lambda:any(matches(h,x+6,y+130,"PLAYER SELECT") for x,y in ((5,20),(30,30))),
                 "room controls after reassignment")
            capture_case("selector-reassigned-controller",h)
            print("Verified nickname retries and Old Netplay UI, game info, selector controls, IPv6 UDP game links, and controller reassignment.")
        finally:
            for s in sockets: s.close()
            for p in clients+[server]:
                if p.poll() is None: p.kill()
                p.wait()


if __name__ == "__main__":
    main()

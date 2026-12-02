# ZLinker

ZLinker hosts public multiroom and private single-room ZSNES netplay over TCP and UDP. The Rust server has no Cargo dependencies. It supports enhanced ZSNES-N clients and the original ZSNES handshake.

## Build and run

Use Rust 1.70 or newer. From this checkout, run `cargo build --release --locked --offline`. Run `target/release/zlinker-rs` for the public lobby or `target/release/zlinker-private` for one private room. On Windows, the executable names end in `.exe`. Set `--bind ADDRESS:PORT` to change the listener. The public default is `0.0.0.0:7845` and the private default is `127.0.0.1:7845`.

Copy [zlinker.conf.example](zlinker.conf.example) to `zlinker.conf` to configure public rooms and flood controls. Copy [messages.properties.example](messages.properties.example) and set the `messages` path to customize player-facing text. Select [logging.conf.example](logging.conf.example) with `--log-config` to configure log output, rotation, gzip compression, and retention. [Configuration and commands](PUBLIC.md)

ZBattle II publication uses the `curl` executable. [Directory setup](DIRECTORY.md)

See the [Linux and Windows deployment guide](DEPLOYMENT.md) for public and private server startup, firewall ports, and automatic startup.

See [Benchmarks](BENCHMARKS.md) for CPU, RAM, latency, and throughput measurements for the public lobby.

## Windows console

Build the Windows Forms launcher beside the server binaries from Windows PowerShell.

```powershell
Copy-Item .\target\release\zlinker-private.exe .
& "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe /out:ZLinkerConsole.exe .\ZLinkerConsole.cs
```

## Testing

Run `cargo test --locked --offline`, then `python3 -B test-messages.py` and `python3 -B test-logging.py` after the release build. Use `--server PATH` to test a different binary. `test-gui.ps1` checks the Windows console. The integrated tests are available through `test-linux.sh` and the Windows suite in the sibling ZSNES-N checkout.

# Deploy ZLinker

Use the release binaries or build with Rust 1.85 or newer, CMake, and a native C toolchain. Initialize the pinned wolfSSL source with `git submodule update --init`.

| Executable | Default address | Purpose |
| --- | --- | --- |
| `zlinker-rs` | `0.0.0.0:7845` | Public lobby with multiple rooms and optional ZBattle II publication |
| `zlinker-private` | `127.0.0.1:7845` | Private single room |

Both bind TCP and UDP on the selected port. Allow both protocols through host and upstream firewalls for clients using either transport. If both instances run on one machine, use separate ports. The commands below deploy the public lobby. Use `zlinker-private --bind 0.0.0.0:7845` in its place for a single room on a reachable interface. Use room credentials in the public lobby if you need to restrict room access.

## Encrypted netplay

Pass `--crypto-config /path/to/crypto.conf` to either executable. Set `mode=all` to enable TLS 1.3 on TCP and DTLS 1.3 on UDP using the existing port. The default `mode=off` accepts the original protocol. With `mode=all`, `force=true` requires encryption and `force=false` lets legacy clients connect as well. Set `show_user_encryption=true` to include the connection details in `/INFO`.

Clients can use `mode=data` to protect lobby, cartridge and save transfers while sending controller payloads in plaintext. TCP Data uses TLS 1.3 for control and a second TCP connection from a separate client source port to the same server port. The connections pair using a one-time token delivered over TLS. UDP Data uses DTLS 1.3 on the game port. With `force=true`, the game listener requires Data mode. With `force=false`, it also accepts All mode and legacy clients.

Set `certificate` to a PEM certificate chain and `private_key` to its PEM key. You can combine both in the certificate file and omit `private_key`. For managed certificates, set `acme` to an ACME JSON settings file, using [acme.json.example](acme.json.example) as a starting point. HTTP-01 requires the certificate domain to resolve to the server and inbound TCP port 80 to reach the challenge listener. Use `http_port` if forwarding port 80 to a different local port. The server checks for updated PEM files every 15 seconds.

Set `preferred_ciphers`, `disallowed_ciphers`, `preferred_groups` and `disallowed_groups` in [crypto.conf.example](crypto.conf.example). Both transports offer X25519MLKEM768 by default. The P-256 and P-384 hybrids are available for DTLS. AWS-LC handles TCP and HTTPS and wolfSSL handles DTLS.

## Linux

Run from the checkout on the target architecture. On Debian or Ubuntu, install `build-essential` for the native linker if needed.

```sh
cargo build --release --locked
sudo install -d /opt/zlinker
sudo install -m 0755 target/release/zlinker-rs target/release/zlinker-private /opt/zlinker/
sudo install -d /etc/zlinker
sudo install -m 0644 zlinker.conf.example /etc/zlinker/zlinker.conf
```

In `/etc/zlinker/zlinker.conf`, set `state=/var/lib/zlinker/zlinker-state.txt`. For the systemd service, put file logs under `/var/lib/zlinker` so the service can write them. Keep local config and state when upgrading. To test in the foreground as your own user before configuring the service, run `/opt/zlinker/zlinker-rs --bind 127.0.0.1:7845` with built-in defaults from a writable directory. Exit with Ctrl+C before starting the service.

Save this unit as `/etc/systemd/system/zlinker.service`.

```ini
[Unit]
Description=ZLinker public netplay server
After=network.target

[Service]
Type=simple
DynamicUser=yes
StateDirectory=zlinker
WorkingDirectory=/var/lib/zlinker
ExecStart=/opt/zlinker/zlinker-rs --bind 0.0.0.0:7845 --config /etc/zlinker/zlinker.conf
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now zlinker.service
journalctl -u zlinker.service
```

For the private service, use `zlinker-private` in `ExecStart` and omit `--config`. The config flag selects the public lobby.

## Windows

Use the Rust MSVC toolchain and install the Visual Studio C++ build tools. From PowerShell in the checkout, run these commands for an initial installation.

```powershell
cargo build --release --locked
$install = 'C:\Servers\ZLinker'
New-Item -ItemType Directory -Force $install | Out-Null
Copy-Item .\target\release\zlinker-rs.exe,.\target\release\zlinker-private.exe $install
Copy-Item .\zlinker.conf.example "$install\zlinker.conf"
& "$install\zlinker-rs.exe" --bind 0.0.0.0:7845 --config "$install\zlinker.conf"
```

For other machines to connect, allow inbound TCP and UDP 7845 in Windows Defender Firewall and any upstream firewall. For startup at boot, stop the foreground process and create a Task Scheduler task with an **At startup** trigger and **Run whether user is logged on or not**. Use an account with read and execute access to the binaries and write access to the configured state and log directories. Set **Program/script** to `C:\Servers\ZLinker\zlinker-rs.exe`, **Add arguments** to `--bind 0.0.0.0:7845 --config "C:\Servers\ZLinker\zlinker.conf"`, and **Start in** to `C:\Servers\ZLinker`.

## Verify and publish to ZBattle II

The startup log shows the bound address and whether the public lobby is enabled. Open **Netplay** in ZSNES-N, enter that machine's reachable address and port, and connect. Test TCP and UDP separately if you plan to offer both.

For automatic publication, set `master_url` to the directory's HTTPS heartbeat URL and choose `master_name`. Keep the game server's TCP port reachable from the directory so it can verify it. [Directory setup and credentials](DIRECTORY.md)

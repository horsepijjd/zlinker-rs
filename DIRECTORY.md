# ZBattle II

In the ZBattle II checkout, run `python3 zbattle.py --host 0.0.0.0 --port 8080 --config config.example.json` with Python 3.7 or later. HTTP serves the directory and heartbeat endpoint. Native netplay uses port 7846 by default.

ZBattle II offers `/servers`, `/games` and `/both`, with a configurable default at `/`. `/api/v1` returns a JSON object containing `servers` and `games`. `/api/v1/servers` and `/api/v1/games` return those arrays individually. The server list shows occupancy against `max_users` and the total number of rooms currently held by the server. Waiting game details include the address and port. Full, started and password-protected games count toward the total and are omitted from the waiting list. Room IDs are local to each server.

Open the master address and netplay port in ZSNES. The enhanced browser supports double-click, Enter, **Connect**, **Waiting/Servers**, **Refresh** and **Close**. Stock clients use chat commands `SERVERS`, `WAITING`, `R` and `MORE`. Press Space then Enter for the next page on clients that suppress empty lines. `web`, `api`, `enhanced`, `classic`, `tcp`, `udp` and `automatic` independently enable each interface or registration mode.

## Publish a server

Configure zlinker with a name and heartbeat address. The publisher uses curl and refreshes its snapshot on changes and at least every 20 seconds. Entries disappear after 65 seconds without a heartbeat.

```ini
master_enabled=true
master_name=Friday SNES
master_url=https://directory.example.org/heartbeat
```

Automatic registration verifies a random challenge at the observed source IP and advertised game-server TCP port. Forward that port to zlinker. The heartbeat endpoint must see the publisher's actual address. For reverse-proxy deployments that hide it, use the registry option below. The check establishes control of the endpoint. The server supplies the game names and player counts.

For a fixed DNS name, pass a registry file as the positional argument. Generate a unique credential with `python -c "import secrets,hashlib; t=secrets.token_hex(32); print(t,hashlib.sha256(t.encode()).hexdigest())"`. Set `master_token` on the game server and put its digest in the registry.

```json
{"Friday SNES":{"host":"play.example.org","port":7845,"token_sha256":"64 lowercase hexadecimal characters"}}
```

The ZSNES-N project provides a Windows link handler. Run `python3 -B test-directory.py --standalone` for automatic publication, JSON and native browsing. The zlinker-rs checkout provides the registry-token integration test.

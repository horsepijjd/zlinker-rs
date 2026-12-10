# Hosting a public ZSNES server

Run these commands from the zlinker-rs checkout. Edit `zlinker.conf` to set the operator IP, limits and moderation policy. For Internet play, clients need to reach the configured port on both TCP and UDP.

```powershell
Copy-Item .\zlinker.conf.example .\zlinker.conf
.\target\release\zlinker-rs.exe --config .\zlinker.conf
```

The public executable listens on `0.0.0.0:7845` by default. Pass `--bind 127.0.0.1:7845` for local testing. In ZLinkerConsole, select **Public lobby and rooms**, enter the listen address, then click **Start**. It reads `zlinker.conf` beside the server executable when present. The single-room server is also available as `zlinker-private.exe`. Build both with `cargo build --release --locked --offline`.

Copy [messages.properties.example](messages.properties.example) to `messages.properties` and set `messages=messages.properties` in the server config. Paths are relative to the config file. The same file can be selected with `--messages FILE`, including in private mode. Missing keys use the built-in English. The file covers welcome and lobby notices, help, room reports, moderation replies and rejection text. Use printable ASCII so the text displays in stock clients. Keep numbered placeholders such as `{0}` and `{1}` for values a reply should display. The `motd` key adds a greeting after the welcome and help hint. Servers with an existing `motd` setting can continue using it.

Open **Lobby console** in ZLinkerConsole to see the live user and game lists. Type ordinary text to chat or a slash command to administer the server. For example, `/INFO ALICE` includes the address, and `/STOPGAME 3` closes room 3. Double-click a game or enter `/J 3` to observe it and use its room controls. Use `/L` to return to the lobby. The console occupies no player ID or controller seat. From the console, `/CREATE ALICE Friday` creates a room with connected lobby user ALICE as its creator.

## Matterbridge chat

Configure [Matterbridge's REST API](https://github.com/42wim/matterbridge/wiki/API) and add its `api` account as a two-way member of each gateway you want to offer. Give ZLinker a dedicated API account and listener. Reading `/api/messages` drains that account's buffer, so it needs one reader. Add these settings to `zlinker.conf`.

```ini
matterbridge_address=127.0.0.1:4242
matterbridge_token=your-api-token
matterbridge_gateways=lobby,arcade
matterbridge_room_access=verified
```

`matterbridge_address` is an IP and port on the Matterbridge REST listener. Keep this HTTP endpoint on loopback or a trusted network. Use an empty token if the API account has no token. The gateway list contains the exact names from Matterbridge's configuration. Leave the address unset to disable the integration.

Type `/BRIDGE` to see the available gateways and current link, `/BRIDGE arcade` to connect the current room, or `/BRIDGE OFF` to disconnect it. Each room starts unlinked. The lobby link is available only to admins and the server console. In rooms, `matterbridge_room_access` sets who can change the link and whose chat is relayed out. Choose `off`, `admin` (the default), `mod`, `verified`, or `all`. Each level includes those above it. All members of a linked room can read chat from the gateway. The bridge uses public chat and actions in that scope. Direct peer-to-peer chat bypasses the server after handoff.

In a linked room, anyone allowed to manage the link can use `/BRIDGE ALL ON` to relay public chat and actions from every participant. Use `/BRIDGE ALL OFF` to return to relaying chat from users who meet the configured access level. Disconnecting or selecting a different gateway resets the setting.

## Flood control

The example configuration enables `chat_flood_seconds` and `create_game_flood_seconds` at two seconds each. The chat cooldown is shared across lobby chat, room chat, `/ME`, `/LME`, `/LMSG`, and `/MSG`. Room creation includes `/CREATE` and creation by loading a ROM. Operators, administrators, and moderators are exempt from these two cooldowns. The repeat-join limit counts consecutive admissions from the same IP in a room over `join_flood_seconds`. Administrators are exempt.

`max_chat_length`, `max_game_chat_length`, `max_user_name_length`, and `max_game_name_length` cap lengths in bytes within existing protocol limits. `max_games` caps simultaneous rooms, including games in progress. Set a limit to `0` to turn it off. Configurations that omit the new limits keep their previous behavior. Flood and length rejection messages can be customized in `messages.properties`.

## Logging

Copy [logging.conf.example](logging.conf.example) to `logging.conf` and set `logging=logging.conf` in `zlinker.conf`. `--log-config FILE` overrides that path and works in both server modes. Console diagnostics go to stderr. Logs can also go to `file`, relative to the logging config. Use one active log file per process. `level` accepts `debug`, `info`, `warn`, `error`, or `off`. Packet sizes are logged at `debug` when packet monitoring is enabled. `chat=true` logs room and lobby chat. Private messages and room passwords are excluded.

File logging rolls over at `rotate_bytes` or on the next write after a `rotate_seconds` boundary. The defaults are 10 MiB and one UTC day. `compress=true` produces gzip archives through Windows PowerShell or the system `gzip`. `gzip_program` can select another gzip-compatible executable. A failed compression leaves the original archive readable. `keep_files` and `keep_days` control deletion by archive count and age, checked at startup and periodically. Both rollover triggers and both retention limits accept `0` to disable that individual setting.

## Joining and starting a game

Connect through **Netplay → Internet**. A client advertising a version ending in `n`, such as `138n`, receives a nickname request and a silent game-list update. Type `/G` or `/O` to print a list in chat. Other clients appear as **UNKNOWN** until their first chat message. Type `/NICK name` to enter with a free name after a duplicate login. Renaming an admitted user to an occupied name disconnects that user. Nicknames accept one through nine ASCII letters, digits, or the symbols `-_^=+[]`. Matching ignores case. Only an administrator may use an empty name. A successful rename announces the old and new names. Set `bad_name=retry`, `kick` or `ban` to choose how the server handles other disallowed names. Rooms require matching version and sound settings. Legacy unsized SRAM transfers need the exact cartridge size supplied by the operator, for example `--sram-bytes 8192`.

Load a ROM from the public lobby to create a room assigned to that filename. The client receives the ROM-not-found response, clears its chat area, and enters the room. The creator can type `/S` to start the assigned ROM with one to five enhanced players. Missing cartridges can be transferred when the server permits it. Alternatively, type `/CREATE room name`, invite players, then load the same ROM through the usual netplay box. A game can have up to five players.

In a server-hosted room, the creator can use `/SPECTATOR ON` to let up to eight overflow ZSNES-N clients watch. Spectators can chat and receive game data. Controller selection, ROM and state transfers initiated by a spectator, and gameplay controls are blocked. `/SPECTATOR OFF` stops new spectators from joining. A started room stays closed to new members when players return to the menu. If everyone in the room is using an updated 1.38N client, the creator can type `/OPEN` during play or from the room menu. The game pauses at a checkpoint, and the next admitted player or spectator automatically resumes it with the current save state and SRAM. The creator can also type `/S` to resume without adding anyone. Stock ZSNES lacks the controller-map and checkpoint commands used for these features.

| Player command | Effect |
|---|---|
| `/HELP [page] [command]` | Show the command summary or help for one command. `/HELP 2` opens the second page. `/HELP S` and `/HELP /S` work in the lobby and in a room. |
| `/BRIDGE [gateway\|OFF]` | List Matterbridge gateways or change the active link if your access level allows it. |
| `/BRIDGE ALL ON\|OFF` | Toggle relay of all participants' chat in the linked room. Requires permission to manage the link. |
| `/G [page] [fields]`, `/O [page] [fields]` | List all games or games you can join directly. `/GAMES` and `/OPENGAMES` are aliases. `/G 2 RU` shows room and creator on page 2. |
| `/U [page]`, `/USERS [page]` | List connected nicknames and their lobby or room. |
| `/J id [password]`, `/L` | Enter or leave a room. ZSNES-N receives a free controller on entry. Original ZSNES keeps its checked controllers and must uncheck any already occupied in the destination. The creator leaving closes the room. During ordinary gameplay each departing player can continue alone and join another room on the same connection. A leave during setup waits for the transfer or startup barrier. |
| `/R` | Toggle readiness on servers that require it. Every participant, including the creator, must be ready. |
| `/MSG user text`, `/IGNORE user` | Send private chat, or toggle an ignore for the current connection. Private messages reach users in room-only chat. |
| `/LOBBY ON\|OFF`, `/LMSG text`, `/LME action` | ON includes lobby chat in your room. OFF hides it. `/LMSG` and `/LME` address the lobby. The `(L)` prefix appears only inside rooms. |
| `/MYIP` | Show your IP as seen by the server. |
| `/GAMEINFO [page] [#room] [fields]` | Show room settings and players. `/GAMEINFO` in a room opens the game info window in the updated 1.38N UI. `/GAMEINFO 2` shows chat page 2 of the current room. `/GAMEINFO 2 #3` shows page 2 of room 3. |
| `/INFO user [page]` | Show location, access level, version, transport and the latest measured round-trip time for enhanced clients. Moderators see the user ID and administrators also see the address. |

Room fields are **Z** ID, **R** room name, **U** creator, **V** version, **P** current/maximum players, **S** start status, **T** transport restriction, **Q** password, **W** individual delay and **Y** state policy. T, W and Y appear only for nondefault settings. Room IDs and user IDs have separate counters starting at zero. A wrap skips every occupied ID. Use nicknames or `#userID` to target a connected player.

For `/GAMEINFO`, choose **N** name, **H** host, **V** version, **C** connection, **S** status, **P** player count, **R** ROM, **Q** password, **T** ROM transfers, **A** states, **M** start mode, **B** battery save, **D** delay, **K** back buffer, **E** readiness or **U** seats. `/GAMEINFO HPBU` shows host, player count, save source and seats. In-game chat pages use up to three lines, including the next-page prompt. Menu chat pages show more rows at once.

## Creator controls

Set these options in the lobby to choose your defaults for rooms you create during this connection. Changes made in a room apply to that room. The operator can set the starting values with the `default_*` keys in the [example config](zlinker.conf.example).

| Command | Effect |
|---|---|
| `/P 1–5`, `/PW [password]`, `/CON ANY\|TCP\|UDP` | Set capacity, set or clear the password, or restrict new joins by transport. |
| `/KICK user`, `/ROOMBAN user` | Return a player to the lobby. A room ban also blocks their IP from rejoining this room. A creator with regular user privileges may also type `/BAN user`. |
| `/SPECTATOR ON\|OFF` | Allow or stop admitting overflow spectators in the room. |
| `/OPEN` | Reopen a started room of updated 1.38N clients and capture the current game for the next join. |
| `/SAVE seat`, `/SAVE 0`, `/SAVE NONE` | Select the starting SRAM by join order, beginning at 1. Use `0` or `NONE` to clear starting SRAM. Each emulator writes saves to its own configured directory. |
| `/STATE ON\|OFF\|NONE` | Allow state transfer for everyone, the creator only, or nobody. Server-wide `no_states=true` enforces NONE. |
| `/STARTMODE HOST\|ANY\|NONE` | Let only the host, any room member, or nobody load a ROM or start the game. |
| `/ROM ON\|OFF` | Enable or disable missing-ROM delivery for the room within the server's `rom_transfer` policy. |
| `/SAMEDELAY ON\|OFF`, `/DELAY 1–19` | Use the creator's delay or give each enhanced participant control of their own input delay. The creator controls the back buffer. |

Use `stock_netplay` in `zlinker.conf` to set the public server's policy for original ZSNES clients.

| Value | Effect |
|---|---|
| `off` (default) | Allow all five controllers and up to five active players. |
| `warn` | Allow both. Warn a player who selects controller 4 or 5 or sets `/P 4` or `/P 5`. Notify the room when a fourth or fifth active player joins. |
| `block` | Cap stock room capacity at three active players and reject `/P 4` and `/P 5`. Controllers 4 and 5 remain unavailable. If selected in the stock client, they must be unchecked before anyone can start the game. |

Customize the text in `messages.properties` with `notice.stock_controllers_warning`, `notice.stock_players_warning`, `notice.stock_controllers_blocked`, `notice.stock_controllers_start_blocked`, and `notice.stock_players_blocked`.

## Moderation

Privilege and restrictions follow the connecting IP address. Add one `admin=IP` line per administrator. The server saves moderators, username reservations, bans and mutes in the configured state file. User and game counters reset on restart.

Set `self_verify=true` to let regular users reserve their current nickname with `/VERIFY` and release it with `/UNVERIFY`. Each IP can hold one self-verification. `self_verify_timeout_seconds` defaults to 2,592,000 seconds and expires a reservation if the IP stops signing in with that nickname. Set it to `0` to keep reservations until released. Self-verifications persist if the operator configures a state file.

| Command | Effect |
|---|---|
| `/BAN user [time]`, `/SILENCE user [time]` | Ban an IP server-wide or silence chat. Time defaults to permanent, as does `-1`. Use seconds or append M, H or D. A zero-duration ban kicks. Moderators are subject to `mod_ban_seconds`. |
| `/UNBAN user`, `/UNMUTE user`, `/BANLIST` | Remove or list your restrictions. Administrators can manage all restrictions and see the affected IPs. |
| `/VERIFY user [IP ...]`, `/UNVERIFY user [IP ...]` | Reserve a name for addresses or remove addresses. With no addresses, VERIFY uses the current user's address and UNVERIFY releases the name. |
| `/MOD user`, `/UNMOD user` | Grant or remove persistent moderator privileges. Administrators can remove an offline moderator by IP. |
| `/ANNOUNCE text`, `/ANNOUNCEALL text`, `/ANNOUNCEGAME id text` | Send an unsigned announcement to lobby chat, everyone, or one room. |
| `/STOPGAME id` | Close a room and return its members to the lobby. Administrators only. |
| `/RESETIDS` | Reset both counters. Existing users and games retain their IDs. |

On public servers the default probe interval is 15 seconds, and an unanswered probe expires after 45 seconds. A matching reply supplies the ping shown by `/INFO`. Clients without the enhanced protocol use the ordinary inactivity timer, which defaults to 900 seconds. A TCP or UDP handshake must complete within 10 seconds. An interrupted raw save stream ends that room's transfer session. Other rooms continue.

[Web master directory](DIRECTORY.md) · [Configuration example](zlinker.conf.example) · [Benchmarks](BENCHMARKS.md) · ZSNES-N Windows client documentation

## Lobby and connection modes

Use `/MODE NORMAL` for room creation by ROM load. `/MODE CHAT` starts the selected ROM as a solo session while you stay in the lobby. `/MODE TCP [port]` and `/MODE UDP [port]` advertise a two-player direct game. The default port is 7845. `/MODE UDP 28745` uses UDP port 28745. Allow incoming traffic on the chosen port. The server verifies the host before advertising the room. A guest who passes the room's access and password checks must also reach the host. Both clients switch to the verified socket after the pre-handshake succeeds.

The server sets allowed modes with `modes=normal,chat,tcp,udp` and the initial mode with `default_mode`. `/MODE P2P TCP [port]` and `/MODE P2P UDP [port]` are also accepted. Direct rooms have two seats, one for the creator and one for a guest. After starting any game, restart ZSNES before creating a direct game.

Type a room password in **PW** before using **JOIN**, Enter or double-click. Open rooms ignore the password. Use `#123` to address user ID 123, or `123` to address the nickname first. `numeric_nicks=false` rejects digits-only names.

The creator can use `/ROM ON` to send missing cartridges from the player who selected the ROM. `/ROM OFF` uses the two participants' **About > ROM XFER** preferences. Other players' settings do not affect the pair. `rom_transfer=off` disables all server-room delivery by default. `rom_rooms` allows it in ROM-created rooms and `all` also allows it in manually created rooms. Direct games require **ROM XFER** set to **On** at both ends. The Windows client keeps received cartridge bytes in memory.

The server advertises `require_rom=true` in the enhanced handshake by default. Before joining an assigned game, the Windows client checks the named local cartridge and its last in-memory cartridge. Joining with a missing ROM requires `/ROM ON`, a server policy permitting delivery and the client's **ROM XFER** preference set to **On**. Setting `require_rom=false` skips this admission check. Manually named rooms acquire this requirement only if they have an assigned cartridge. Original ZSNES clients retain their normal load-time checks.

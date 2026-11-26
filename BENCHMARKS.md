# Public server benchmarks

Run `python zlinker-rs/benchmark.py` from the repository root with Python 3 and Cargo on PATH. The script builds offline in release mode. Each workload runs in a fresh process. Wall time covers the timed loop. CPU seconds include user and kernel time for the whole server or test process. Peak MiB is the operating system's peak resident working set, including the executable, allocator and setup.

Measured on Windows x64, Intel Core i3-1215U, using rustc 1.100.0.

| Workload | Iterations | Wall s | CPU s | Peak MiB | Iterations/s |
|---|---:|---:|---:|---:|---:|
| connections | 12000 | 0.035 | 0.047 | 5.39 | 339,136 |
| rooms | 12000 | 0.130 | 0.141 | 5.47 | 92,551 |
| listing | 12000 | 0.922 | 0.938 | 5.48 | 13,008 |
| chat | 12000 | 1.886 | 1.766 | 5.51 | 6,364 |
| settings | 12000 | 0.204 | 0.203 | 5.44 | 58,963 |
| moderation-disk | 100 | 3.627 | 2.344 | 5.44 | 28 |
| announcements | 12000 | 0.709 | 0.719 | 5.47 | 16,915 |
| pings | 12000 | 0.505 | 0.500 | 5.48 | 23,780 |
| timeouts | 12000 | 0.207 | 0.219 | 5.42 | 57,871 |
| frames | 12000 | 0.026 | 0.031 | 5.45 | 466,382 |
| saves | 2000 | 0.022 | 0.031 | 5.95 | 89,554 |
| states | 2000 | 0.087 | 0.094 | 7.75 | 23,082 |
| directory | 12000 | 0.371 | 0.375 | 5.69 | 32,355 |
| tcp-listing | 1000 | 1.610 | 0.406 | 5.11 | 621 |
| admin-console | 1000 | 1.969 | 0.906 | 5.52 | 508 |
| master-http | 300 | 7.282 | 1.859 | 20.84 | 41 |

## What one iteration measures

- **connections** alternates legacy and enhanced handshakes, identifies the enhanced user and disconnects. **rooms** creates a ROM-bound room, joins it, requests a start, exercises failed ROM lookup, room ban, manual creation, departure and ID reset.
- **listing** requests two room lists with 32 active rooms. **chat** changes scope, sends private and lobby chat, sends an action, toggles ignore, looks up a user, renames twice and requests the current room's settings and players. **settings** changes ten room or player settings.
- **moderation-disk** exercises moderator assignment, bans, mutes, verification and removals with the moderation file synchronized on disk. **announcements** sends to the lobby, all chats and one game.
- **pings** probes and processes replies for 128 users. **timeouts** creates and expires eight clients. **frames** synchronizes a changed controller word from each of five seats.
- **saves** transfers 128 KiB of SRAM from one player to four recipients. **states** transfers a 274,047-byte state in native 2,047-byte chunks. **directory** builds a master snapshot, sends the selector's room rows and selected room details, and serves a self-IP lookup.
- **tcp-listing** starts the production server with 33 real loopback TCP connections and 32 rooms. One observer requests a list and reads its last row before requesting the next. CPU and memory are measured for the server process alone.
- **admin-console** fetches the same 33-user, 32-game roster through the production operator pipe and reads an administrator's `/INFO` reply. CPU and memory cover the Rust server.
- **master-http** publishes an authenticated heartbeat for 32 games over loopback HTTP, then fetches the waiting-games page and checks for the last game. CPU and memory cover the master process.

The protocol workloads measure server processing and queueing. The socket and operator workloads also measure local I/O. Internet latency, TLS termination, browser rendering and emulator CPU usage fall outside these measurements. The native input and transfer tests are documented in the [client guide](../zsnes-1.38N/README.md).

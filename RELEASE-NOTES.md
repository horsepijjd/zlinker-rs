# ZLinker v0.1.0

- Host public ZSNES rooms with `zlinker-rs` or one private room with `zlinker-private`. Both executables support TCP and UDP on Windows and Linux.
- Publish server and waiting-game snapshots to ZBattle II over Rustls HTTPS with certificate and hostname verification. Configure automatic endpoint verification or a registry token. See [Directory setup](DIRECTORY.md).
- Configure Matterbridge chat, moderation, flood controls, custom messages, and rotating logs from the public server configuration. See the [configuration and command guide](PUBLIC.md).

## Upgrade

Preserve your local configuration, ACL state, and logs. Use an HTTPS heartbeat URL for a remote ZBattle II service. ZLinker accepts plain HTTP heartbeat URLs on IPv4 loopback for local setups.

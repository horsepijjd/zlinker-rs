# ZLinker v0.1.1

- Host public ZSNES rooms with `zlinker-rs` or one private room with `zlinker-private`. Both executables support TCP and UDP on Windows and Linux.
- Suppress room-entry chat confirmations for ZSNES-N, which switches windows on admission. Stock clients continue to receive text confirmations.
- Publish server and waiting-game snapshots to ZBattle II over Rustls HTTPS with certificate and hostname verification. Configure automatic endpoint verification or a registry token. See [Directory setup](DIRECTORY.md).
- Advertise TLS netplay to ZBattle II so it can verify the listener's certificate. Configure `master_hostname` for a DNS certificate with automatic registration.
- Use AWS-LC by default for Rustls, with hybrid X25519MLKEM768 key exchange. The netplay listener supports TLS 1.3 and DTLS 1.3 on the same port using PEM or ACME certificates. See [Deployment](DEPLOYMENT.md).
- Configure Matterbridge chat, moderation, flood controls, custom messages, and rotating logs from the public server configuration. See the [configuration and command guide](PUBLIC.md).

## Upgrade

Preserve your local configuration, ACL state, and logs. Use an HTTPS heartbeat URL for a remote ZBattle II service. ZLinker accepts plain HTTP heartbeat URLs on IPv4 loopback for local setups.

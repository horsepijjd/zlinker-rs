# Publish ZLinker to ZBattle II

ZBattle II is the shared directory for ZSNES and VirtuaNES-K. A public ZLinker lobby can publish its server stats and public waiting games directly to ZBattle II. Started and password-protected ZSNES games stay out of the public list.

Set these options in `zlinker.conf`:

```ini
master_enabled=true
master_name=Friday SNES
master_url=https://directory.example.org/heartbeat
```

ZLinker connects directly to the heartbeat URL and sends updates when the snapshot changes and at least every 20 seconds. ZBattle II removes the entry after 65 seconds without a heartbeat. Rustls checks the CA chain and hostname and supports TLS 1.2 and 1.3. It uses the Windows root store or a Linux system CA bundle by default. Configure `master_ca_file` for a private CA or use `SSL_CERT_FILE` as a default CA bundle. Relative paths in the configuration are resolved from the configuration file. Plain HTTP is available for local tests at `127.0.0.1` with an explicit port.

## Automatic registration

Without a `master_token`, the directory probes the publisher's observed IP address at its advertised game-server TCP port. The port must be reachable from the directory. Use registry registration if a reverse proxy hides the publisher's source address.

When TLS netplay is enabled, ZLinker signals support in its heartbeat. Set `master_hostname=play.example.org` to use a DNS certificate. The name must resolve to the publisher IP observed by ZBattle II. With no `master_hostname`, ZBattle II checks the observed IP against the certificate. For a registry entry, ZBattle II verifies the certificate against the `host` in the registry.

ZBattle II can require a trusted certificate with `require_valid_zlinker_certificate` in its JSON configuration. The certificate in ZLinker's netplay encryption configuration must be valid for the advertised endpoint and chain to a root trusted by the directory. Forward the TCP port for the directory's TLS probe even if your players use DTLS.

## Registry registration

Create a unique token for each publisher. Store the token in ZLinker's `master_token` setting and its lowercase SHA-256 digest in ZBattle II's registry JSON. Pass the registry file as the first positional argument to `zbattle-ii`.

```json
{"Friday SNES":{"host":"play.example.org","port":7845,"token_sha256":"64 lowercase hexadecimal characters"}}
```

ZBattle II's directory and deployment guides cover the web interface, native browsing, HTTPS, reverse proxies, and ACME. After building both servers, run `python -B test-directory.py --directory PATH` with the path to the ZBattle II executable to check registry publication from ZLinker.

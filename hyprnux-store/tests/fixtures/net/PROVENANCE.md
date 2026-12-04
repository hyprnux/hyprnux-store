# Provenance of the network fixtures

Hand-made, nothing recorded. Each folder is one case of `FixtureNet`
(`src/net/fixture.rs` documents the format): `exchanges.json` lists single
hops and their answers, and the body files sit next to it. Hosts are
`archlinux.org`, `www.archlinux.org` and `example.org` names only; the
addresses are public ones picked by hand, never this machine's.

| Folder | What it holds |
|---|---|
| `news-redirect/` | The news feed moved once to `www.archlinux.org`, then a short RSS body with its validators. |
| `mirror-failover/` | A mirror that cannot be reached, then one that answers; both are reached directly through `no_proxy`, and the signature stalls after its bytes. |
| `mirror-refresh/` | Two refresh rounds on one mirror: newer `core` and `extra` databases, no `core` signature (404) and the `extra` signature (short text bodies, not real databases; the signature holds the sha256 of `extra.db`, what `tests/fixtures/fake-gpgv` takes for a good one), then 304 for both. |

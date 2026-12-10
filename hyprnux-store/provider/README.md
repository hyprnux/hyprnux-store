# hyprnux-store-settings-provider

The Store's `live@1` provider for Settings: the program `settings-provider`, shipped as
`/usr/lib/hyprnux-store-settings/settings-provider`. It lets a Settings page turn on a package the
Store can install, with no password prompt, no terminal and no process of its own.

It is generic: it names no package and no page. Every package the Store can turn on is an *entry*, a
JSON file in `/usr/share/hyprnux/store/activation.d/`, and a page that wants one installed binds this
provider with the entry's id in `with` (`{"entry": "<id>"}`, no other key).

```
page --invoke install--> settings-provider --request.json--> activation folder
                                                                  |
                                      path unit starts the user service (outside the sandbox)
                                                                  |
page <--snapshot-------- settings-provider <--state.json---------+
```

- `install`, `plan` and `cancel` each write one small file, `request.json` or `cancel.json`, in
  `~/.local/state/org.hyprnux.store/activation`, and answer `ok` at once. The service does the work.
- The snapshot shows `state.json` as keys, six for each entry (`<id>.phase`, `.busy`, `.cancellable`,
  `.error`, `.plan.state`, `.plan.downloadMegabytes`), and follows that folder.
- After a clean install the snapshot asks Settings, once, to read the pages again (the install may have
  added one).

The program starts no process, opens no socket and writes nothing but those two files. Everything it reads
is untrusted: the `with` of the call, the entries, and the state. How it finds the folder, what it checks
and why are in `../docs/activation-service.md`, section "Settings provider".

## Layout

| File                         | Role                                                                    |
|------------------------------|-------------------------------------------------------------------------|
| `src/main.rs`                | the calls and the snapshot (`LiveHandler`)                              |
| `src/places.rs`              | where it looks, behind a seam; the owner rule                           |
| `src/mountinfo.rs`           | finds the activation folder in `/proc/self/mountinfo`                   |
| `src/folder.rs`              | the folder held by descriptor: bounded read, write by hard link, remove |
| `src/entry.rs`               | the entries: the id grammar, the checks, the list                       |
| `src/state.rs`               | `state.json` read strictly, and the snapshot's keys                     |
| `src/refusal.rs`             | why a file is not used: words only                                      |
| `tests/vectors/activation-live.json` | request and answer lines replayed by `src/conformance_tests.rs` |

## Build and test

```bash
cargo test
cargo clippy -- -D warnings
```

The crate has its own workspace and depends on `hyprnux-settings-provider` (tag `v1.0.4`) and `rustix`.
Tests use a tree of their own, never the real system: `Places::real()` panics in a test.
`src/drift_tests.rs` reads `../src/activation/*.rs` to keep the few copied words and numbers equal to the
service's; it is skipped when that source is not beside the crate.

# dekopon-provider-memory

A Dekopon WebAssembly provider for reading and writing named memories with SQL.

```sh
memory
memory --help
memory garden "SELECT key, value FROM agent_fact ORDER BY updated DESC LIMIT 10"
```

Choose a name from the turn's memory list. Bare `memory` asks the broker for
that list again. It comes back in a denial with a nonzero exit. The broker
marks read-only memories and omits descriptions when the list is long.

Pass one quoted statement or pipe one UTF-8 statement of up to 1 MiB to
`memory NAME -`. Piping requires `memory.write` even for queries.
The first write creates
`agent_fact(key TEXT PRIMARY KEY, value TEXT, source TEXT, updated TEXT)`
if missing. An unwritten memory returns empty rows without creating a database.
Each successful call returns one JSON result with rows in `results[0].rows`.

## Broker configuration

Use Dekopon 0.134.0 or later. Declare the named memories and grant access to
each through Cedar. Configure both capabilities with `durable-files` storage
and scope `memory`.

| Capability | Effect | Risk | Storage access |
| --- | --- | --- | --- |
| `memory.read` | Read-only | Low | Read-only |
| `memory.write` | Local write | Medium | Read-write |

For quoted SQL, Turso's parser picks the capability. The broker chooses the
database and enforces the grant. The embedded `memory` skill explains which
notes to keep.

## Build and test

With `provider-workflows` checked out alongside this repository and its
version of `wasm-tools` installed, run the following from the repository root.

```sh
../provider-workflows/build.sh
cargo test --locked --workspace
```

The broker tests use `memory-provider.wasm` or the component named by
`DEKOPON_PROVIDER_COMPONENT`.

Licensed under either of Apache-2.0 or MIT, at your option.

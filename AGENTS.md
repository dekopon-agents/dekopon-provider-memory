# dekopon-provider-memory

A Dekopon provider: a WebAssembly component that gives agents a `memory` command.

- This repository is public. Keep people, chats, hosts and private planning ids out of code, tests, docs, commits and pull requests. Test data is invented.
- CI and releases come from [provider-workflows](https://github.com/dekopon-agents/provider-workflows). Change them there.
- With `provider-workflows` cloned next to this repository, `../provider-workflows/build.sh` builds the component.
- Dependencies are pinned exactly, and `deny.toml` is the dependency policy.
- `main` is changed by pull request through the merge queue, which requires `ci / validate`.

# Memory for Dekopon

Gives a [Dekopon](https://github.com/dekopon-agents/dekopon) agent the command `memory`: notes it keeps from
one conversation to the next, in a small SQL database for each memory you name. Its skill teaches it which
notes are worth keeping.

## Install

These steps add it to Dekopon's [starter](https://github.com/dekopon-agents/dekopon#try-it). Run them in the
directory `render.py` made. It needs Dekopon 0.134.0 or later. The starter runs both daemons as you, so
anything else you run can read or change the notes. For real ones,
[give the broker a user of its own](https://github.com/dekopon-agents/dekopon/blob/main/docs/security-model.md#current-local-process-boundary).

1. Download the plugin and check it.

   ```sh
   cd providers
   base=https://github.com/dekopon-agents/dekopon-provider-memory/releases/latest/download
   curl -fsSLO "$base/memory-provider.wasm"
   curl -fsSLO "$base/memory-provider.wasm.sha256"
   chmod go-w memory-provider.wasm
   shasum -a 256 -c memory-provider.wasm.sha256
   cd ..
   ```

2. In `broker.yaml`, add this under `providers:`

   ```yaml
     - providers/memory-provider.wasm
   ```

   this under `capabilities:`, with its indentation

   ```yaml
     memory:
       constraints: {timeoutMs: 30000}
       capabilities:
         memory.read:
           constraints: {storage: {interface: durable-files, access: read-only, scope: memory}}
         memory.write:
           constraints: {storage: {interface: durable-files, access: read-write, scope: memory}}
   ```

   and this at the top level. The agent chooses a memory by its name and `about`. A long list shows only the
   names.

   ```yaml
   memories:
     garden: {about: What we planted and what came of it}
   storage:
     rootPath: provider-storage
     maxRootBytes: 2147483648
     maxNamespaceBytes: 67108864
     maxFileBytes: 16777216
     maxOpenHandles: 256
   ```

3. Add this to `policies.cedar`. The permit is for the memory, not the plugin. Leave out `memory.write` for
   one the agent may only read.

   ```cedar
   @id("starter-garden")
   permit(principal == Dekopon::Principal::"alice",
          action in [Dekopon::Action::"memory.read",
                     Dekopon::Action::"memory.write"],
          resource == Dekopon::Memory::"garden")
   when { context has via && context.via == "dekopon-gatewayd"
        && context has agent && context.agent == "starter" };
   ```

4. In `catalog.yaml`, the agent's `instructions` say it has one command
   and nothing else. Change both statements so it can also run `memory`,
   starting with `memory --help`. Copy [`skills/memory`](skills/memory) beside that file, run
   `chmod -R go-w skills/memory` and add `skills: [skills/memory]` under `spec`.

5. Run `(umask 077 && dekopon-brokerd check broker.yaml)`. Start the broker and the gateway as the
   starter shows, then ask.

   ```sh
   dekopon-gatewayd fauxlack post --from alice --in dalice 'Remember that the tomatoes on the north wall got blight.'
   ```

For a broker that stays up,
[install by digest](https://dekopon-agents.github.io/providers/ship/#install)
`ghcr.io/dekopon-agents/provider-memory` in your full provider set, with
`providerSet: {lockPath: providers.lock.yaml, storePath: store}` in place of `providers:`.

## What it leaves open

- Everybody with a permit for a memory shares it. Add `per: person` and a `namespace` to give each person
  their own.
- A note is only as true as whoever said it, and it can steer every later conversation that reads it.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.

Report a security hole
[privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.

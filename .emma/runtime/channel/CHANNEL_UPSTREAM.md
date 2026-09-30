# Trellis Channel Upstream Map

Emma vendors the Channel core from:

- Repository: `D:\Personal\vibe-coding\Trellis-main`
- Release: `0.6.16`
- Commit represented by the reviewed source: `88f4834449da9b4f607ec05e322408a0aa66f2ce`
- Original path: `packages/core/src/channel/`
- Vendored path: `emma/runtime/channel/upstream/core/`

Run `node scripts/vendor-trellis-channel.mjs` from a Build-capable environment to refresh the mirror. The script accepts `TRELLIS_SOURCE_ROOT`, verifies the Git commit when metadata exists, otherwise requires both Trellis workspace packages to be version `0.6.16`, and replaces only the vendored core directory.

Files below `upstream/core/` are byte-for-byte upstream source and must not receive Emma edits. Emma-specific behavior belongs beside the mirror:

- `store-adapter.ts`: project `.emma/channels/` root and project-key binding.
- Pi provider and detached supervisor adapters: added in their own modules.
- Parent/child Pi extensions: added outside the upstream tree.

The Channel core remains the durable source of truth for event append, delivery classification, inbox filtering, worker projection, watching, liveness reconciliation, and interrupt/spawn runtime interfaces.

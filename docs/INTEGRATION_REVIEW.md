# Integration review: Alpha, PR #15, and the release hardening pass

This document records the source adjudication behind the integration branch. It is
intended for reviewers of the pull request, not as a replacement for the user
manual.

## Scope and provenance

The branch starts at upstream `main` (`c73f3b8670e8cbd65b29e3c74b13e88a666c6d6e`)
and retains both requested source histories:

- [PR #15](https://github.com/Exortal/exo-switch/pull/15), head
  `8db81d06569edce312fc03a059c066bfdbf074a8`.
- [BrokenDecoder's Alpha branch](https://github.com/BrokenDecoder/exo-switch/tree/alpha),
  `cb1411ac9e820466701f8b03c9808b391b86afd1`.
- [BrokenDecoder's Alpha 2A follow-up on main](https://github.com/BrokenDecoder/exo-switch/commit/730e4593c9cb840e3979a2f64475a18aea29d29b),
  `730e4593c9cb840e3979a2f64475a18aea29d29b`. The original `alpha` ref
  still points to A1. The `feat/safe-settings-many-providers-usage` ref is an
  ancestor already included in the integration.

The initial histories are joined by the genuine two-parent merge `d543736`;
`4b7f5c6` retains the later Alpha 2A history. Attribution and the original
commits remain visible in git history. The source version is now
consistently **2.1.0**. It is a proposed source version, not a published release:
the latest official release remains **v2.0.4**.

This review was performed against the source trees and synthetic fixtures. It does
not claim that every provider/model was tested with a live subscription, nor that
the Alpha ZIP's binaries can be cryptographically proven to have been built from
`cb1411a`. The Alpha report describes an A1 ZIP whose embedded binaries report
2.0.4; that provenance remains uncertain.

## What was retained from PR #15

PR #15 is retained, but was not sufficient on its own.

- `2277e6a`: repository formatting policy and both Rust workspace formats.
- `738a68e`: OpenCode metadata, scoped settings and adapter preservation,
  reasoning translation and controlled retries for [Issue #14](https://github.com/Exortal/exo-switch/issues/14).
- `1c7f54c`: SQLite and zbus upgrades, including the yanked field-offset
  replacement.
- `8db81d0`: Node 24 Actions, release permission improvements, secret checks
  and plugin CI.

The integration keeps those fixes while repairing malformed selected OpenCode
entries locally and preserving the original values in undo history.

## What was retained from Alpha

Alpha supplies the product surface that PR #15 did not contain:

- Undoable per-app multi-provider/model wiring, including qualified
  `exo/provider@effort/model` IDs, a wiring board, routing map, Apps and
  Settings pages, and `b3 code`.
- Chat browsing, search, groups, resume/export and skill-usage analytics.
- Shared MCP, skills and instructions management with discovery, installation,
  local scanning, marketplace resolution and stale-write checks.
- Native plugin management for Claude Code, Codex, Grok Build, MCode, OpenClaw
  and Pi.
- Modular usage tracking, local harness readers, estimated costs and opt-in
  CC Switch history.
- Provider balances, subscription quota, model comparisons (up to six) and
  Dubias improvements.
- Theme presets, edge lighting, optional Exa artwork and extended
  customization.
- Gemini thought signatures, streamed tool handling, Codex compatibility and
  native protocol presets.
- Damaged-settings recovery, backups, rate limits, Windows updater work and
  expanded smoke tests/third-party notices.

The integration adds the missing safety, routing and release constraints instead
of silently discarding these features.

## Assessment adjudication

The references below use the two reports' original finding IDs. The first
assesses the main source tree at `c73f3b8`; the second assesses the Alpha A1
distribution. Neither private report nor its test data is part of the package.

### Main-tree assessment (R1–R5, S01–S16)

The first report found four high, ten medium and two low findings, plus five
reproduced reliability cases. No critical compromise was established. The
following dispositions are implemented:

- **R1/R2 — settings durability:** damaged or unreadable settings are preserved;
  writes stage, save and publish under the writer lock; there is no truncating
  fallback.
- **R3/S03 — stale destinations:** explicit provider, plugin and compaction
  destinations are rejected when their snapshot is stale. A replacement account
  cannot inherit health from an old provider with the same ID.
- **R4 — imports:** CC Switch and other imports report actual new/updated/
  unchanged/skipped counts and field-level effective changes. Merge and replace
  are explicit. Same-address credential retention and local-permission checks
  prevent keys from being guessed into a new destination.
- **R5 — compaction:** silent compaction is bounded and lossy by design.
  Clipped text operations and omitted attachments are counted, retained through
  prefix-cache reuse, exposed to the UI/model, and can be disabled.
- **S01/S02/S15 — management surface:** owner pairing is random per backend
  process; the HTML launcher is private and fragments are removed; management
  and SSE requests require the tab-scoped `X-Exo-Session`; exports require
  `X-Exo-Export: confirmed`; same-origin/loopback checks, no-store and CSP are
  applied. Legacy inline styles/handlers remain permitted for the existing UI.
- **S04 — destinations:** remote plaintext HTTP, credentials in URLs and
  credential-bearing query strings are rejected. Anonymous mirror speed tests
  and destination-specific promotion require consent.
- **S05 — secrets:** API keys, settings and backups are still plaintext on the
  local machine. Normal provider APIs are write-only for keys, but this branch
  does not claim an OS keychain or encrypted backup.
- **S06/S16 — quotas and plugins:** quota reports are host-mediated and
  subprocesses have deadlines, blocked-stdin handling and bounded output.
  Plugins remain trusted local code; they are not a sandbox.
- **S07 — Codex wiring:** backups, model lists, undo and history are profile
  specific. Ordinary wiring no longer changes a global default.
- **S08 — restart:** restart is explicit, current-session and GUI-matched.
  Windows uses `CloseMainWindow`; Linux uses X11 `wmctrl`. The app does not
  force-kill an image by name.
- **S09/S10 — dependencies:** patched SQLite/zbus versions are audited with
  `cargo audit`; maintenance-only notices remain documented.
- **S11/S12 — releases and Actions:** official stable tags, exact repository/
  host/assets and the attested checksum manifest are required. Actions use full
  SHA pins, Node 24-compatible actions and separated read-only build,
  attestation and publish permissions.
- **S13 — telemetry/catalogs:** history is consented per source, revocation
  invalidates it, geographic lookups and scheduled updates are opt-in, and a
  catalog refresh is GET-only. An unavailable `/models` endpoint no longer
  causes a paid synthetic prompt.
- **S14 — proxy history/cache:** two rotating 16 MiB event segments, disable/
  reset controls, stable usage IDs, bounded app-owned cache namespaces and
  traversal/device/link checks are present. Terminal failures, cancellations
  and client disconnects are recorded distinctly.

The management pairing is not general-purpose inference authentication. Local
inference remains designed for a trusted, single-user loopback deployment.

### Alpha verdict (P0–P3)

The second report's P0 findings were useful, but some protocol conclusions were
too broad for the current vendor documentation. The corrected disposition is:

1. **Skill URL trust (confirmed):** the original frontend weakness was real.
   Skill and marketplace URLs now require HTTPS, a permitted host/port, no
   credentials or query secrets, correct URL encoding and archive/path checks.
   Invalid links are omitted rather than fetched.
2. **Build version/portable shortcut/examples (confirmed):** source version,
   shortcut selection and examples now agree on 2.1.0. The release README
   distinguishes the unreleased source from v2.0.4 assets.
3. **Preset compatibility (partly contradicted):** the report treated some
   Responses endpoints as universally unavailable. Official documentation shows
   Responses support in llama.cpp, DeepSeek, Kimi, StepFun, SambaNova, MiMo,
   MiniMax, Ollama, DeepInfra and Vercel's Codex guide. We fixed concrete base
   paths and schemas and retained per-provider negotiation instead of removing
   supported protocols.
4. **Claude OAuth wiring (confirmed):** Claude and Codex session imports now
   remain service-specific, use fixed official endpoints, disable redirects and
   keep imported tokens memory-only. Mixed route tests cover Claude Messages and
   Codex streaming Responses.
5. **Build-path disclosure (confirmed and independently reproduced):** Rust
   remapping alone left Windows profile paths in native `aws-lc-sys` artifacts.
   Package builds now use a fresh locked Cargo source directory outside Windows
   user paths; the produced executable passes ASCII and both even/odd UTF-16
   path scans. No cryptographic implementation was changed.

The report's P1/P2/P3 groups were also checked. Top-level stream flags, Gemini
`alt=sse`, HTTP status ordering, anonymous loopback handling, nested nullable
schemas, per-candidate protocol selection, rate-limit aliases, IPv6 removal,
non-mutating watcher/plugin routes, suffix handling and forced-SSE key seats
are covered. Chromium smoke tests exercise the UI groups (unknown icons,
plugin catalogs, malformed chats, skill invalidation, balances, routing map,
wiring board, MCP scalar arguments, CSV lifetime, Tools cleanup, edge lighting
and Dubias targets). CLI input constraints, supervised command deadlines,
archive/path/storage controls, quota reply limits, same-origin credentials and
packaged path/license checks are covered as well. An independent MiniMax
cross-origin credential issue found during this pass is fixed.

### Additional bugs found after both reports

The integration found several issues neither report fully captured:

- A streaming body could emit a read error before the failed request was
  recorded. The proxy now records the outcome first.
- Dropping an idle translated stream could leave the source alive through outer
  middleware. Cancellation propagates through conversion layers, keepalives and
  the response-cache tee.
- Native and translated streams now distinguish upstream errors, cancellation,
  premature EOF, transport interruption and client disconnect. Bare error
  envelopes and `event: error` followed by `[DONE]` cannot become a successful
  stop.
- Probes require real inference output and a valid terminal event; an empty
  object, truncated stream or first text delta alone is not considered live.
- Model catalog parsing rejects error/request IDs and malformed JSON.
- Delayed probes re-check the current configuration snapshot before writing
  health, balance, account-slot or circuit state.
- Model comparisons obey Stealth permission and endpoint rejection, cap total
  replies at 8 MiB and do not retain upstream error text that could contain
  credentials.
- Backup previews compute effective provider additions/updates/removals and
  changed field names without values, include a configuration revision and
  reject stale previews. Removing the last explicitly watched model does not
  broaden verification to the current model.
- CC Switch usage history is explicitly opt-in from regular Settings, not just
  onboarding.
- Compaction now reports clipped text and omitted attachments accurately,
  including reused cached prefixes, and preserves exact input when disabled.
- Starting the edge light could schedule two animation callbacks because both
  initial sizing and startup requested a frame. The scheduler now holds one
  pending callback and resumes when the system's reduced-motion preference
  changes. The dashboard smoke test exercises both preferences explicitly and
  waits for the selected corner radius to reach the rendered surfaces.
- The mascot notice loader now treats an unavailable or malformed notice
  response as an empty notice list, so the unpaired dashboard cannot crash
  while the management session is being established.
- Boolean setting switches no longer display an optimistic value before the
  backend confirms a save. A failed save plus failed refresh cannot falsely
  claim Privacy Guard is enabled. Pending switches are disabled and duplicate
  writes are rejected. Dashboard tests await completion, exercise slow saves
  and simulate both failure paths rather than relying on a 200 ms sleep.

## Alpha 2A follow-up

The later Alpha 2A commit is retained through a further merge. Its desktop
changes locate sibling development builds, reuse an existing Windows browser
dashboard from the tray, and keep full-height window controls visible in narrow
windows. Browser reuse is limited to launches from the current backend so its
first launch can deliver a fresh management pairing after a restart.
Browser reuse also matches a non-secret, per-backend window identity that is
applied only after a successful paired state request, not a generic page title.
This prevents later tray clicks from selecting another backend, an expired
dashboard or an unpaired tab. The pairing smoke test covers the title lifecycle.
Windows builds enable the static MSVC runtime, including package builds
whose environment flags override Cargo configuration. PE inspection confirms
that neither executable imports the separately redistributed VCRUNTIME/MSVCP
DLLs. The desktop shell still imports the
[Universal CRT supplied by Windows 10 and 11](https://learn.microsoft.com/cpp/windows/universal-crt-deployment);
this is not a claim of a completely static Windows binary. Install guidance
distinguishes those proposed 2.1.0 packages from the published 2.0.4 assets
that still require the separate redistributable.

Its relay compatibility cases revealed additional gaps. Auto negotiation now
recognizes disabled-format replies, localized endpoint refusals and relay
conversion errors. It can offer Messages for any model and Gemini for a generic
relay. A home page returned as HTTP 200 becomes an endpoint error, preventing
false inference success and allowing permitted negotiation. The source's HTTP
matrix is adapted to the existing isolated fixtures and exercises text, tools,
streaming, ordinary replies, learned routes and unrelated errors for all four
upstream formats. It uses 880 configurations and two passes per configuration.
Small independent batches prevent the intentional 512-entry hint limit from
invalidating another case's second pass. Per-request deadlines report the
configuration and attempted endpoints instead of an opaque fixture timeout.

Parameter, image, credential, balance, quota and missing-model errors are not
endpoint refusals, even when they mention an API name or documentation URL.
Regression tests cover those negative cases, localized refusals, hint expiry,
cache bounds, explicit selections and stream-specific learning. The signature
cache's capacity test now uses a local cache so it cannot evict another test's
replay fixtures while the suite runs concurrently. Its production retention
and size limits are unchanged.

The final December 30, 2026 dependency scan also found the newly published
RUSTSEC-2026-0740 and RUSTSEC-2026-0741 advisories in the Linux D-Bus stack.
Both lockfiles now select `zbus`/`zbus_macros` 5.19.2, `zvariant` 5.15.2 and
`zvariant_utils` 4.2.1, without unrelated dependency updates. A repeat scan
against RustSec database `55fbfd28e673c42dbf029e5ad0271f8b8c68d22f` reports
zero active vulnerabilities in either workspace. Maintenance notices remain
for `chrono` (backend only), `zbus_names`, `zvariant` and `zvariant_derive`;
they are not suppressed or represented as active vulnerabilities.

The integration retains the existing per-request candidate plan, bounded
endpoint/model/client/streaming hints, explicit protocol selections, and the
Stealth protocol-retry switch. The source's global format caches and implicit
override of an explicitly selected protocol would bypass those settings.
Anonymous inference continues to use empty credentials on validated loopback
addresses. Unspecified bind addresses and arbitrary `.localhost` names are not
treated as authenticated destinations.

Most remaining 2A audit repairs were already covered by the integration,
including session-family restrictions, keyless readiness, schema normalization,
rate-limit aliases, IPv6 removal, skill and plugin validation, stale UI state
and package path checks. The stronger schema and OAuth implementations remain
in place. Additional JSON-fetch failure handling, empty catalog selection,
model-note guards and setup timing checks complete the remaining UI changes.
Source/package metadata stays consistent at 2.1.0.

## Protocol coverage matrix

The router chooses native pass-through whenever the selected provider and
request agree. Otherwise it translates through bounded, typed adapters.

| Client input | Native upstream | Cross-protocol behavior | Limits |
| --- | --- | --- | --- |
| Chat Completions | Chat Completions | Responses, Messages or Gemini adapters | Vendor-specific reasoning and server tools may be lost |
| OpenAI Responses | Responses | Chat, Messages or Gemini adapters | Responses event details are normalized; incomplete/cancelled streams stay failures |
| Anthropic Messages | Messages | Chat, Responses or Gemini adapters | Signed thinking blocks cannot be synthesized |
| Gemini `generateContent` / `streamGenerateContent` | Gemini | Chat, Responses or Messages adapters | Nested/project resource paths are preserved; thought signatures and native token counts require Gemini-native routing |

Tool calls, ordinary text, images represented as data URLs and common streaming
frames cross these paths. Native token accounting and vendor-specific
signatures/blocks remain available only on matching native paths. The router
does not claim complete parity with every vendor extension.

Provider evidence used for the compatibility corrections:

- [llama.cpp server](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
  documents `/v1/responses` and default port 9931.
- [Vercel Codex](https://vercel.com/docs/ai-gateway/coding-agents/openai-codex)
  documents `/codex/v1`.
- [DeepSeek Responses](https://api-docs.deepseek.com/api/create-response/),
  [Kimi](https://platform.kimi.com/docs/api/responses.md),
  [StepFun](https://platform.stepfun.ai/docs/en/api-reference/responses/responses-create),
  [SambaNova](https://docs.sambanova.ai/docs/en/features/responses),
  [MiMo](https://mimo.mi.com/docs/en-US/api/chat/responses-post.md),
  [MiniMax](https://platform.minimax.io/docs/api-reference/responses-create.md),
  [Ollama](https://docs.ollama.com/api/openai-compatibility) and
  [DeepInfra](https://docs.deepinfra.com/apis/responses.md).
- [Google OpenAI compatibility](https://ai.google.dev/gemini-api/docs/openai)
  is the distinct `/v1beta/openai/` path, not native Gemini `generateContent`.

## Verification method and remaining limits

The verification used synthetic credentials, disposable profiles, local HTTP
fixtures for all 67 provider presets and realistic JSON/SSE/error fixtures.
The final local results are:

- Backend tests: **374 passed, 0 failed, 7 ignored**. The ignored tests need
  optional installed harnesses, real profiles or separately enabled fixtures.
- Relay HTTP matrix: **880 configurations, two passes each**, covering all four
  client and upstream formats, streaming, tools and refusal/error handling.
- Desktop shell tests: **2 passed**. Strict Clippy passes in both workspaces.
- Offline Node plugin tests: **28 passed, 1 optional installed-OpenCode probe
  skipped**. The Rust wrapper allows 60 seconds for this whole test suite;
  production plugin actions keep their 15-second deadline.
- Chromium dashboard and pairing smoke tests pass, including slow/failed
  setting writes, duplicate submissions, occupied ports and paired-window reuse.
- Both Rust format checks, integration-wide whitespace checks and tracked-file
  secret checks pass. No generated profiles, binaries or private reports are
  included in the source diff.
- Both dependency audits report zero active vulnerabilities against the
  recorded RustSec database. Maintenance notices remain visible. Locked Linux
  dependency resolution also selects the patched D-Bus stack.
- Locked package-environment release builds pass for both Windows executables.
  Both report version 2.1.0 and pass ASCII and both-offset UTF-16 profile-path
  scans. Normal/delayed PE imports contain no separately redistributed
  VCRUNTIME/MSVCP DLLs; the shell still uses the Windows-supplied Universal CRT.
- The portable ZIP passes its explicit contents allowlist. Shortcut selection,
  locked-install rollback and source/package version checks also pass.

Hosted Linux and installer compilation remain CI responsibilities; Inno Setup
is not installed on the development machine. No release or tag was created.

The following are deliberately not claimed:

- live vendor inference or quota behavior;
- every provider/model combination beyond the synthetic protocol fixtures;
- cryptographic provenance of the historical Alpha ZIP;
- encrypted local settings/backups or a plugin sandbox;
- unrestricted LAN safety or management authentication for untrusted clients;
- Authenticode signing or a SmartScreen bypass;
- perfect semantic equivalence for vendor-specific reasoning, signatures,
  server-side tools or multimodal extensions.

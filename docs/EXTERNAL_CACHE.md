# External Cache

External Cache is an opt-in **exact-response** cache for repeated inference
requests. It saves upstream cost when the same provider route, request body and
relevant headers are sent again within the configured TTL. It is not a
semantic cache and does not extend a provider's native prompt cache.

Enable **Keep answers on this computer** in **Settings → Caching**. Leave
**Cache name** blank to use `~/ExoProxy/external-cache`, or name a private
subfolder there (up to 64 ASCII letters, digits, hyphens or underscores).
Absolute paths, traversal, reserved device names, links and junctions are not
supported. Old path settings stop cache access until changed; old entries
outside this folder are not moved or deleted. A previous single-component
folder name now refers to a subfolder under the new root.

## What is cached

- Successful HTTP `200` responses only.
- The SHA-256 key covers the resolved provider and model, provider settings,
  model block list, URI, headers and request body at the proxy boundary.
  Credentials contribute to the digest. The cache stores no raw request
  headers. A changing request ID or session header can reduce the hit rate.
- Lookup runs after routing and model policy checks. A change to a plugin
  route or model selection cannot reuse an entry for a different target.
- Both JSON and SSE responses. A miss is teed to the client as it arrives and
  is written only after a complete response within the 8 MiB per-response cap.
- TTL is clamped to 30 seconds–7 days; the entry cap is 1–5000. Expired and
  oldest entries are removed on lookup/store.

Cache entries are two files per response: `<sha256>.meta.json` and
`<sha256>.body`. On Unix they are created with user-only permissions. The
cache can contain prompts and model output; keep the directory private and
clear it when changing providers, notes or credentials.

## Bypass rules

The cache is bypassed when any of these is true:

- **Privacy Guard** is enabled (the request contains reversible placeholders;
  replaying a response without the matching private map is unsafe).
- The request has `Cache-Control: no-store` or `no-cache`.
- The request has `X-Exo-Cache: bypass`.
- The response is not a successful 200, is composed of more than 8 MiB, or
  is interrupted before completion.
- Decacher is active for this provider, or a retry uses a fallback model or
  provider. A fallback response never populates the primary route's cache.
- A JSON response reports an error, or an SSE stream reports an error or
  lacks a recognized completion event. Unrecognized stream formats pass
  through without being stored.

A hit carries `X-Exo-Cache: HIT` and is returned as `Cache-Control: no-store`.
A miss that reaches the upstream carries `X-Exo-Cache: MISS`; streaming chunks
are still delivered normally.

## Local API

| Route | Purpose |
| --- | --- |
| `GET /_api/cache/status` | Directory, entry count, bytes, TTL/entry limits and hit/miss/write counters. |
| `POST /_api/cache/clear` | Remove generated cache files without deleting unrelated files in the directory. |

Both routes require the paired dashboard session. Clearing removes entries
from the selected folder with a recognized metadata record and a 64-digit
hexadecimal key. It leaves unrelated files, orphaned bodies and unrecognized
metadata alone. Keep each folder private.

## Limitations

This is deliberately conservative: no cross-user cache, no semantic matching,
no compression of stored responses, no encryption at rest and no automatic
migration of cache entries between Exo Switch versions. It should be cleared
after provider credentials or routing instructions change. For provider-native
prompt caching, use the provider's own cache controls; Decacher is the opposite
feature and intentionally invalidates prompt affinity.

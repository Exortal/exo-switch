# Model-check concurrency and provider limits

Model verification uses a shared request budget for each provider. This covers
fingerprinting, optional capability checks, native token counters and real
local-client executions. It does not change normal proxy traffic, provider
balance checks, public reference downloads or other running Exo instances.

## Choose a policy

Open **Model checks → Audit options → Concurrent requests**.

- **Dynamic**, the default, starts with one in-flight request. Successful
  requests gradually raise the limit, to an application maximum of 32.
- **Fixed cap: 1–32** starts at the selected limit rather than discovering a
  starting point. Exo never raises it above that cap, but can lower it when
  the provider throttles. Use **1** for strictly sequential providers.
- **Requests per minute: 1–6000** spaces request starts, including retries
  and counter calls. For example, 30 allows one start every two seconds.
  **0**, the default, leaves explicit RPM pacing off and responds to provider
  throttles and supported request-window headers instead.

These settings do not send extra discovery prompts. They control the requests
already selected in the plan. Dynamic is a conservative heuristic, not a
provider-limit lookup: concurrency, RPM, token limits and exhausted account
credit cannot always be distinguished from an error response. Set a known
concurrency/RPM limit explicitly when available.

Manual preferences are saved per provider in this browser. Old **One by one**
preferences migrate to a fixed cap of 1. Old API clients can still send
`one_by_one: true`; it takes precedence over the audit's concurrency field.

**Scheduled plan** has independently saved settings. Its cap/RPM applies
separately to each provider, and each provider learns its own dynamic budget.
Legacy schedules now use dynamic concurrency but still enable no additional
checks, downloads or automatic extension. Manual changes never silently alter
the saved schedule.

## Work that can overlap

Fingerprint rounds generate three fresh challenges per round. Requests from
the initial rounds can overlap, while answers retain their original round
and prompt positions. Automatic extension is decided only after the initial
wave finishes; extended rounds use another fresh wave.

Independent capability checks and passes can overlap. Within a check, dependent
steps stay ordered: tool invocation before its result follow-up, sample/baseline
and native token comparisons, and the classifier's adaptive probes and final
control. Public Pelican references share a per-target cache, so parallel passes
do not multiply the documented gallery retrieval budget.

Model targets remain queued one at a time for a readable report. Pending targets
on the same provider retain the learned budget for that batch. Prompt-test
comparisons also share the budget when they use that provider; different
providers can run independently. If overlapping plans specify different caps
or RPM values, the most restrictive active/queued setting wins. Budgets are
scoped to the provider ID, endpoint and credential configuration, kept in
memory and discarded after the batch finishes. Credentials are not written
to pacing reports.

## Throttling and retries

A 429 is retriable unless its bounded error body explicitly identifies a
billing/quota failure. Explicit concurrent-request rejections on 400, 403,
409 or 503, and a 503 carrying Retry-After, are also recognized. Arbitrary
authentication, permission and transport failures are not treated as throttles.

On a throttle, Exo halves the working concurrency limit, never below one.
Successful requests gradually restore capacity, never above the configured
cap. Responses already in flight before a throttle cannot immediately undo
the reduction. Already-sent requests cannot be recalled.

- Retry-After supports integer seconds and HTTP dates. Without it, a depleted
  request-window reset supplies the wait when available; otherwise backoff
  uses one, two and four seconds. A zero delay still waits at least 50 ms to
  avoid a busy retry loop. Concurrent rejections share a cooldown.
- Each request has at most three rejection retries. The provider batch also
  stops after four consecutive rejected windows without a fresh success, so
  many queued checks cannot each restart an unlimited retry cycle.
- A wait longer than 120 seconds pauses further requests for that provider
  batch and reports incomplete evidence; Exo does not shorten that wait and
  automatically retry early. Start another audit later.
- A successful response with zero remaining requests can defer further
  starts using OpenAI-style request reset durations or Anthropic request
  reset timestamps. Token-window headers are not treated as request quotas.
- Stop cancels waits and drops unfinished local requests. Changing a provider
  destination/credential or disabling its scheduled plan prevents further
  sends from that stale run when it next obtains a slot.

Retries apply only to explicit rejected HTTP requests. Exo never replays a
partially streamed answer, a broken connection, or a malformed successful
response. Such requests might already have consumed inference quota. Raw
provider error bodies are inspected only in memory and are not saved in
verification evidence. Rejected attempts may still be billable at some
providers: request estimates describe the selected plan, not a cost guarantee.

When retry limits or a permanent provider failure halt a suite, completed
observations remain evidence; unfinished checks are canceled, not marked as
passes. Reports retain configured cap/RPM, attempt and throttle counts, peak
in-flight requests and final working limit. These are model-check statistics,
not account-wide limits or provider billing records.

## API examples

The authenticated management API accepts these fields inside `audit`:

```json
{
  "targets": [{ "pid": "example", "model": "example-model" }],
  "prompts": 3,
  "rounds": 3,
  "audit": { "concurrency": 4, "rpm": 30, "tools": 1 }
}
```

Send to `POST /_api/dubias/run`. Omit the two pacing fields, or set both to
zero, for dynamic behavior without an explicit RPM cap. Invalid values are
rejected before any work is enqueued. The same fields belong in the saved
`dubias.audit` object when updating a scheduled plan.

## Regression coverage

Offline tests exercise shared/fixed/dynamic caps, a provider that admits fewer
requests than configured, bounded rejection retries, Retry-After dates and
seconds, depleted request headers, RPM spacing, cancellation during cooldown,
permit release, stale success suppression and secret-free reports. Dashboard
smoke covers the controls, separate schedule settings and legacy preference
migration. All provider requests in these fixtures stay on loopback.

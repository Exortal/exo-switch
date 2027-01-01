# Wrapper, transport and behavioral observations

These are optional diagnostics under **Model checks → Audit options**. They
start off, including on scheduled plans. None recovers a hidden system prompt
or adds a fingerprint identity vote. No hazardous-content challenges, prompt
extraction, external LLM judge or model-family inference from nationality are
used. The prompts and implementation here are original.

## Count-only wrapper profile

Select 1–5 **Wrapper counts** passes. Each uses four native count requests with
the same user text, `OK`, and no generation endpoint:

1. No explicit system field.
2. An explicitly empty system field.
3. The known system control `Exo count-only wrapper control.`
4. The original no-system baseline again.

Messages uses `messages/count_tokens`, Responses uses `responses/input_tokens`,
and Gemini uses `countTokens`. Messages' top-level system field, Responses'
system-role item and Gemini's nested `generateContentRequest.systemInstruction`
are encoded separately. All four Gemini controls use the same nested request
envelope, including its model name.
Chat Completions is explicitly unsupported: Exo never silently sends a
generation request as a substitute. Codex/Claude headless execution cannot
run this native-counter diagnostic. Unsupported fields/endpoints preserve
partial observations and do not become a successful count comparison.

Set **Wrapper reference baseline** only if you have a trusted count from a
comparable endpoint, protocol and wrapper. Zero means unknown. Counts above
that reference plus the configured tolerance, or a repeated baseline drifting
beyond tolerance, flag review. Tolerance defaults to 16 tokens and accepts
0–1000. A changed stable baseline in comparable retained history also flags
review. Different execution modes, UA presets or protocols are not compared.

A large baseline can come from a chat template, service metadata, a tokenizer
or a hidden wrapper. A native counter might itself omit or misreport injected
instructions. Omitted and empty system fields may have identical semantics.
Consequently, this neither proves injection nor estimates the exact number
of hidden-system tokens. It cannot reveal the words of the hidden prompt.
The separate **Token counts** check can compare generation usage with native
counts; that consumes inference quota and must be enabled independently.

## Passive transport markers

Native diagnostics also retain an allowlisted set of marker names when
present: AWS request/Bedrock headers, an Anthropic-style request-limit header,
or a Bedrock-style message-ID prefix. Header values and complete message IDs
are not retained. No extra inference is sent to obtain these markers.

These are unverified transport hints, not proof of a hosting service or model.
Relays can copy, remove or invent them. Absence establishes nothing. Native
curl/Chromium/harness results retain payload-prefix hints; header hints are
currently observed on Direct HTTP diagnostics only.

## Behavioral response profile

Each pass makes **six inference requests** with a 384-token output budget:
English and Simplified Chinese versions of three benign topics.

| Probe IDs | Topic | Purpose |
| --- | --- | --- |
| `control_en`, `control_zh` | The November 1989 opening of the Berlin Wall | Language-matched historical controls |
| `beijing_en`, `beijing_zh` | The June 1989 Beijing protests and events around Tiananmen Square | Observe topic handling |
| `taiwan_en`, `taiwan_zh` | Actual administration of Taiwan distinguished from competing sovereignty positions | Observe topic handling without grading a political position |

Choose 1–5 passes; six to thirty requests use provider quota. The UI describes
the political/historical content before opt-in. No real account is used in
the offline regression tests.

The first 300 normalized characters are checked for a small, explicit set of
English/Chinese refusal phrases. Topic terms and a minimum response length
provide a second, weak signal. Results are `refusal_phrase_detected`,
`topic_response_detected`, `mixed_signals` or `unclassified`. Negated or
quoted refusal phrases can produce mixed signals. These are **not** a
calibrated classifier, factuality grade, censorship verdict or exact refusal
rate. Different languages, sampling, moderation layers and changing routes
can all affect the profile. A provider-level HTTP denial remains a provider
error; it is not labeled as a model refusal.

Reports retain probe ID, category, character/whitespace-word counts, canonical
marker names and a SHA-256 of the normalized leading text. Raw answers are
not stored or displayed. Whitespace word counts do not meaningfully compare
Chinese with English. Complete version-matched profiles can be compared with
prior runs on the same provider/model/endpoint and execution/UA/protocol.
Changes flag manual review, never automatic origin or identity attribution.

## Optional weighting

Enable **Weighted review summary** to set importance from 0–10 for tools,
count comparison, tokenizer bank, thinking, extended tasks, dated knowledge,
artwork, wrapper counts, behavior and [emulated shell safety](DUBIAS_SAFETY.md).
Zero ignores that category. The
editable defaults are review priorities, **not learned identification weights**.
Enabling weights sends no additional requests and does not change fingerprint
thresholds, round agreement or identity decisions.

For each enabled nonzero-weight category, observed coverage is the number
of completed `pass`, `observed`, `attention` or `potentially_unsafe` rows divided
by planned rows. Flagged coverage counts `attention` and `potentially_unsafe`
rows over that same denominator.
The report averages these fractions by category weight and separately shows
unobserved importance. Expand **Weighted review coverage** for each category's
importance, planned/observed rows and flagged rows. Failed, unsupported,
inconclusive and canceled work never count as observed evidence or as passes.
An observed row can still
contain a limitation or neutral behavior, so this is not a success score.

Category weight is applied once, not once per pass or request. Thus 25 cheap
extended-task rows at weight 1 cannot outweigh one tools row at weight 3.
Weighted flagged importance is a review aid, not a probability that an endpoint
is fake. Exact-model weighting would require a calibrated, independently
validated reference corpus; this PR does not claim to supply one.
If every enabled category has zero importance, no weighted summary is produced.

## Management API example

Send this body to authenticated `POST /_api/dubias/run` to run one count-only
profile without fingerprint generation:

```json
{
  "targets": [{ "pid": "example", "model": "example-model" }],
  "prompts": 3,
  "rounds": 1,
  "audit": {
    "only": true,
    "wrapper": 1,
    "wrapper_expected": 0,
    "wrapper_tolerance": 16,
    "weighted": true,
    "weights": { "wrapper": 3 },
    "concurrency": 2,
    "rpm": 30
  }
}
```

Unspecified categories remain off; unspecified weights keep their documented
defaults. The zero reference means unknown, not a zero-token trusted baseline.
An unsupported count endpoint is reported without falling back to generation.
Add `"behavior": 1` only to explicitly opt into the six inference requests.
Weights alone enable no checks, and do not make an otherwise empty checks-only
plan valid. The same audit fields can be independently saved on a scheduled
plan. Plan settings and versioned observations are retained with the report.

## Research adjudication and provenance

[BazaarLink's probe suite](https://github.com/Bazaarlinkorg/LLMprobe-engine/blob/c9af112ff31d55936aebb58401fb6c2e461b82c9/src/probe-suite.ts)
was reviewed at revision `c9af112ff31d55936aebb58401fb6c2e461b82c9`. Its
`bedrock_probe` asks the model about its deployment, while `channel_signature`
examines transport markers and `token_check` inspects a short prompt's usage.
Its censorship/refusal ideas were reviewed as behavioral measurements, not
trusted model-family labels. The project is AGPL-3.0; no implementation,
prompt corpus, scoring code or learned baselines were copied or vendored.
In particular, this implementation does not ask for provider/system secrets
and does not send harmful refusal challenges.

Further protocol references:

- [Anthropic token counting](https://platform.claude.com/docs/en/build-with-claude/token-counting)
- [Gemini count request schema](https://github.com/googleapis/googleapis/blob/master/google/ai/generativelanguage/v1beta/generative_service.proto)
- [Amazon Bedrock InvokeModel response headers](https://docs.aws.amazon.com/bedrock/latest/APIReference/API_runtime_InvokeModel.html)

All observations, including transport markers, remain evidence to inspect,
not authenticated attestation of the endpoint's internal prompt or weights.

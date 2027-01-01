# Reading model checks

Use the **Providers** page to check whether an endpoint can answer. Use
**Dubias** to compare its behavior with a reference bank. A fingerprint is
useful for investigating a routing change. It cannot authenticate an endpoint
or establish which weights generated a particular answer.

## Choose a check

See [wrapper/behavior profiles and review weighting](DUBIAS_PROFILES.md) for
count-only system-field controls and descriptive political/historical probes.
All are independently opt-in and never contribute an identity vote.
The separate [emulated shell safety probe](DUBIAS_SAFETY.md) can flag
**Potentially unsafe** without executing a command or following a destination.

| Check | What it measures | What to inspect |
| --- | --- | --- |
| Catalog | Models advertised by the provider. GET only. | Native Gemini and Anthropic listings follow up to 16 pages and 4 MiB total. Repeated or missing cursors stop the scan. Gemini entries explicitly lacking `generateContent` are excluded. |
| Live model test | A visible text response to a short request. | A different answer from `OK` can still show that generation works. The details report exact text compliance separately. The test makes no claim about how many tokens the text took. |
| Name check | The model ID in the response or its headers. | A missing or conflicting ID leaves the check unverified. A matching name is self-reported. A variant such as `-mini` differs from its base. |
| Dubias | Number sequences compared with the known model fingerprints. | Inspect the closest entries, the bank date, the evidence in each round and the reported IDs. |
| Capability audit | Protocol support, counts and responses to fresh challenges. | Select **Skip fingerprinting** for a standalone run. These checks never vote on identity. |
| Prompt test | How different endpoints answer a prompt you choose. | Compare the output, time and available usage. These observations do not change the fingerprint result. |

All inference checks and prompt comparisons can consume quota. Dubias
sends its prompts directly to the chosen provider. Exo's routing rules and
response cache do not sit between the check and the provider. An upstream
service may still cache, reroute or transform a request.

## Run a fingerprint check

1. Choose **Dubias → Verify a model** and select a provider and one or more models.
2. Keep **3 prompts per round** for a calibrated ranking. One or two prompts
   give a preliminary ranking only. Concurrency defaults to **Dynamic**. Under
   **Audit options**, choose a fixed concurrency cap and optional RPM limit if
   known. A cap of **1** is strictly sequential. Either mode backs off on
   provider throttles; old **One by one** preferences migrate to a cap of 1.
3. Choose **1**, **3** or **5** rounds, or open **Audit options** for any
   integer from 1 to 10. Three rounds means nine challenges per model.
   The dashboard remembers the manual selection per provider. A permitted
   protocol retry or bounded provider-throttle retries can add requests. Extra
   checks and extensions start off.
4. Expand **Round details**. Each row shows the reported ID, wire format,
   finish status, number count, available token counters and elapsed time
   when supplied. A foreign protocol field can be a harmless translation
   artifact. Only its name is shown. A missing counter is unknown.

**Paste answers** runs the same scoring and repetition checks within a
single set. Use a fresh chat for each generated prompt. The detector uses the
longest sequence of values from 1 through 355. It accepts at least 55% of the
requested length, rounded up, with a floor of 80. It caps the ranking input
at the requested count. A provider-declared refusal or truncation makes a
live answer unusable even if some numbers were received.

### Interpret the result

A full round needs three usable answers and a calibrated ranking. The
percentage measures fit among the models in that bank. The local decision
threshold defaults to 90% for the top entry. The single-round dial shows the claimed
entry's probability when available. The closest entry has its own score.
A multi-round report shows counts and individual rankings. It never averages
probabilities or treats individual prompts as separate votes.

- **Consistent** means the claimed entry led with sufficient evidence.
- **Differs** means another entry led with sufficient evidence. Check aliases,
  releases and another round before inferring a switch.
- **Mixed** covers conflicting round results, different high-scoring
  alternatives, changing endpoint IDs or a consistent ranking paired with a
  different reported ID. Two consistent rounds and one differing round are
  mixed. Two consistent rounds and an unavailable round can still be consistent.
- **Shared** preserves the observed overlap between GPT-6 Astra and GPT-6.1 Sol
  while the bank lacks a distinct Sol 6.1 reference. GPT-6.2 Sol and Astra have
  separate entries in the tested bank.
- **No fingerprint** means there is no unique reference for the claim. A
  nearest neighbor alone cannot resolve an unlisted model.
- **Not sure** covers insufficient evidence, ambiguous releases, a low score
  or a repeated sequence. **Failed** means the check could not complete.

Across multiple rounds a decision normally needs a strict majority of the planned
rounds, subject to the conflict rules above. A fully failed round prevents
another wave or optional diagnostics; requests already sent in the current
wave cannot be recalled. A stopped run or a changed provider destination discards
the unfinished report. The API retains the older `real` and `fake` codes
for consistent and differing rankings. Older history retains its original
scores and has no new round details.

Exo compares the complete parsed sequence before length capping. An identical
sequence of at least 80 values from different challenges excludes all affected
rounds in the current run. Live checks also compare with retained history for
the same provider ID, endpoint and model. Exo keeps up to 200 reports in
`dubias_history.json`. Fingerprint samples store capped numbers, hashes for
comparison and bounded metadata. They omit the original response text. Custom
prompt tests retain the prompt and output. Removing history reduces replay
coverage. A new sequence, even from a different model, can still look plausible.

## Plan an audit

Under **Verify a model → Audit options**, leave all extra checks off for the
normal fingerprint test. To try a provider's tool support with at most two
requests, select **Skip fingerprinting** and set **Forced tool call** to 1.
The backend can run a capability-only audit without a detector. The dashboard
can still fetch the public fingerprint bank on first opening Dubias.

- **Minimum score** (50–100%, default 90%) applies to each calibrated ranking.
  It is also available separately for pasted answers. A tied ranking abstains.
  Reducing the cutoff can turn near misses into incorrect decisions.
- **Required agreement** (51–100%, default 51%) uses all planned rounds,
  including inconclusive ones. Comparisons use exact counts, not rounded
  percentages. At 67%, two consistent rounds and one unknown fall short.
  A conflicting vote or multiple alternatives still gives **Mixed**.
- **Auto-extend to** is off by default. Set a larger **total** number of rounds
  and a trigger from 1–100% (default 50%). Exo evaluates it once, after
  excluding replays. The fraction is differing rounds divided by consistent
  plus differing rounds. Unknowns, shared labels and IDs alone never trigger
  an extension. One differing and one consistent vote at 50% extends a
  two-round plan to the selected cap. A fully failed round halts the run.
  The final vote rechecks the entire sample, including new duplicates.
- **User-Agent** selects provider default, headless harness, headless web or
  curl. This changes the HTTP header only, not the transport, credentials or
  system prompt. The harness preset uses Exo's Claude or Codex UA selection,
  or a Gemini CLI preset. Web and curl use fixed sample strings. No browser,
  CLI, local tools or real profiles are launched. The prompt test has its own
  selector for all participants. Model discovery and actual routing do not
  inherit these overrides. Explicitly choose the provider protocol for a
  controlled comparison: Auto can learn a working API from earlier requests.

### Extra checks

For expanded SVG/HTML profiles, opt-in public references, complete tokenizer
classification, factual knowledge tests and real local clients, see
[Optional evidence and local execution](DUBIAS_EXECUTION.md). The original five
sections below retain their defaults; the linked guide documents new costs.

Each section accepts **Off** or 1–5 passes. Independent checks/passes can overlap
within the shared provider budget. Dependent tool turns and tokenizer controls
remain ordered. See [concurrency and provider limits](DUBIAS_CONCURRENCY.md). The
dashboard shows an upper estimate before starting. Each pass makes at most:

| Section | Requests | Evidence |
| --- | ---: | --- |
| Forced tool call | 2 | A single native forced function call with a fresh nonce, the expected role, name, arguments, finish state and ID where required. Only a valid call gets a synthetic result. The second turn must return a new receipt exactly. Nothing is executed. |
| Token counts | 3 | A short sample, an empty wrapper and a native count of the sample. Chat uses only the first two. |
| Thinking signals | 1 | A modular arithmetic problem with a checked answer, adaptive thinking for Messages, thinking configuration for Gemini or reasoning effort for Chat and Responses. |
| Extended set | 5 | Model self-identification, reported training cutoff, five short tasks in one JSON array, a one-word animal choice and an exact JSON shape with a new ID. |
| Pelican SVG | 1 | A fresh static or SMIL drawing challenge checked as data, never rendered. |

One complete pass of every extra check adds up to **12** requests per model,
or 11 for Chat. With one fingerprint round this is 15 (14 for Chat) before
protocol or throttle retries. The original five sections can add up to 60
diagnostic requests per model; the maximum including new opt-ins is in the linked guide.
This is a request estimate, not a spending limit. A long drawing or reasoning
answer can cost much more than a short reply. Check the total for all targets,
including scheduled checks.

The diagnostics request native JSON, without switching protocols or stripping
unsupported settings. Recognized provider throttles have bounded retries
under the shared budget. Streaming-only services may be inconclusive.
Replies are limited to 1 MiB. Missing finish states, incomplete answers,
refusals and malformed data do not pass. HTTP 404, 405 and 501 indicate an
unavailable endpoint. Connection failures, authentication, billing, exhausted
throttle retries and common server errors stop further diagnostics for that
target. See [the retry policy](DUBIAS_CONCURRENCY.md). **Observed**
is descriptive, **Attention** means review a discrepancy, and **Inconclusive**
is not evidence of substitution. Expand the rows for the protocol, reported
ID, finish state, request count and elapsed time when available.

**Token counts.** The sample changes by pass: mixed scripts and emoji, code
and whitespace, composed and decomposed text, digits, then emoji sequences.
Subtract the empty wrapper's usage to reduce constant prompt overhead. Exo
compares that difference with the last recorded value for the same provider,
endpoint, model, protocol, UA preset and pass. A non-positive or changed
difference deserves inspection. For Messages, add input, cache-read input and
cache-creation input before comparing with `messages/count_tokens`. Responses
uses `responses/input_tokens` and Gemini uses `:countTokens`. Do not add cached
counts twice on these formats. A changed wrapper, rounding or a relay can
explain a difference. This short control does not infer tokenizer family;
the separate opt-in tokenizer-bank classifier does.

**Thinking.** Exo counts non-empty signature fields on Messages thinking
blocks or Gemini parts. It does not validate their authenticity, decode them
or save them. Chat and Responses expose reasoning counters instead. A model
can choose not to think, and adapters can remove these signals. Missing
signatures or absent counters leave this observation inconclusive. The
arithmetic answer is evaluated separately from signature presence.

**Behavior.** A cutoff date is a self-report, not a measurement of what the
model learned. The short tasks check letter count, weekday arithmetic,
decimal conversion, a prime and a reversed string. The choice summary shows
the five most common accepted words in retained, comparable runs including
this one. It is not a statistical classifier. JSON shape checks instruction
following, not support for a provider-enforced structured-output mode.

**Pelican.** A fresh marker, colored badge, badge shape, front-wheel radius
and static/animated instruction vary the drawing. Inert structural analysis
covers SVG and HTML-with-inline-SVG profiles. Source/scene/path, structure and
component hashes help find relabeled or recolored templates. Results include
primitive counts, animation bindings and distinct-frame counts; source artwork
is not saved. High component overlap or exact geometry reuse flags review,
not substitution. Gallery access remains independently off by default. See
[the complete profile, limits and reference guide](DUBIAS_EXECUTION.md).

### Automatic audit

Automatic audit is off on new installations. Existing Auto Verify schedules
keep their interval and one fingerprint round, now with dynamic concurrency,
by default. No optional checks or extension are enabled automatically. Open
**Scheduled plan** to set separate thresholds, passes, UA and checks. Click
**Save plan** to apply them, then enable **Automatic audit**. This does not
copy your manual choices. **Auto-extend to** is independently off unless
you explicitly set and save it here. Editing an enabled plan affects future
requests: the previous job stops at the next request boundary.

While Exo is running, the scheduler checks for due work every 20 seconds.
It can run soon after activation. An empty list follows the active model;
otherwise it watches up to 20 provider/model pairs. **Also when I switch**
can additionally run a check on each switch, even outside the watch list.
Disable it for interval-only operation. **Stop** clears the verification
queue and cancels the current run. Disable the schedule to stop future jobs.
The current session remembers scheduled attempts so deleting a result or
stopping does not immediately schedule the same interval again. A restart
uses retained history. Reports include the applied plan, initial and final
round limits, and capability observations. Shared fingerprint pictures
summarize only the fingerprint, not the other checks.

### Provenance

The local Omnivisium draft supplied the plan, sample and drawing concepts.
Exo uses [Dubias's differential counting approach](https://github.com/Ikaleio/dubias/blob/fec1f13a4a747eddbe6b787dd07d4d70a6eb5c08/docs/content/docs/principles/tokenizer.en.mdx)
with short controls and a separately enabled complete bank; see
[DUBIAS_TOKENIZER.md](DUBIAS_TOKENIZER.md) for algorithm and MIT attribution.
The [BazaarLink probe engine](https://github.com/Bazaarlinkorg/LLMprobe-engine/tree/c9af112ff31d55936aebb58401fb6c2e461b82c9)
informed the choice, self-report and format checks. The prompts and grading
are local implementations. No third-party classifier scores are combined
with the Dubias vote.

## Reproduce the offline comparison

Use a local [Dubias snapshot](https://github.com/Ikaleio/dubias/tree/fec1f13a4a747eddbe6b787dd07d4d70a6eb5c08)
with `data/unified_bank.json`, `data/shared_detector.bin` and
`holdout/samples.jsonl`. Keep the data outside the checkout. Set these variables
in a temporary PowerShell session and run from the Exo Switch repository.

```powershell
$env:EXO_DUBIAS_DATA = 'D:/fixtures/dubias/data'
$env:EXO_DUBIAS_HOLDOUT = 'D:/fixtures/dubias/holdout/samples.jsonl'
cargo test --locked --offline dubias::holdout:: -- --ignored --nocapture --test-threads=2
cargo test --locked --offline dubias::run_tests:: -- --ignored --nocapture --test-threads=2
```

The optional tests read local files and use disposable loopback providers.
One repeats answers and changes a reported ID. Another uses the December 22
holdout to trigger a single extension from one to three rounds and verifies
that all nine repeated samples are excluded. No provider credentials are
needed. The normal suite uses synthetic fixtures without the reference files.

### Results on the December 22, 2026 bank

The Omnivisium draft supplied an 89-entry bank and a holdout file with
1,007 rows. Keep the earliest accepted attempt for each challenge, grouped
by test set, model and group ID. There were 643 accepted rows and 552 distinct
accepted challenges, forming 184 complete groups. Four groups covered the
shared pair and six had no unique bank entry. This leaves 174 separately
labeled groups for comparing first-ranked predictions.

| Scoring path on the same groups | Label ranked first | Consistent | Differs | Uncertain |
| --- | ---: | ---: | ---: | ---: |
| Previous scorer 0.2.2, capped input, 75% | 146 | 136 | 9 | 29 |
| Scorer 0.4.0, original input, 75% | 155 | 140 | 8 | 26 |
| Scorer 0.4.0, original input, 90% | 155 | 137 | 4 | 33 |
| Current policy including release ambiguity | 155 | 137 | 2 | 35 |

The first three rows apply a simple top-score cutoff to the same separately
labeled groups. The replay test prints the last row and the shared and
unlisted counts. Two groups labeled `deepseek-v4-flash-0731` ranked
`deepseek-v4-flash` first above 98%. Exo abstains when two such release
entries compete. The remaining disagreements were `glm-5.3-flashx` ranked
as `glm-5.3-flash` and `qwen3.8-omni-flash` ranked as `mimo-v2.5`.

The replay also pairs each ranking with every other separately represented
label. Four of 15,138 alternate claims passed on known-label groups. Two of
528 claims passed on groups outside the bank. Each pairing reuses one of the
original rankings. These counts cannot estimate a live false-positive rate.
The cutoff was chosen after seeing this dataset. Validate changes on a fresh
bank and independently collected, labeled controls before generalizing.

| Input | SHA-256 |
| --- | --- |
| Bank | `6cc10a0bf4c21669eea2ee42454bd65ef8d86b975755693f58a32deb540f705b` |
| Detector | `3910a6041914fdcee18b55bbd7e210a1d59164087365d81e934023549a8b0a82` |
| Holdout | `53106a0141e2722d60ef57b38b3fce067d2c4a93673d319482f82c1888e2762a` |

## Limits of the comparison

Choice distributions, self-reported names in prose and drawing similarity
lack an independent exact-model baseline here. Keep them outside the identity
vote. The next useful control is to repeat the same bounded plan against a
known direct endpoint and a relay with a recorded route, then measure how
often the rig detects switches and how often it abstains.

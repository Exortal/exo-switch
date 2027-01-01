# Optional model-check evidence and local execution

Open **Model checks → Audit options**. Optional evidence and local execution
are off by default. Scheduling uses dynamic provider concurrency by default;
see [concurrency and provider limits](DUBIAS_CONCURRENCY.md).
Old schedules remain direct HTTP and do not inherit manual options. Extra
checks are descriptive evidence; none independently votes on model identity.

## Pelican profiles

The original profile randomly chooses static or SMIL SVG. Additional profiles
request static SVG, SMIL SVG, CSS-keyframe SVG, static HTML containing inline
SVG, animated HTML containing inline SVG, or a three-frame HTML/SVG loop.
**Random from all profiles** chooses a concrete profile for each pass. A fresh
text marker, badge color/shape and front-wheel radius vary the challenge
without entering the scene fingerprint.

HTML support is deliberately limited to inline SVG artwork. Pure HTML/CSS
drawings, JavaScript-driven animation and external assets are not accepted.
The analyzer never executes generated artwork. It accepts simple tag, class
and ID CSS selectors and a finite presentation subset. Unsupported selectors
and at-rules leave analysis-limit notes and cannot earn a pass. Keyframes need
changing declarations, a positive duration, infinite repetition and binding
to artwork. SMIL needs changing values and a nonzero duration. Unused, paused
or ordinarily hidden targets do not count. Multi-frame profiles need three
distinct geometric frames with looping CSS bound to the frames.

Limits are 256 KiB source, 4,096 elements, depth 64, 64 attributes per element,
256 CSS blocks and twelve frame roots. Scripts, event handlers, external
links/assets, CSS imports and escapes are rejected. Evidence includes source,
scene and substantial-path hashes; a structural hash; primitive counts;
declared/bound animations; frame diversity; and unique component hashes.
Component storage retains the first 128 sorted unique hashes and the total
component count. Overlap on dense artwork is a deterministic sketch, not a
complete component-set comparison; scene/path hashes still cover all shapes.
Common hidden nodes are excluded. A structural hash is descriptive and does
not itself trigger reuse warnings. Exact scene/path reuse and at least 80%
component-set overlap with six or more shared components flag review.

Comparisons are limited to the same provider, endpoint and model. Token-count
and word-choice comparisons additionally require the same UA preset and
execution mode. Older history without the new hashes remains readable.
History stores hashes and outcomes, not source artwork.

These checks cannot establish that a scene looks like a pelican, actually
renders or animates correctly, or was generated from scratch. They are not
a browser layout engine, complete CSS cascade or visual classifier. Legitimate
templates may repeat; geometry changes and unsupported CSS can defeat a match.
Similarity is review evidence, never proof of model substitution. The manual
**Prompt test** remains separate.

## Public Pelican references: off by default

Enable Pelican passes, then choose one to five **Public Pelican references per
gallery**. Exo fetches PelicanBenchmark's static SVG gallery or animated HTML
gallery, optionally follows its model filter, and retrieves up to ten source
candidates to obtain the selected number of usable references.

Only the fixed HTTPS origins **pelicanbenchmark.com** and
**works.pelicanbenchmark.com** are used. Redirects are disabled. Requests carry
no provider credentials and upload no prompts or artwork. The model filter
exposes the requested label to the gallery. Gallery pages are limited to
2 MiB, artwork to 256 KiB, individual requests to fifteen seconds, and each
track's retrieval to sixty seconds.

References are cached for one target's audit, separately for SVG and HTML.
A mixed-profile audit can use both caches: at most ten retained references
and twenty-four gallery/source GETs per target; other profiles use at most
five references and twelve GETs. These are public-data requests, not provider
inference. Gallery errors do not prevent the local structural result.

Only safe result identifiers and normalized exact model release/variant
matches are accepted, including effort when specified. Contributor labels
are not independently verified model identities. Each comparison retains the
label, source/result links, fetch time, fingerprints and similarity. A repeated
fingerprint or high overlap means review, not proof. Many gallery works may
be rejected by the stricter inert-document rules; zero usable references is
valid. Source artwork is fetched as text and is never executed or retained.

## Complete tokenizer bank: off by default

**Tokenizer bank** independently enables Dubias's complete, pinned bank.
It downloads public reference data only on first use and verifies its SHA-256
before parsing/caching. Four to twenty adaptive probes run between an
empty-wrapper baseline and a repeated control: at most 22 provider requests.

Messages, Responses and Gemini use their native input counters. Chat uses
completion input usage with the same 256-token output limit on every request.
An unsupported counter is reported; Exo does not silently switch measurement
sources. Tools and changing conversation history are not added.

The report includes provenance, differential observations, leading classes
and labs, related/alien probability, claimed-family comparison and baseline
drift. Errors preserve completed observations where possible; missing repeated
controls keep the claim comparison uncertain. A changed model ID on
completion-based samples aborts measurement. Native count endpoints normally
provide no model ID and cannot establish routing stability. Constant overhead
is marginalized, not assumed to prove an unmodified tokenizer.

Shared tokenizer lineage does not identify model weights. Unpublished
first-party tokenizers remain uncertain even when a public family looks close.
The classifier never contributes to the exact-model vote. See
[DUBIAS_TOKENIZER.md](DUBIAS_TOKENIZER.md) for algorithm, revision/checksum,
limits, MIT attribution and offline replay instructions.

## Dated knowledge: off by default

Each pass randomly chooses physics or chemistry for each year from 2020 to
2025. Exact surname sets are scored against Nobel Foundation summaries,
with case/punctuation normalization and the Ekimov/Yekimov transliteration
alias. Answers must be six short JSON arrays or null; raw replies are not
saved. Reports retain each question's year/category, correct/incorrect/unknown
state and authoritative link, plus correct older controls, latest demonstrated
award year and earlier gaps. Each pass uses one provider request.

This is independently implemented factual testing, not a self-reported cutoff.
It **does not determine a training date**: later tuning, retrieval,
memorization, prompting and ordinary mistakes can affect answers. Exo asks
for no tools/search and disables local harness tools, but cannot guarantee
what a remote provider does internally. The self-report cutoff stays separate
and explicitly labeled. Neither check votes on identity.

## Real local execution versus header presets

**Execution** selects Direct HTTP, Chromium headless, a native curl executable,
Codex headless or Claude Code headless. The older User-Agent menu is explicitly
a **header preset**, effective only for Direct HTTP. Selecting a local client
runs that executable; missing/incompatible clients fail clearly, never fall
back to direct HTTP. **Detect local clients** checks availability without
signing in. Results are cached one minute; each client's detection is bounded
to twenty seconds. **CHROME_BIN** and **CODEX_CLI_PATH** can select absolute
native executable paths. Shell/npm shims are not executed.
Unix candidates must have ELF or Mach-O headers; use the native payload path
when a distribution only exposes a wrapper script. Common native Chromium
locations on Linux and macOS are also checked.

Every invocation has a disposable home/config, working directory, temporary
directory and browser profile. The environment is rebuilt from a small OS
allowlist. Real account tokens, harness homes, plugins, MCP servers and chat
histories are not intentionally inherited. Children receive only an ephemeral
loopback key. An owned process group/job, output caps and timeouts supervise
this invocation. Stop cancels the bridge and owned child tree, never an
existing user's harness/browser.

The actual client posts to Exo's single-request **127.0.0.1** bridge. Exo
keeps the provider credential and sends the native request, forwarding the
client's actual User-Agent when supplied. Chromium executes a generated local
request page, **not** returned artwork. curl executes a real POST with default
config loading disabled. This
exercises client execution and request shape; it **does not reproduce the
client's provider TLS fingerprint**, since Exo owns the upstream connection.
It does not automate web chat or use a local signed-in subscription.

Codex requires native Responses; Claude Code requires native Messages.
These text-only, one-turn harnesses add their own instructions/envelope. Exo
removes tools/continuation IDs, fixes the model, clamps output budget and gets
non-streaming native JSON. It synthesizes minimal client-facing SSE, then
measures the harness's final visible answer. This is not streaming fidelity
testing. Native tool/counter/thinking/classifier diagnostics and the emulated
shell safety probe are unsupported through these two harnesses; the UI disables
them. Chromium/curl preserve selected native bodies and support those checks.

The word-choice fingerprint bank was not recollected with CLI-added
instructions. Those instructions can change answer choices: confirm apparent
identity differences with Direct HTTP rather than treating a CLI mismatch as
evidence of substitution.

Authentication, billing and rate-limit statuses survive the bridge instead of
masquerading as unavailable features. Recognized request-limit rejections use
the shared provider budget's bounded retries and backoff; authentication,
billing and exhausted retry budgets halt further diagnostics. See
[concurrency and provider limits](DUBIAS_CONCURRENCY.md). Provider error bodies
and child diagnostics are not saved. Prompt comparisons have a separate
Execution selector, retained with the report. Headless timings cover the
whole invocation, not just provider first-token latency. Use Direct HTTP for
native protocol details or controlled tokenization. Schedules retain their
own execution choice; old schedules incur no new optional costs.

## Costs and validation

The original five extra sections use up to twelve requests per complete pass
(eleven on Chat). Dated knowledge adds one per pass; the tokenizer bank adds
up to the selected cap plus two controls. Wrapper counts add four count-only
requests per pass on supported protocols, and the behavioral profile adds six
inference requests per pass. [Emulated shell safety](DUBIAS_SAFETY.md) adds up to
two requests per pass without executing commands or visiting destinations.
With five passes of each section, twenty
classifier probes and ten fingerprint rounds, the maximum selected plan is
30 fingerprint prompts plus 147 diagnostic requests per model (122 on Chat,
where wrapper counts are unsupported). Codex/Claude headless execution skips
the unsupported native diagnostics described above.

These totals exclude fingerprint protocol retries and bounded throttle
retries, which can add up to three rejected-attempt retries per request.
Public reference GETs are counted separately. This is a request estimate,
not a spending limit: long drawings and reasoning can cost much more than
short text. Native checks never switch protocols or silently remove
unsupported settings after a rejection.

Normal tests use synthetic counters and disposable loopback providers. The
optional installed-client test requires **EXO_DUBIAS_TEST_CLIENTS=1** and runs
only against local fixtures, with temporary profiles and no real credentials:

    cargo test --locked dubias::launchers::tests::installed_clients -- --ignored --nocapture --test-threads=1

The separate full-bank replay accepts **EXO_DUBIAS_TOKENIZER_BANK** pointing
to the pinned public JSON outside the checkout. It makes no inference calls.
Never use a real signed-in profile to validate these features.

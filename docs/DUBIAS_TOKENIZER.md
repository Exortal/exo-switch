# Tokenizer classification reference

Exo Switch can compare a provider's reported input-token counts with the
complete public tokenizer classification bank from [Dubias](https://github.com/Ikaleio/dubias).
This is an optional capability check. It adds evidence about tokenizer lineage
to an audit report and does not add a vote to the model fingerprint verdict.
Two different models can use the same tokenizer, and an API can report counts
that differ from the tokenizer actually used for inference.

## Reference provenance and download

The implementation and classifier constants are adapted from Dubias revision
`899e778368c7c17dc3631ae3b6c19767683ffe1d`, specifically
`shared/tokenizer-bank.ts`, `shared/tokenizer-posterior.ts`, and
`shared/tokenizer-probe.ts`. The reference data is `data/tokenizer_bank.json`
at that revision.

| Property | Pinned value |
| --- | --- |
| Schema | `tokenizer-bank-v1` |
| Generated | September 30, 2026 |
| Archived tokenizers | 290 |
| Candidate strings | 280 |
| Selected probes | 72 |
| Tokenizer classes | 62 |
| SHA-256 | `6dbf15a693deabfc36c4dfab9da64e9cdeee518f54eecf9cc69567ff5af26723` |

The bank is downloaded only after classification is explicitly enabled. Its
request goes to the fixed, revision-pinned `raw.githubusercontent.com` URL.
There are no redirects, the response must be HTTP 200, the timeout is 30
seconds, and the size limit is 128 KiB. The checksum and complete schema are
checked before a provider request is sent. Provider URLs, API keys, prompts,
model responses and the user's selected model do not enter the bank request.

Validated reference data is cached under `ExoProxy/dubias/` with a name derived
from the pinned checksum. The cache is revalidated when loaded in another app
session. A corrupt cache triggers a fresh download; it is never used as an
alternative reference. A read-only cache directory does not prevent a run when
the reference can be downloaded. The public bank is not committed into this
repository. Updating it requires a reviewed code change to the revision and
checksum together.

## Measurement and scoring

Every request contains the same wrapper with either an empty payload or one
selected probe string. The first empty payload measures the request overhead.
The classifier compares each sample's input count against that baseline and
the class's archived differential count. Alternative counts from members of
the same class are retained rather than rounded into a single expected value.

The scoring hypotheses are:

- A known tokenizer class, with a total prior probability of 0.8.
- An unlisted tokenizer related to a known class, with a total prior of 0.1.
- An unrelated, unlisted tokenizer, with a prior of 0.1.

Known and related hypotheses marginalize over session contamination-rate
grids. Each residual uses a narrow/wide two-sided geometric mixture and a
small probability floor. Hidden overhead is fitted within three tokens of the
first baseline. Baseline residuals use the same noise model under every
hypothesis so overhead noise alone does not become evidence of an unknown
tokenizer. The unrelated hypothesis follows the smoothed spread of all class
counts for each probe.

Probe selection greedily maximizes a pairwise Bhattacharyya information-gain
surrogate, including unknown hypotheses after observations become available.
Selection starts with all classes and then keeps up to 24 leading classes.
Only a single probe is outstanding at a time. After at least four completed
probes, classification can stop when the leading known class or the aggregate
unknown hypothesis reaches 99% posterior. The configured budget caps the run
at 20 probe requests. The empty baseline is repeated after the probes.

The report retains the baseline counts, differential observations, bank
revision and checksum, leading class probabilities, unknown probability,
vendor-level summaries and the selected model's expected class mapping. A
different repeated baseline marks the comparison uncertain even if the
numerical ranking looks decisive. These posterior probabilities are relative
to this bank and noise model; they are not measured production accuracy.

## Model claim comparisons

Model aliases ignore provider prefixes and a `:tag` suffix, following Dubias.
First-party model mappings require their published tokenizer class.
Open-weight lineage aliases can also accept an unlisted relative. The four
negative-lookahead expressions in the pinned JavaScript bank have explicit
equivalent exclusions because Rust's `regex` crate does not support
look-around. No alias is silently discarded.

A published mapping is consistent at 90% compatible probability or higher,
inconsistent at 10% or lower, and uncertain between those thresholds. An
unpublished first-party tokenizer is always reported as uncertain: matching
an open tokenizer class cannot establish which private tokenizer a vendor
uses. Fewer than four observations and baseline drift also keep claim
comparisons uncertain.

Count-based evidence is sensitive to changing system prompts, provider
wrappers, image inputs, tool definitions, caching accounting, hidden routing
and dishonest usage fields. Use a direct, stable, text-only API path. The app
reports unsupported execution paths rather than emulating missing native
usage metadata.

## Offline verification

Unit tests cover adaptive selection, known and unknown hypotheses, alternative
counts, overhead fitting, baseline drift, alias exclusions, posterior
normalization, schema failures and observation ordering.

The optional full-bank test reads a previously downloaded copy without
contacting providers:

```powershell
$env:EXO_DUBIAS_TOKENIZER_BANK = 'D:/references/tokenizer_bank.json'
cargo test --locked dubias::tokenizer::tests::full_bank_replays_every_archived_class_without_provider_requests -- --ignored --nocapture
```

That fixture must match the pinned checksum. It replays every class's archived
counts through the adaptive classifier, checks the first-ranked result, and
reports the number reaching 99% within the request cap. This verifies internal
consistency with the reference bank rather than accuracy against live models.

## MIT attribution

Dubias's classifier and bank are used under the following license. Exo Switch
does not claim authorship of the bank or upstream statistical method.

```text
MIT License

Copyright (c) 2026 xqy2006

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

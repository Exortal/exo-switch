# Reading model checks

Use the **Providers** page to check whether an endpoint can answer. Use
**Dubias** to compare its behavior with a reference bank. A fingerprint is
useful for investigating a routing change. It cannot authenticate an endpoint
or establish which weights generated a particular answer.

## Choose a check

| Check | What it measures | What to inspect |
| --- | --- | --- |
| Catalog | Models advertised by the provider. GET only. | Native Gemini and Anthropic listings follow up to 16 pages and 4 MiB total. Repeated or missing cursors stop the scan. Gemini entries explicitly lacking `generateContent` are excluded. |
| Live model test | A visible text response to a short request. | A different answer from `OK` can still show that generation works. The details report exact text compliance separately. The test makes no claim about how many tokens the text took. |
| Name check | The model ID in the response or its headers. | A missing or conflicting ID leaves the check unverified. A matching name is self-reported. A variant such as `-mini` differs from its base. |
| Dubias | Number sequences compared with the known model fingerprints. | Inspect the closest entries, the bank date, the evidence in each round and the reported IDs. |
| Prompt test | How different endpoints answer a prompt you choose. | Compare the output, time and available usage. These observations do not change the fingerprint result. |

The three inference checks and prompt comparisons can consume quota. Dubias
sends its prompts directly to the chosen provider. Exo's routing rules and
response cache do not sit between the check and the provider. An upstream
service may still cache, reroute or transform a request.

## Run a fingerprint check

1. Choose **Dubias → Verify a model** and select a provider and one or more models.
2. Keep **3 prompts per round** for a calibrated ranking. One or two prompts
   give a preliminary ranking only. Use **One by one** for a rate-limited
   provider. Otherwise, the prompts in each round can run together.
3. Choose **1**, **3** or **5** rounds. That sends 3, 9 or 15 challenges per
   model for a complete check. The dashboard remembers the manual selection
   for that provider. A permitted protocol retry can add an HTTP request.
   There is no automatic extension after a mismatch. Scheduled checks still
   use one round of three sequential prompts.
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
threshold is 90% for the top entry. The single-round dial shows the claimed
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

Across multiple rounds a decision needs a strict majority of the planned
rounds, subject to the conflict rules above. A fully failed round stops
further requests. A stopped run or a changed provider destination discards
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

## Reproduce the offline comparison

Use a local [Dubias snapshot](https://github.com/Ikaleio/dubias/tree/fec1f13a4a747eddbe6b787dd07d4d70a6eb5c08)
with `data/unified_bank.json`, `data/shared_detector.bin` and
`holdout/samples.jsonl`. Keep the data outside the checkout. Set these variables
in a temporary PowerShell session and run from the Exo Switch repository.

```powershell
$env:EXO_DUBIAS_DATA = 'D:/fixtures/dubias/data'
$env:EXO_DUBIAS_HOLDOUT = 'D:/fixtures/dubias/holdout/samples.jsonl'
cargo test --locked --offline -- --ignored --nocapture replay_dubias_holdout three_rounds_against_a_loopback_replay
```

The first test reads only local files. The second uses a disposable profile
and a local HTTP fixture that repeats answers and changes one reported ID.
Neither test needs provider credentials. The normal suite uses synthetic
fixtures and runs without the reference files.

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

## Which other checks belong here?

Omnivisium's forced tool calls, token-count comparisons, thinking signatures
and fresh markers in drawings are useful **capability** tests. Each needs its
own expected result, explicit request budget and unsupported state. An adapter
can legitimately change the envelope or omit a signature. Running through an
installed harness adds another source of transformations. Compare direct and
harness results separately if investigating that path.

Choice distributions, self-reported names in prose and drawing similarity
lack an independent exact-model baseline here. Keep them outside the identity
vote. The next useful control is to repeat the same bounded plan against a
known direct endpoint and a relay with a recorded route, then measure how
often the rig detects switches and how often it abstains.

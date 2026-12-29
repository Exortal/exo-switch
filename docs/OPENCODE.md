# OpenCode wiring

**Wire OpenCode** updates the local route in `~/.config/opencode/opencode.json`.
On Linux the config directory follows `XDG_CONFIG_HOME` when set. OpenCode
Desktop reads `providers.exoproxy`. Older CLI versions read `provider.exoproxy`.
Exo Switch updates both when a legacy route exists and leaves a V2-only file
in V2 format. After rewiring, use `/reload` or restart Desktop.

## What survives a rewire

On the same provider route, Exo Switch keeps the adapter and the full object
for each selected model, including its display name, capabilities, limits and
variants. Changing the local listener port or switching between `localhost`,
`127.0.0.1` and `[::1]` keeps the same provider identity. IDs outside the
new model list are removed.

When the provider changes, matching **unqualified** model IDs start fresh.
An app list can also contain IDs like `exo/relay@high/model`. Those carry their
own provider, so changing the list's primary route keeps their settings.
Overrides are read from that model's provider, first by the full ID, then
by its plain slug. The adapter belongs to the connection, not each model. V2 uses
`@opencode/ai/providers/openai/responses` for an explicit `responses` provider
and `@opencode/ai/providers/openai-compatible` otherwise. The legacy default
is `@ai-sdk/openai-compatible`. For new thinking-capable models, Exo
offers low, medium and high as suggestions, not verified provider capabilities.
A pinned thinking level has no picker. Exo never invents a token limit.

## Set capabilities for a provider

If a previous rewire already erased the settings, restore a known-good
configuration or add `~/ExoProxy/opencode-overrides.json` and wire again.
Use the provider ID from `/p/<id>/v1` as the top-level key. The example
below illustrates one provider's settings. Check the actual supported
levels and limits before using them.

```json
{
  "xingchi": {
    "package": "@opencode/ai/providers/openai/responses",
    "models": {
      "gpt-6.3-astra": {
        "name": "GPT-6.3 Astra",
        "capabilities": {
          "reasoning": {
            "supported": true,
            "effort": ["low", "medium", "high", "xhigh", "max"]
          },
          "input": ["text", "image"],
          "output": ["text"],
          "tools": true
        },
        "limit": { "context": 1050000, "output": 128000 },
        "variants": { "max": { "reasoningEffort": "max" } }
      }
    },
    "npm": "@ai-sdk/openai",
    "legacy_models": {
      "gpt-6.3-astra": {
        "name": "GPT-6.3 Astra"
      }
    }
  }
}
```

- `package` and `models` apply to V2. `npm` and `legacy_models` apply to the CLI.
- Overrides take priority over existing settings and defaults. Nested objects
  merge, arrays and scalars replace existing values. Only selected IDs are
  written. Missing or blank names default to the model ID.
- Invalid JSON or an invalid override structure stops the write. Use only
  trusted adapter packages and keep credentials out of this file.
- Removing the override stops future merges. To undo a previously applied
  setting, edit the corresponding entry in `opencode.json` as well.

## Responses to Chat Completions

When translating a Responses request to Chat Completions, Exo Switch forwards
a nonblank string in `reasoning.effort` as `reasoning_effort`. An omitted effort
stays omitted. If a Chat relay returns HTTP 400 identifying this parameter as
unknown or unsupported, the bridge can retry once without the top-level field.
This also works for streaming requests before any output is sent. A provider
that rejects the parameter will use its own reasoning defaults on the retry.

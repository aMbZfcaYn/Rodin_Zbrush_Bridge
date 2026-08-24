# Protocol Fixtures

`v1/` freezes the first ZBrush Bridge browser contract without importing a
C4D or legacy ZBrush implementation. Each JSON file contains exact wire
messages and provenance. `v1/contract.json` separates browser-observed fields,
Bridge-required fields, and optional compatibility fields.

Run the dependency-free validator from the repository root:

```powershell
pwsh -NoProfile -File protocol-fixtures/validate.ps1
```

The fixtures and explicit user-approved deferrals satisfy the Phase 0
development-entry gate; they are not evidence of formal browser compatibility.
See [Phase 0 evidence](../docs/PHASE0_EVIDENCE.md) for validations deferred to
full and official testing.

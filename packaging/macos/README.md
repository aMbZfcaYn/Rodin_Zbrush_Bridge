# macOS Packaging

macOS packaging produces two intentionally different artifacts. Both preserve the executable
bit, contain native `arm64` and `x86_64` slices, and place `RodinBridge.zsc` plus
`RodinBridgeData/` directly at the ZIP root so that the contents map to `ZPlugs64`.

## Development package

`.github/workflows/macos-dev.yml` builds and tests each native slice on a separate GitHub-hosted
macOS runner. `build-dev-package.sh` combines the slices, applies an ad-hoc signature, verifies
the archive, and uploads `RodinBridge-macOS-dev.zip` with its checksum and build metadata.

This artifact is for diagnosis only. The tester must remove download quarantine as documented in
`TEST_RELEASE/安装说明.md`. ZScript starts the background bundle through the M4 / ZBrush 2026.1.2
verified adapter:

```text
open -n -b com.rodin.zbrush.bridge.sidecar --args ...
```

Launch Services must already know the installed bundle. Opening the actual app path once registers
that copy; a future installer must provide deterministic registration and multi-version selection.

## Notarized release candidate

`.github/workflows/macos-notarized.yml` is manual-only. It builds both native slices, imports an
ephemeral Developer ID Application identity, creates a universal2 bundle, enables hardened runtime
and a secure timestamp, submits the bundle to Apple with `notarytool`, staples the accepted ticket,
and verifies `codesign`, `stapler`, and Gatekeeper before uploading:

```text
RodinBridge-macOS-notarized-rc.zip
SHA256SUMS.txt
build-info.txt
notary-result.json
notary-log.json
```

Configure these GitHub Actions repository or environment secrets:

| Secret | Value |
| --- | --- |
| `APPLE_DEVELOPER_ID_APPLICATION_P12_BASE64` | Base64 of the exported Developer ID Application certificate and private key `.p12` |
| `APPLE_DEVELOPER_ID_APPLICATION_P12_PASSWORD` | Password used when exporting that `.p12` |
| `APPLE_ID` | Apple Account used for notarization |
| `APPLE_APP_SPECIFIC_PASSWORD` | App-specific password generated for that Apple Account, never the normal account password |
| `APPLE_TEAM_ID` | Ten-character Apple Developer team identifier |

On a trusted Mac, export the Developer ID Application certificate together with its private key
from Keychain Access as a password-protected `.p12`, then encode it without line wrapping:

```bash
/usr/bin/base64 -b 0 -i DeveloperIDApplication.p12 | pbcopy
```

Create the app-specific password in the Apple Account security page. The workflow stores the
notarization profile only in its temporary keychain and deletes both the keychain and decoded
certificate in its `always()` cleanup step. Do not put any credential in repository variables,
workflow YAML, artifacts, logs, or `build-info.txt`.

Run **Build notarized macOS release candidate** from the Actions tab and enter a numeric bundle
version such as `0.1.0`. Download the artifact from the completed `sign-and-notarize` job and check
`notary-result.json` reports `Accepted` before installing it.

The checked-in `plugin/zscript/RodinBridge.zsc` is copied verbatim because GitHub-hosted runners do
not include ZBrush. It must be regenerated from the current `RodinBridge.txt` before running either
packaging workflow; sidecar and `.zsc` must come from the same revision.

The notarized ZIP is still a release candidate. It does not satisfy the repository's Phase 7
installer Gate: a signed/notarized `.pkg`, deterministic target-version selection, Launch Services
registration under multiple installed ZBrush versions, upgrade/uninstall behavior, and clean-account
end-to-end evidence remain separate work. `build-info.txt` deliberately records
`installer=pending` and `release_ready=false` until those requirements are met.

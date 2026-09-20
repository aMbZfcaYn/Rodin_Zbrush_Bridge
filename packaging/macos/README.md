# macOS Packaging

macOS package assembly, signing, notarization, and universal2 verification work belongs here.

The implementation must preserve executable permissions and verify both x86_64 and arm64 slices before release.

## Development package

`.github/workflows/macos-dev.yml` builds and tests native arm64 and x86_64 slices on
separate GitHub-hosted macOS runners. The packaging job combines them into a universal2
sidecar inside `RodinBridgeSidecar.app` and uploads `RodinBridge-macOS-dev.zip` with its
SHA-256 checksum and build metadata. ZScript launches this background bundle through
`open <bundle> --args ...`. The launched CLI process exits after each command; the detached
daemon is not the Launch Services application instance.

Run the workflow manually from GitHub Actions. The checked-in
`plugin/zscript/RodinBridge.zsc` is copied into the package because ZScript compilation
requires ZBrush and cannot run on a GitHub-hosted runner.

The development app bundle and its universal2 executable use an ad-hoc signature so that
their final merged bytes and bundle resources are signed. It is not a release artifact.
Developer ID Application signing, hardened runtime, installer
signing, notarization, stapling, Gatekeeper verification, and ZBrush host testing remain
required for release.

The workflow records Rust's deployment target for each architecture without overriding it.
The release deployment target must be selected from the supported ZBrush/macOS matrix before
the signed release workflow is introduced.

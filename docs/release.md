# macOS packaging and release

The release bundle is built by `scripts/package_macos.sh`. It always creates a
complete `.app` with the versioned Info.plist, GPL license, microphone usage
description, and the hardened-runtime microphone entitlement. Signing has two
paths:

| Mode | When | Gatekeeper when downloaded |
|---|---|---|
| Developer ID + notarized | `MACOS_SIGNING_IDENTITY` and notarization credentials are available | Passes after the ticket is stapled |
| Ad-hoc | No Developer ID identity | Fails Gatekeeper; for local development only |

An ad-hoc signature cannot pass Gatekeeper on another Mac. The fallback keeps
local builds launchable, but it is not a substitute for Developer ID signing and
notarization.

## Local build

```bash
cd wing-autoeq
./scripts/package_macos.sh
```

This produces:

- `outputs/WING AutoEQ.app`
- `outputs/WING-AutoEQ-macOS-<arch>.zip`

Any behaviour change must repackage the checked-in bundle in the same commit.
CI compiles the sources and runs the selftest, but it cannot tell that a
committed `outputs/WING AutoEQ.app` is stale, so a source-only push can ship an
app that does not contain the change. Run the packaged binary's `--selftest`
and commit the updated `Contents/MacOS/wing-autoeq` (plus `Info.plist` or
`CodeResources` when they change).

With no signing environment variables it ad-hoc signs the bundle. To sign with an
installed Developer ID identity:

```bash
MACOS_SIGNING_IDENTITY='Developer ID Application: Your Name (TEAMID)' \
  ./scripts/package_macos.sh
```

That signs but does not notarize. The GitHub workflow performs the notarization
and stapling steps.

## GitHub Actions release workflow

`.github/workflows/macos-release.yml` runs on a `v*` tag or by manual dispatch.
It runs formatting and tests, packages the app, optionally notarizes it, verifies
the bundle, uploads the zip as a workflow artifact, and creates or updates the
tagged GitHub release.

### Required repository secrets for Gatekeeper-passing builds

| Secret | Value |
|---|---|
| `MACOS_CERT_P12` | Base64 of a `.p12` containing the **Developer ID Application** certificate and private key |
| `MACOS_CERT_P12_PASSWORD` | Password for that `.p12` |
| `APPLE_API_KEY_ID` | App Store Connect API key ID |
| `APPLE_API_ISSUER_ID` | App Store Connect issuer ID |
| `APPLE_API_KEY_P8` | Raw contents of the `AuthKey_<id>.p8` file (not base64) |

Create the base64 certificate value without printing the secret to logs:

```bash
base64 -i developer-id-application.p12 | pbcopy
```

Add the values under **GitHub repository → Settings → Secrets and variables →
Actions**. Do not commit certificates or keys.

For notarization, the API key needs access to the Apple Developer team that owns
the Developer ID certificate. The workflow submits the zip with `notarytool`,
staples the ticket to the `.app`, re-creates the zip, and runs:

```bash
spctl --assess --type execute --verbose=4 "outputs/WING AutoEQ.app"
```

If the certificate is absent, the workflow packages an **ad-hoc** build and emits
a warning. If a Developer ID identity is present but notarization credentials are
missing, the workflow fails rather than publishing a signed-but-unnotarized
artifact. Configure all five secrets for a distributable release.

## Manual verification of a release candidate

After downloading the release zip:

```bash
unzip "WING-AutoEQ-macOS-arm64.zip"
codesign --verify --deep --strict --verbose=2 "WING AutoEQ.app"
spctl --assess --type execute --verbose=4 "WING AutoEQ.app"
xcrun stapler validate "WING AutoEQ.app"
```

`spctl` and `stapler` should both succeed for a Developer ID + notarized build.
For the ad-hoc fallback, `spctl` is expected to reject the app; right-click →
Open or removing `com.apple.quarantine` only bypasses Gatekeeper locally and does
not make the build distributable.

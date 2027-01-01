# Service Monitor for Android

Open a Service Monitor dashboard in Android System WebView on Android 10
or later. The app uses the dashboard’s normal sign-in and monitoring controls.
The server schedules the checks. The phone does no background polling after
the app is closed.

<p>
  <img src="../../docs/android-connection.png" alt="Server URL and optional SOCKS5 proxy on Android" width="270">
  <img src="../../docs/dashboard-mobile.png" alt="Mobile dashboard showing two example hosts and six checks" width="270">
</p>

*The connection editor runs on the phone. The [dashboard](../../docs/dashboard.md) shows simulated data.*

## Connect

1. [Build and install the app](#build-and-test) or use a [signed APK](#signed-release).
   Enter the dashboard origin, for example
   `https://monitor.example.org`. A non-default HTTPS port is fine. Leave
   out paths, query strings, fragments and credentials.
2. Optionally enter a **SOCKS5 proxy** as `host:port`, for example
   `127.0.0.1:1080` for an existing tunnel on the phone. The default port
   is 1080. Leave the field blank to use Android’s network settings.
3. Tap **Connect**. Verify the server hostname on the sign-in page before
   entering a token. If the server enables
   [HTTPS sessions](../../docs/operations.md#browser-sign-in) for this origin,
   the app remembers your sign-in for up to 400 days. Otherwise,
   you need the token again when the page reloads.
   Signing out revokes the session. A dashboard restart requires a new sign-in.
4. To change the URL or proxy, long-press the launcher icon and select
   **Edit connection**. Cancel returns to the open dashboard. Saving a
   different origin or proxy clears the app’s cookies first.

The connection editor is available offline. Retry and Edit connection also
appear when the server cannot be reached. The app stores the origin and proxy
address in private preferences. It does not save the access token in preferences
or web storage. WebView manages first-party cookies. Browser and app sessions
are separate.

## Routing

Supply a running SOCKS5 proxy that accepts connections without a proxy
username or password. The app configures WebView for its own traffic only.
It does not start an SSH tunnel or change the phone’s global settings.
The proxy resolves destination names. For an SSH dynamic tunnel, the SSH
server needs DNS or a hosts entry for the dashboard. A hosts entry on a
different workstation has no effect on the phone.

A configured proxy applies to loopback destinations too. A failed or
unsupported proxy produces a connection error. Update System WebView if
proxy overrides are unavailable. Clear the field to intentionally return
to the system network. The app never bypasses a TLS certificate error.

Only `localhost`, `127.0.0.1` and `[::1]` may use HTTP. For an isolated
development instance, `adb reverse tcp:9137 tcp:9137` maps the phone’s
`http://127.0.0.1:9137` to the attached development machine. Leave SOCKS5
blank for this test and remove the mapping with `adb reverse --remove tcp:9137`.
Use HTTPS for normal operation. Navigation stays on the configured origin.
The wrapper includes no file picker, native script bridge or external browser.

## Build and test

Use JDK 17+ (tested with 21), the Android SDK platform 36, Android Build
Tools 35.0.0 and 36.0.0, and platform-tools. Set `ANDROID_HOME` and include
`$ANDROID_HOME/platform-tools` on PATH. The Gradle wrapper pins its download.
The Android version comes from the root Cargo.toml. Building the wrapper
requires neither Rust nor Node.js.

```sh
cd apps/android
./gradlew :app:lintDebug :app:testDebugUnitTest :app:assembleDebug :app:assembleDebugAndroidTest
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

Use a disposable emulator with a recent WebView for instrumentation. Tests
install and remove test applications and exercise actual WebView requests,
cookies, SOCKS5 resolution and failure, retry, direct routing, blocked
cross-origin requests and the launcher shortcut.

```sh
./gradlew :app:connectedDebugAndroidTest
```

## Signed release

Keep a private signing key outside the checkout. Preserve the same key for
upgrades. Back up the keystore and password securely. A debug-signed app
and a release signed with a different key cannot update one another.
Uninstalling loses the saved connection and cookies.

For a **new** signing identity only, create a private directory and a
PKCS#12 key with the alias `service-monitor`. The subshell refuses to
overwrite an existing directory. Set `SVCMON_KEY_DIR` to an absolute path
to select an existing signing directory instead.

```sh
(
  set -eC
  umask 077
  base="$HOME/.local/share/service-monitor"
  mkdir -p "$base"
  mkdir -m 700 "$base/android"
  cd "$base/android"
  openssl rand -hex 36 > signing.pass
  keytool -genkeypair -keystore signing.p12 -storetype PKCS12 \
    -alias service-monitor -storepass:file signing.pass \
    -dname 'CN=Service Monitor Android' -keyalg RSA -keysize 3072 -validity 10000
)
```

From `apps/android`, build, align, sign and verify the APK. The signing
script uses Android Build Tools 36.0.0 and writes a SHA-256 checksum beside
the APK. Verify the signer against your recorded certificate fingerprint
before distributing an update.

```sh
./gradlew :app:assembleRelease
./sign-apk
adb install -r ../../target/android/service-monitor.apk
```

The connection editor, proxy setup, Gradle scaffolding and loopback test
fixtures are adapted from Agent Access Broker.
Its [MIT license](app/src/main/assets/agent-access-broker-LICENSE.txt) ships
in the APK. Service Monitor has its own application ID and signing key.

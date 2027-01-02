# The iPhone app

The same screens as the web page, for iPhone and iPad. It runs no tasks itself: they run in the cloud or on
somebody's computer.

| Part | Where |
|---|---|
| Notifications | `ui/applePush.ts`, sent by the hub (`crates/hub/src/notify/apns.rs`) |
| Recording with the screen off, and the sign-in in the Keychain | `ui/ext/laelaps-device` (Rust), `ui/microphone.ts`, `ui/vault.ts` |
| Building it | `.github/workflows/iphone-app.yml` |
| Handing it out (TestFlight) | `.github/workflows/iphone-release.yml` |

Its id is `dev.howlerops.laelaps`, as the Mac app's.

## Release

Once, by the holder of the Apple developer account, beside the steps in [mac-app.md](./mac-app.md):

1. **Certificates, Identifiers & Profiles → Identifiers:** the App ID `dev.howlerops.laelaps`, with Push
   Notifications on.
2. **Keys:** a key for the Apple Push Notifications service. Its file, its id and the team's id are the hub's
   secrets `APNS_KEY`, `APNS_KEY_ID` and `APNS_TEAM_ID`. Without them the app gets no notifications.
3. **Certificates** and **Profiles:** an *Apple Distribution* certificate, and an App Store profile for the App ID.
4. **App Store Connect → Apps:** the app's record. Testers are added there, under TestFlight.
5. **This repository → Settings → Environments:** make `iphone-release`, let only `main` use it, and put the
   secrets in it that `iphone-release.yml` names.

Then run the **iphone-release** workflow on `main` with a version. It never submits the app to the App Store.

# The Mac app

The same screens as the web page, in a window of their own, with the `laelaps` program inside. It keeps
the Mac it runs on connected, in place of `laelaps rc` in a terminal window.

## What it is made of

| Part | Where |
|---|---|
| Adding this Mac and keeping it connected | `ui/thisMac.ts`, `ui/macApp.ts`, `laelaps rc --app` (`crates/runner/src/app_host.rs`) |
| Settings, This Mac | `ui/screens/ThisMac.tsx` |
| Recording, and the sign-in in the Keychain | `ui/ext/laelaps-device` (Rust), `ui/microphone.ts`, `ui/vault.ts` |
| What waits, said by the Mac | `ui/notices.ts` |
| Building it | `scripts/mac-app.sh`, `.github/workflows/mac-app.yml` |
| Handing it out | `.github/workflows/mac-release.yml` |

- The program ends with the app, also when the app is killed: it ends when its standard input closes.
- Tasks work in `~/Laelaps` until another folder is chosen in Settings. Choosing one trusts it.
- Closing the window hides it and the Mac stays connected. Quitting Laelaps, or signing out, disconnects it.
- Its id is `dev.howlerops.laelaps`. `nsh.json` keeps the old one, since the web page's sign-in is stored
  under it.

## Try it on a Mac

`bash scripts/mac-app.sh` builds `ui/.nsh/out/Laelaps.app`, signed for that Mac only. It takes Rust, Xcode's
command line tools and nsh; the first build takes a while, because nsh builds its own release runner.

## Release

Once, by the holder of the Apple developer account:

1. **Certificates, Identifiers & Profiles → Certificates:** make a *Developer ID Application* certificate and
   export it with its key as a `.p12` file with a password.
2. **App Store Connect → Users and Access → Integrations:** ask for API access, then make a team key with the
   Developer role. It is a `.p8` file with a key id, beside the issuer id.
3. **This repository → Settings → Environments:** make `mac-release`, let only `main` use it, and put the five
   secrets in it that `mac-release.yml` names.

Then, for each release, run the **mac-release** workflow on `main` with a version and what is new. It signs
the app, has Apple check it, and puts it on a GitHub Release. Installed copies look there once an hour and have
the new one after the next start.

The download for a new Mac is `Laelaps-mac.zip` on the
[latest release](https://github.com/howlerops/laelaps/releases/latest).

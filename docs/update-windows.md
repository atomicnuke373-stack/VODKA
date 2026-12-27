# Windows public preview from VODKA 0.9.2 to 0.9.3

Install this first patch manually. The original launcher checks the previous update channel.

Download **VODKA-0.9.2-to-0.9.3.exe** from the 0.9.3 release. You only need this one file if the supported build of 0.9.2 already runs on your PC. The source archives are for developers.

## Before you start

This update needs the original Windows x64 launcher and engine from build `91e3fde53d93-20261223170129`. The updater checks both files automatically and stops if either differs. A fresh install or a different 0.9.2 build needs a matching base package.

The updater uses Windows MSDelta and .NET Framework. The launcher continues to use WebView2 and the game uses the runtime files in your existing installation. You do not need a GitHub account, Git, Python, Rust or a separate .NET SDK. Keep your existing runtime files in place.

## Install

1. Close the game and the launcher.
2. Compare the downloaded file's SHA-256 with the checksum in the release. Open the updater.
3. Check the selected folder. Use **Browse…** to choose the folder containing both `vodka.exe` and `vodka-launcher.exe` if you installed elsewhere.
4. Choose **Update to 0.9.3** and wait for **Updated to 0.9.3**. Start VODKA using your usual shortcut.

The update replaces the launcher and engine. It leaves settings, saves and cache files in place. The first launch can still require shader preparation if the translation version changed.

## Roll back

Keep the updater. Leave the backup in the installation folder. Close VODKA and open the same updater again. Select **Restore 0.9.2** and confirm. If the updater reports an interrupted installation, complete recovery before retrying.

## Future updates

Select **Check for updates** in the 0.9.3 launcher to download an available compatible stable patch from this public repository. The launcher verifies the download and asks for a separate installation action. A connection is required to check for future updates. The standalone 0.9.3 patch works offline.

# Windows public preview from VODKA 0.9.2 to 0.9.3

Install this first patch manually. The original launcher checks the previous update channel.

Download [VODKA-0.9.2-to-0.9.3.exe](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/VODKA-0.9.2-to-0.9.3.exe) from the [0.9.3 release](https://github.com/atomicnuke373-stack/VODKA/releases/tag/v0.9.3). You only need this one file if the supported build of 0.9.2 already runs on your PC. The source archives are for developers.

## Before you start

This update needs the original Windows x64 launcher and engine from build `91e3fde53d93-20261223170129`. The updater checks both files automatically and stops if either differs. A fresh install or a different 0.9.2 build needs a matching base package.

The updater uses Windows MSDelta and .NET Framework. The launcher continues to use WebView2 and the game uses the runtime files in your existing installation. You do not need a GitHub account, Git, Python, Rust or a separate .NET SDK. Keep your existing runtime files in place.

## Install

1. Close the game and the launcher.
2. Compare the SHA-256 of the downloaded EXE with the entry in `SHA256SUMS.txt`. This preview is unsigned. Only continue if you trust the source.
3. Open the VODKA update wizard. Choose **Next**, then check the selected folder. For a portable copy, use **Browse** to select the folder containing `vodka.exe` and `vodka-launcher.exe`.
4. Choose **Continue**. Once the wizard verifies both installed files, leave **Launch VODKA** checked and choose **Finish**. Confirm the launcher shows **v0.9.3**.

Only the launcher and engine are replaced. Your shortcuts, runtime files, settings, saves and shader caches stay in place. All 184 files in the replacement shader pack match the supported original. Some shader translation entries changed on NVIDIA. Allow the first preparation to complete and keep your existing cache.

## Roll back

Keep the EXE and the `VODKA rollback 0.9.2` folder. To restore the original files while 0.9.3 is installed, close VODKA and run the same wizard against the same folder. Choose **Continue**, then confirm the prompt to restore 0.9.2. Restoring the original launcher also restores its old update channel. If an update stopped partway through, rerun the wizard to resume or follow the recovery prompt.

## Future updates

**Check for updates** in the 0.9.3 launcher checks [this repository](https://github.com/atomicnuke373-stack/VODKA/releases). It downloads a newer compatible stable release and checks its size and SHA-256. Select **Update** to review the release notes and **Update & Restart** to install it. You can cancel before installation. The launcher backs up saves, replaces the release files and restarts. It restores the previous files if the restart cannot be started.

**Other versions** lists compatible older stable releases on this channel. The list is empty until a suitable release exists. The launcher skips draft and preview releases. An Internet connection is needed for update checks. The initial 0.9.3 wizard can run offline.

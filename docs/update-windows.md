# Updating VODKA on Windows

## Direct update to 0.9.6

You only need one method. Close the game first. The supported originals are the Windows x64 0.9.2 release, both 0.9.3 GitHub editions and the 0.9.4 and 0.9.5 Windows releases. Modified or mixed programs and incomplete replacement shader packs need repair before a patch can apply.

### In the launcher

In 0.9.3, 0.9.4 or 0.9.5, select the version at the bottom of the window, then **Check for updates**. This is a manual check. It picks the newest compatible stable release, skipping drafts and prereleases. After the download passes its size and SHA-256 checks, select **Update** to review the notes.

- If the button says **Open updater**, open the wizard, close the launcher, and choose the existing VODKA folder.
- If the button says **Update & Restart**, confirm when ready. This method uses the complete ZIP. It backs up saves and restores the previous files if the restart fails.

The original 0.9.2 launcher checks the earlier update service. Use the standalone route below to move directly onto this GitHub channel.

### Using one standalone updater

1. Download [the update wizard](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.6/VODKA-0.9.3-to-0.9.6.exe) and check its SHA-256 against [the release checksums](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.6/SHA256SUMS.txt). The file name is required by the early 0.9.3 launcher. The same file also accepts supported 0.9.2 and 0.9.4 installs.
2. Close the launcher. Run the updater and choose the existing folder containing both VODKA programs. The wizard checks the files before making changes.
3. Continue and verify **v0.9.6** in the launcher. There is no need to install intermediate versions. Existing settings, saves, mods, shortcuts and runtime directories stay in place.

Keep **VODKA rollback before 0.9.6** with the installation. To undo the standalone update, close the launcher and game and run this same wizard again on the same folder. It checks the backup and restores the exact pair it replaced. If interrupted, use the recovery prompt. Do not combine files from different backups. Older 0.9.2 and 0.9.3 rollback folders remain separate.

If your installation does not match a supported original, keep it intact and use the [full setup or portable ZIP](https://github.com/atomicnuke373-stack/VODKA/releases/tag/v0.9.6) in a new folder. Back up personal files before moving them. The standalone wizard is available offline once downloaded.

## Earlier 0.9.2 to 0.9.3 patch

The following instructions apply only if you specifically want the earlier 0.9.3 preview.

Download [VODKA-0.9.2-to-0.9.3.exe](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/VODKA-0.9.2-to-0.9.3.exe) from the [0.9.3 release](https://github.com/atomicnuke373-stack/VODKA/releases/tag/v0.9.3). You only need this one file if the supported build of 0.9.2 already runs on your PC. The source archives are for developers.

### Before you start

This update needs the original Windows x64 launcher and engine from build `91e3fde53d93-20261223170129`. The updater checks both files automatically and stops if either differs. A fresh install or a different 0.9.2 build needs a matching base package.

The updater uses Windows MSDelta and .NET Framework. The launcher continues to use WebView2 and the game uses the runtime files in your existing installation. You do not need a GitHub account, Git, Python, Rust or a separate .NET SDK. Keep your existing runtime files in place.

### Install

1. Close the game and the launcher.
2. Compare the SHA-256 of the downloaded EXE with the entry in `SHA256SUMS.txt`. This preview is unsigned. Only continue if you trust the source.
3. Open the VODKA update wizard. Choose **Next**, then check the selected folder. For a portable copy, use **Browse** to select the folder containing `vodka.exe` and `vodka-launcher.exe`.
4. Choose **Continue**. Once the wizard verifies both installed files, leave **Launch VODKA** checked and choose **Finish**. Confirm the launcher shows **v0.9.3**.

Only the launcher and engine are replaced. Your shortcuts, runtime files, settings, saves and shader caches stay in place. All 184 files in the replacement shader pack match the supported original. Some shader translation entries changed on NVIDIA. Allow the first preparation to complete and keep your existing cache.

### Roll back

Keep the EXE and the `VODKA rollback 0.9.2` folder. To restore the original files while 0.9.3 is installed, close VODKA and run the same wizard against the same folder. Choose **Continue**, then confirm the prompt to restore 0.9.2. Restoring the original launcher also restores its old update channel. If an update stopped partway through, rerun the wizard to resume or follow the recovery prompt.

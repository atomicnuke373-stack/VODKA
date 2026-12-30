# Build the Windows 0.9.4 candidate on GitHub

Use the [manual Windows build](https://github.com/atomicnuke373-stack/VODKA/actions/workflows/vodka-094.yml) on `main`. Its [workflow file](https://github.com/atomicnuke373-stack/VODKA/blob/main/.github/workflows/vodka-094.yml) pins the full release source commit in `REVISION`. Verify that value before starting. The workflow needs read access only and cannot publish.

1. With repository write access, open the build page and select **Run workflow** on `main`. Both disposable Windows workers check out the same pinned source.
2. Review **checks** and **package**. CPU software rendering is used only for isolated Windows tests. It provides no evidence about performance on a physical GPU.
3. Download the **VODKA-0.9.4-candidate** artifact within 14 days. Extract the three files, verify the digests against the job log and record the build ID. Keep the full setup and test inputs private.

## Check both routes on every release

- Test the previous launcher's stable release selection with the actual filenames, byte counts and SHA-256 values. Check an interrupted update, recovery and rollback in a disposable folder. Preserve both original files and prior backups.
- For 0.9.3 clients with **Open updater**, check the x64 wizard against the two original file pairs. Reject a mixed pair or an invalid backup before writing files. Verify the exact original files on restore. Never publish an installed copy as a build input.
- For **Update & Restart**, check the verified ZIP with the previous launcher. Confirm the final engine and launcher match the wizard output byte for byte after a simulated restart failure and retry.
- Check [Windows verification](build-windows.md), [release evidence](development/shader-cache.md#release-evidence) and [visual comparisons](development/performance.md). Record hardware coverage separately from package tests. Keep saves, captures and reports private.
- Tag the exact reviewed source commit. Attach `vodka-win64.zip`, `VODKA-0.9.3-to-0.9.4.exe` and `SHA256SUMS.txt` individually to `v0.9.4`. Adjust filenames and the release tag together on subsequent versions. Leave previous tags intact.
- A draft or prerelease is invisible to the 0.9.3 launcher. After publishing, recheck public release discovery, download verification and the selected version through both clients.

[GitHub instructions for manual runs](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)

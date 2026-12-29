# Build the Windows 0.9.4 candidate on GitHub

This is a maintainer guide. The Windows programs build on GitHub-hosted machines. A phone browser can start the build. No game, private files, self-hosted runners or repository secrets are needed.

**[Open the GitHub editor with the manual build request](https://github.com/atomicnuke373-stack/VODKA/new/main?filename=.github%2Fworkflows%2Fvodka-094.yml&value=name%3A+VODKA+0.9.4+Windows%0Aon%3A+workflow_dispatch%0Apermissions%3A%0A++contents%3A+read%0Aenv%3A%0A++REVISION%3A+%2706e5ed0f1dab3e788e630895e5f45f23a0ee8094%27%0Ajobs%3A%0A++checks%3A%0A++++runs-on%3A+windows-2025%0A++++timeout-minutes%3A+160%0A++++steps%3A%0A++++++-+uses%3A+actions%2Fcheckout%403d3c42e5aac5ba805825da76410c181273ba90b1%0A++++++++with%3A%0A++++++++++ref%3A+%24%7B%7B+env.REVISION+%7D%7D%0A++++++++++persist-credentials%3A+false%0A++++++-+uses%3A+actions%2Fsetup-node%408fccf151e3ba8038c300f83b40c8fd1e94f9c5ce%0A++++++++with%3A%0A++++++++++node-version%3A+%2724%27%0A++++++++++package-manager-cache%3A+false%0A++++++-+shell%3A+powershell%0A++++++++run%3A+.%5Cscripts%5Cwindows-update%5CBuild-Candidate.ps1+-Stage+Checks+-Revision+%24env%3AREVISION%0A++package%3A%0A++++needs%3A+checks%0A++++runs-on%3A+windows-2025%0A++++timeout-minutes%3A+160%0A++++steps%3A%0A++++++-+uses%3A+actions%2Fcheckout%403d3c42e5aac5ba805825da76410c181273ba90b1%0A++++++++with%3A%0A++++++++++ref%3A+%24%7B%7B+env.REVISION+%7D%7D%0A++++++++++persist-credentials%3A+false%0A++++++-+uses%3A+actions%2Fsetup-node%408fccf151e3ba8038c300f83b40c8fd1e94f9c5ce%0A++++++++with%3A%0A++++++++++node-version%3A+%2724%27%0A++++++++++package-manager-cache%3A+false%0A++++++-+shell%3A+powershell%0A++++++++run%3A+.%5Cscripts%5Cwindows-update%5CBuild-Candidate.ps1+-Stage+Package+-Revision+%24env%3AREVISION%0A++++++-+uses%3A+actions%2Fupload-artifact%40cf430e030ddbb5b0abf93d22962f4752f3646cd9%0A++++++++with%3A%0A++++++++++name%3A+VODKA-0.9.4-candidate%0A++++++++++if-no-files-found%3A+error%0A++++++++++retention-days%3A+14%0A++++++++++compression-level%3A+0%0A++++++++++path%3A+%7C%0A++++++++++++%24%7B%7B+runner.temp+%7D%7D%2Fvodka-0.9.4-candidate%2Fvodka-win64.zip%0A++++++++++++%24%7B%7B+runner.temp+%7D%7D%2Fvodka-0.9.4-candidate%2FVODKA-0.9.3-to-0.9.4.exe%0A++++++++++++%24%7B%7B+runner.temp+%7D%7D%2Fvodka-0.9.4-candidate%2FSHA256SUMS.txt%0A)**

1. Sign in with write access. Check that GitHub is editing `.github/workflows/vodka-094.yml` on `main`. If the editor is blank, copy the block below. Review the pinned source and commit the file. If the file already exists, compare it with this block before running it.
2. Open [the Windows build page](https://github.com/atomicnuke373-stack/VODKA/actions/workflows/vodka-094.yml). Select **Run workflow**, leave the branch on **main**, then confirm **Run workflow**. The job checks out [the exact 0.9.4 source](https://github.com/atomicnuke373-stack/VODKA/tree/06e5ed0f1dab3e788e630895e5f45f23a0ee8094). The only way to start it is a manual request.
3. Open the resulting run. After **checks** and **package** succeed, the **Artifacts** area contains `VODKA-0.9.4-candidate` for 14 days. The archive contains the **launcher ZIP**, the **0.9.3 to 0.9.4 wizard** and **SHA256SUMS.txt**. A failed build has no approved artifacts.

The build only needs repository read access. The command refuses a different checkout and the launcher test compares the actual update files with the wizard output, including a simulated failed restart. The job has no permission to publish a release.

## Manual build request

```yaml
name: VODKA 0.9.4 Windows
on: workflow_dispatch
permissions:
  contents: read
env:
  REVISION: '06e5ed0f1dab3e788e630895e5f45f23a0ee8094'
jobs:
  checks:
    runs-on: windows-2025
    timeout-minutes: 160
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          ref: ${{ env.REVISION }}
          persist-credentials: false
      - uses: actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce
        with:
          node-version: '24'
          package-manager-cache: false
      - shell: powershell
        run: .\scripts\windows-update\Build-Candidate.ps1 -Stage Checks -Revision $env:REVISION
  package:
    needs: checks
    runs-on: windows-2025
    timeout-minutes: 160
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          ref: ${{ env.REVISION }}
          persist-credentials: false
      - uses: actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce
        with:
          node-version: '24'
          package-manager-cache: false
      - shell: powershell
        run: .\scripts\windows-update\Build-Candidate.ps1 -Stage Package -Revision $env:REVISION
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9
        with:
          name: VODKA-0.9.4-candidate
          if-no-files-found: error
          retention-days: 14
          compression-level: 0
          path: |
            ${{ runner.temp }}/vodka-0.9.4-candidate/vodka-win64.zip
            ${{ runner.temp }}/vodka-0.9.4-candidate/VODKA-0.9.3-to-0.9.4.exe
            ${{ runner.temp }}/vodka-0.9.4-candidate/SHA256SUMS.txt
```

## Before distribution

Keep the candidate separate from public downloads pending [Windows verification](https://github.com/atomicnuke373-stack/VODKA/blob/06e5ed0f1dab3e788e630895e5f45f23a0ee8094/docs/build-windows.md#windows-candidate-on-github) and [release evidence](https://github.com/atomicnuke373-stack/VODKA/blob/06e5ed0f1dab3e788e630895e5f45f23a0ee8094/docs/development/shader-cache.md#release-evidence). Record the exact source commit, build ID and output digests. Keep saves, game files, screenshots and cache data out of public artifacts.

After approval, tag the exact source commit as `v0.9.4` and attach the three verified files individually. Uploading the outer artifact archive alone will leave the launcher unable to find the update. Check the published size and digest for each binary. A draft or prerelease stays outside the installed 0.9.3 launcher feed. Never replace the 0.9.3 release or move its tag.

[GitHub instructions for manual runs](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)

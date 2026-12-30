# Optional mod catalog

The [player guide and publisher format](../../launcher/MOD-CATALOG.md) cover browsing, installing and managing sources. The launcher keeps its existing shell and Mods controls. No game, renderer, CLI, F10, shader compiler, shader cache or graphics defaults change here.

## Implementation

- [The shell](../../launcher/src/shell.ts) renders the normal section strip for Browse mods, Installed and Sources. [The Mods page](../../launcher/src/pages/mods.ts) retains existing switches and profile actions. [The catalog](../../launcher/src/marketplace/catalog.ts) uses the regular controls, confirmation dialog and translations. Publisher text is escaped, with images served through a restricted local protocol.
- [Sources](../../launcher/src-tauri/src/marketplace/sources.rs) stores optional sites separately from the [included releases](../../launcher/src-tauri/src/marketplace/featured.json). Searching a cached index makes no listing request. Visible images, details, source additions, page requests and refreshes can contact publishers. Public HTTPS addresses and redirects are checked, including resolved addresses. Sites that require a browser stay manual. The picture cache has a 256 MiB pruning budget and a 30-day age limit.
- [Delivery](../../launcher/src-tauri/src/marketplace/delivery.rs) resolves an item and file ID in the backend. It limits transfers to 256 MiB, checks byte counts and available SHA-256 digests, and returns destinations, requirements, the final host and the computed digest. GitHub assets require a digest. Other direct downloads without a digest require a second approval. A digest cannot establish whether code is safe. The preview expires after ten minutes. Installation rechecks the source, file, saved paths, profile and plan before committing.
- [Layout inspection](../../launcher/src-tauri/src/mods/market_layout.rs) supports individual x64 ASI and DLL modules, UTF-8 Luau scripts and simple stored or deflated ZIPs up to 2,048 entries and 512 MiB expanded. Reject conflicting layouts, unsafe file names, unsupported installers and arbitrary loader proxies. Files are staged under generated names. Never launch code from the package.
- [Installation](../../launcher/src-tauri/src/mods/market_install.rs) binds native files to the runner's mods folder and plugins and scripts to the VISE configuration. Only pinned dependencies can route a ViceHook ASI to the installed VISE provider. A standalone ViceHook loads its ASIs from its own folder. The loader and destination are checked again at confirmation. The installation lock, journal and per-runner receipts cover placement, rollback and removal. Keep the launcher folder and its receipts together. A changed or conflicting file stops replacement. Check profile recovery before incomplete catalog operations.
- [Component pins](../../launcher/src-tauri/src/mods/market_install/components.json) specify release, archive hash, each selected file, its hash and its permitted destination. Retain old fingerprints when updating pins so installed receipts can be checked. VISE's adapter starts disabled. The standalone ViceHook selection includes the host and license notices. Phone Kit includes a helper that its plugin can start during play. No third-party binaries or publisher images are distributed with the launcher.

## Verification

Run `./scripts/check.ps1 -Scope Launcher` on Windows. The [frontend tests](../../launcher/tests/mod-marketplace.test.mjs) use a mock IPC bridge. The Rust tests use temporary folders and inert payloads. Keep live installations, profiles, saves and caches out of fixtures. For a portable test build, build the frontend, set `VODKA_LOCAL_PREVIEW=1` for the Windows Cargo release build, and place the resulting launcher alone in a separate writable folder. This build has its own configuration and no automatic launcher update channel.

From `launcher/src-tauri`, the following opt-in checks contact public services. They fetch live listings, images and pinned release assets and exercise preview planning on disposable fixtures. They never install those assets or start the game.

```text
cargo test --locked marketplace:: -- --ignored --nocapture --test-threads=1
```

Verify the minimum window size and default layout. Exercise keyboard navigation, source changes, missing loaders, disabled profiles, consent, failed downloads, repair and removal. Test actual mod behavior separately before making compatibility claims. A launcher build or checksum comparison cannot establish game compatibility or frame rates.

## Attribution

Portions of the catalog were adapted on 2026-12-30 from [Tequila v0.8.3-rc2](https://github.com/Ememas07/tequila/tree/e515ed9000f29352804044d8583a8ad1d75786b0) under the GNU GPL v3. See its [attribution](https://github.com/Ememas07/tequila/blob/e515ed9000f29352804044d8583a8ad1d75786b0/ATTRIBUTION.md) and this distribution's [license](../../LICENSE). Credit to recompdev for the [original marketplace](https://github.com/recompdev/tequila/commit/084c2bd914c3cb8d5951ed6ee1a953cb6dfc490a) and [pictures and pagination](https://github.com/recompdev/tequila/commit/8433e1d4e7089651e67ea9cc12f9c3eda02e4b15), and Xmarc (Marc Mas) for [optional source presets](https://github.com/Ememas07/tequila/commit/c48cfba98cd0be0a1cc62ec9d265bad15d76a9ea).

The adapted parts include source adapters, caching, text handling, picture serving, source types, site access rules, presets and the catalog example. Changes include stricter address and download checks, image restrictions, source identity and caching changes, and integration with VODKA. The shell UI, included selection, consent workflow, installer and pinned component handling are VODKA-specific. Third-party mods remain with their respective authors.

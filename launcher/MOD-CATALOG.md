# Optional mods in VODKA

Choose **Mods → Browse mods** for the included GitHub selection. Search by name or author, filter by category, or choose **Mod tools** for the optional loaders. Click a picture to see requirements, available files and the publisher page. A publisher image stands in when a project has no screenshot.

1. If no core is selected, use **Folders** to choose the VODKA core (`vodka.exe`) in the installation you want to manage. Browsing works without it.
2. Choose **Install** or open **Details** to choose a variant or a required tool. Check the publisher, file name, checksum and destinations, then confirm. Downloads stay in temporary storage until you approve the file list. Cancel to discard the staged files. A matching checksum confirms the downloaded bytes. Third-party code can still run when you play.
3. **Installed** keeps VODKA's native switches, VISE controls and profile tools. It also lists catalog packages with repair and removal actions. Installation leaves existing switches alone. A newly installed VISE starts off. Enable it separately when ready. Keep one ViceHook provider at a time.
4. To see more listings, open **Mods → Sources → Add default sources**. Both sites are optional. The same tab accepts a public GitHub repository (`owner/repository`), an HTTPS catalog, a compatible WordPress site, an RSS or Atom feed, or a supported listing page. Use **Refresh** to update a saved listing and **Load next page** for more results. Removing a source keeps installed files.

Adding a source lets VODKA read listings and pictures. The launcher still asks before installing each package. Some publishers require a browser download or distribute an unsupported format. Use **View publisher page** for their instructions. Unverified direct downloads from other sites need separate approval. Keep edited files backed up. Repair and removal stop if managed files have been modified outside the launcher.

See the [implementation and attribution notes](../docs/development/mod-catalog.md) for supported layouts and verification.

## Publishing a catalog

The following example and parser are adapted from [Tequila v0.8.3-rc2](https://github.com/Ememas07/tequila/tree/v0.8.3-rc2/launcher). Its placeholder addresses and hashes are for parser tests only.

```json
{
  "name": "Example catalog",
  "mods": [
    {
      "id": "beach-camp",
      "title": "Beach Camp",
      "author": "Someone",
      "version": "1.1.0",
      "summary": "Put up a tent anywhere on the coast.",
      "description": "Put up a tent, light a fire and sleep until morning.",
      "categories": ["Scripts"],
      "tags": ["camping", "coast"],
      "requires": ["A script loader"],
      "thumbnails": ["img/camp-small.webp"],
      "screenshots": ["img/camp-1.webp", "img/camp-2.webp"],
      "license": "MIT",
      "homepage": "https://example.com/beach-camp",
      "updated_at": "2026-12-20",
      "download_url": "files/beach-camp-1.1.0.zip",
      "sha256": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
      "versions": [
        {
          "version": "1.1.0",
          "download_url": "files/beach-camp-1.1.0.zip",
          "sha256": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
          "size": 18685,
          "updated_at": "2026-12-20",
          "changelog": "The fire gives light."
        },
        {
          "version": "1.0.0",
          "download_url": "files/beach-camp-1.0.0.zip",
          "sha256": "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752",
          "updated_at": "2026-12-01",
          "changelog": "First version."
        }
      ]
    },
    {
      "id": "night-drive",
      "title": "Night Drive",
      "author": "Someone else",
      "version": "0.3",
      "homepage": "https://example.com/night-drive",
      "file_name": "night-drive.zip",
      "sha256": "fd61a03af4f77d870fc21e05e7e80678095c92d808cfb3b5c279ee04c74aca13"
    }
  ]
}
```

Keep each entry's `id` stable across updates and give it a `title`. Use `author`, `summary`, `description`, `categories`, `tags` and `requires` to describe the mod and its dependencies. Pictures can be PNG, JPEG, WebP, AVIF or GIF up to 8 MiB. VODKA omits entries marked `adult` from the browser.

Use HTTPS links, either absolute or relative to the catalog. Supply the exact file name, byte length and SHA-256 digest for each downloadable version. Publish a direct download for in-app installation. A link to an interactive web page alone cannot start an unattended download. Use `next` alongside `mods` to link another page.

## Packaging for the launcher

Offer a Windows x64 DLL or ASI, a VISE Luau script, or a ZIP with one unambiguous layout. The compressed size limit is 256 MiB. Include only the files the mod needs. Put native mods in `mods/`, VISE plugins in `plugins/` and VISE scripts in `scripts/`. The launcher maps the latter two to the configured loader folders. It checks the destination and shows the proposed files before installation. Keep installers, loader proxies and game files out of these packages.

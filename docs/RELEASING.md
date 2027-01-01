# Releasing Flint

**English** &nbsp;|&nbsp; [简体中文](zh-CN/RELEASING.md)

## Rehearse a release

Run the [Release workflow](../.github/workflows/release.yml) manually with a version
such as `1.2.3` or `1.2.3-rc.1`. Use SemVer without the leading `v`, up to 64
characters. A manual run builds and verifies the packages and saves the Actions
artifacts. Only a tag push such as `v1.2.3` can publish a GitHub Release.
A tag such as `v1.2.3-rc.1` produces a prerelease.

## Check the assets

Replace `<version>` with the version without `v`. Filenames are case-sensitive.

| Release file | Contents |
| --- | --- |
| `Flint-v<version>-windows-x64-setup.exe` | Per-user NSIS installer for Winget |
| `Flint-v<version>-windows-x64.zip` | Portable desktop, daemon and CLI for Scoop |
| `Flint-v<version>-linux-x86_64-cli.tar.gz` | Linux daemon, CLI, installer script and docs |
| `Flint-v<version>-macos-arm64-cli.tar.gz` | Apple silicon daemon, CLI, installer script and docs |
| `Flint-v<version>-manifests.zip` | Winget YAML, Scoop JSON and Homebrew formula |
| `SHA256SUMS.txt` | SHA256 for each of the five files above |

Homebrew uses the CLI archive for each OS. Without a Linux desktop build,
the workflow checks the Debian and AppDir layouts with `--dry-run`. If a Linux
desktop bundle is present, the packages go into a separate `linux-desktop-review`
artifact. The release excludes Linux desktop packages and macOS DMGs.

For a rehearsal, unpack all four `release-*` Actions artifacts into the same
directory. Use the unified `SHA256SUMS.txt` from `release-manifests`. From that
directory, run one of these commands and check that all five files pass.

```bash
sha256sum -c SHA256SUMS.txt      # Linux
shasum -a 256 -c SHA256SUMS.txt  # macOS
```

If a file is missing or a checksum differs, check the version and rerun the
affected build before publishing.

## Render and verify manifests locally

Use Python 3.10 or later with PyYAML or Ruby available for YAML parsing.
The last command requires Ruby.
Run these commands from the repository root with the checked files in `dist/`.

```bash
python -m unittest packaging/test_packaging.py -v
python packaging/render-manifests.py --dry-run
python packaging/render-manifests.py --version 1.2.3-rc.1 \
  --checksums-file dist/SHA256SUMS.txt --output-dir dist/manifests --verify-output
ruby -c dist/manifests/homebrew/flint.rb
```

The dry run writes nothing. The renderer checks syntax, versions, download URLs
and hashes, rejects unresolved placeholders and reads back the files with
`--verify-output`. The workflow also runs Ruby's syntax checker. The three files
under `winget/`, `scoop/` and `homebrew/` are for review. Publication to package
registries is separate.

`--checksums` remains an alias for `--checksums-file`. To override an entry,
supply its independently verified digest with `--windows-installer-sha256`,
`--windows-zip-sha256`, `--linux-cli-sha256` or `--macos-cli-sha256`.

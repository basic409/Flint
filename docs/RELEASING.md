# Releasing Flint

**English** &nbsp;|&nbsp; [简体中文](zh-CN/RELEASING.md)

## Rehearse a release

Run the [Release workflow](../.github/workflows/release.yml) manually with a version
such as `1.2.3` or `1.2.3-rc.1`. Use SemVer without the leading `v`, up to 64
characters. The major, minor and patch numbers must each fit in an unsigned
64-bit integer for the desktop updater. A manual run builds and verifies the
packages and saves the Actions artifacts. Only a tag push such as `v1.2.3` can
publish a GitHub Release. A tag such as `v1.2.3-rc.1` produces a prerelease.

Windows, Linux and macOS build independently after the version check. Publishing
requires all three builds and the manifest checks to pass. Only the publish job
has write access to repository contents.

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

For a rehearsal, unpack `release-windows-x64`, `release-linux-x86_64`,
`release-macos-arm64` and `release-manifests` into separate directories. Copy the
five files in the table and the unified `SHA256SUMS.txt` from `release-manifests`
into a clean directory. Run one of these commands there and check that all five
filenames match the table and pass verification.

```bash
sha256sum -c SHA256SUMS.txt      # Linux
shasum -a 256 -c SHA256SUMS.txt  # macOS
```

On Windows, use the five-file Python verification command below for the
complete release. To check one file, replace the sample name with its exact
release filename and run either command in PowerShell.

```powershell
$file = 'Flint-v1.2.3-rc.1-windows-x64.zip'
(Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
certutil -hashfile $file SHA256
```

Compare the hexadecimal digest with the line for that exact filename in the
published list. Ignore letter case and spaces between bytes. Neither command
checks the list itself. Keep the original list for full verification.

If a file is missing or a checksum differs, check the version and rerun the
affected build before publishing.

## Offline preflight

From the repository root, use Python 3.10 or later with PyYAML or Ruby for YAML parsing. The staging tests also need Bash and standard Unix tools. Git Bash works on Windows.

```bash
python scripts/check-docs.py
python scripts/check-packaging-templates.py
python -m unittest discover -s scripts -p "test_*.py" -v
```

The documentation check verifies local anchors, language links and matching guide sections. The package check validates the three manifest templates before and after in-memory substitution. It also compares the Windows installer, Linux launchers and macOS bundle metadata with the expected layout. Follow the [desktop build guide](CROSS_PLATFORM_BUILD.md#desktop-package-checks) to check local build outputs.

## Render and verify manifests locally

For a local build, copy the four verified Windows and Unix artifacts into a
clean `dist/` directory. Run from the repository root and replace `1.2.3-rc.1`
with the version without a leading `v`. The last command requires Ruby.

```bash
python -m unittest packaging/test_packaging.py -v
python packaging/render-manifests.py --dry-run
python packaging/release-checksums.py --version 1.2.3-rc.1
python packaging/release-checksums.py --version 1.2.3-rc.1 --verify
python packaging/render-manifests.py --version 1.2.3-rc.1 \
  --checksums-file dist/SHA256SUMS.txt --output-dir dist/manifests --verify-output
ruby -c dist/manifests/homebrew/flint.rb
```

Package the generated files, add the fifth checksum and verify all five files.

```bash
(cd dist/manifests && python -m zipfile -c ../Flint-v1.2.3-rc.1-manifests.zip winget scoop homebrew)
python packaging/release-checksums.py --version 1.2.3-rc.1 --include-manifests
python packaging/release-checksums.py --version 1.2.3-rc.1 --include-manifests --verify
```

For downloaded releases, use the published `SHA256SUMS.txt` and run only the
last verification command. Use `--artifact-dir` to select another directory.
Verification compares the exact filename set in the list and hashes each file.
Generation sorts by filename, rejects missing, empty or linked files and
refuses to replace a conflicting list. Use a fresh directory for a new build.

The `--dry-run` option checks the manifests without writing files.
Each checksum line contains 64 hexadecimal digits, two spaces and a
top-level filename. The generator writes lowercase ASCII with LF endings.
The Python verifier and renderer also accept uppercase digests, CRLF, a binary
marker (a space and `*`), an optional `./` prefix, and UTF-8 or UTF-16LE with a BOM.
Use direct local paths without linked directories or parent traversal.
The renderer reads the digests from the list, so verify the downloads first.

The renderer checks syntax, versions, download URLs, hashes and unresolved
placeholders. With `--verify-output`, it rejects extra files in the three
manifest subdirectories and reads back each generated file. The workflow also
runs Ruby's syntax checker. The workflow keeps three Winget YAML documents in
one file for review. To generate separate version, locale and installer files,
add `--split-winget` to the rendering command and use a fresh output directory.
The workflow does not publish to package registries.

`--checksums` remains an alias for `--checksums-file`. To override an entry,
supply its independently verified digest with `--windows-installer-sha256`,
`--windows-zip-sha256`, `--linux-cli-sha256` or `--macos-cli-sha256`.

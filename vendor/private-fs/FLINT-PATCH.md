# Windows 10 drive roots

Source: crates.io `private-fs` **0.2.2**, SHA-256
`2890d179cb80bd183779e56f5ce691a38756fde919cb1021b4f4b2072bef90fb`.
Source changes are confined to `src/windows/{mod,nt,bindings}.rs`.
`benches/README.md` also documents standalone lockfile setup in this checkout.

On Windows 10 (19045), opening `\??\C:\` with `OBJ_DONT_REPARSE` can fail
with `STATUS_REPARSE_POINT_ENCOUNTERED` even on a plain local NTFS disk.
Only for this drive-root failure, query the current drive mapping and accept
only `\Device\HarddiskVolume` plus decimal digits. Open that root with the
same flags. Never follow a substitute directory or network mapping. Descendant
opens, volume checks, ownership and DACL validation are unchanged.

Remove the Cargo patch once an upstream version handles this case. Verify on
Windows 10 using `cargo test --manifest-path vendor/private-fs/Cargo.toml --lib windows::`
and the daemon desktop tests before upgrading.

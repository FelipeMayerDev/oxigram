# AUR packages

- `rustgram-bin`: the prebuilt binary from the release `.deb`.
- `rustgram`: built from the release source with cargo.

To publish or update (needs an AUR account with an SSH key):

```sh
git clone ssh://aur@aur.archlinux.org/rustgram-bin.git
cp packaging/aur/rustgram-bin/PKGBUILD rustgram-bin/
cd rustgram-bin
makepkg --printsrcinfo > .SRCINFO
git add PKGBUILD .SRCINFO && git commit -m "Update to <version>" && git push
```

On a new release: bump `pkgver`, reset `pkgrel=1`, and update `sha256sums`
(the `.deb` sum is in the release's `SHA256SUMS.txt`).

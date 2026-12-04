# Built package fixtures

Read by `src/aurcheck/package/tests.rs`. Both are a package `foo` made
with the steps of makepkg 7.1's `create_package` (pacman 7.1.0), run by
hand in the package folder with bsdtar 3.8.9 and no fakeroot:

1. write `.PKGINFO` and `.BUILDINFO` as `write_pkginfo` and
   `write_buildinfo` do, and copy the install script to `.INSTALL`
   (mode 644);
2. `find . -exec touch -h -d @$SOURCE_DATE_EPOCH {} +`;
3. `.MTREE`: `list_package_files | LANG=C bsdtar -cnf - --format=mtree
   --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link'
   --null --files-from - --exclude .MTREE | gzip -c -f -n`;
4. the package:

```sh
list_package_files | LANG=C bsdtar --no-fflags --no-read-sparse \
    --uid 0 --gid 0 --uname root --gname root -cnf - --null --files-from - |
    zstd -c -T0 --ultra -20 -
```

`list_package_files` is makepkg's (`LC_COLLATE=C`, `dotglob globstar`,
`printf '%s\0' **/*`), so the archive starts with `.BUILDINFO`,
`.INSTALL`, `.MTREE` and `.PKGINFO`. The `--uid`/`--gid` options stand for
fakeroot.

`bsdtar-lang-c.tar.zst` ran under `LANG=C`, `bsdtar-c-utf8.tar.zst` under
`LC_ALL=C.UTF-8` (the build's locale). The files make bsdtar write pax
headers: a name past 100 bytes, a path past 255, one split into ustar's
`prefix`, a name that is not ASCII, a long symbolic link target and a
`user.` extended attribute. One step goes beyond makepkg: after step 2,
`café.txt` gets a fractional mtime, so that a pax `mtime` is read too.
Also a setuid program and its hard link, a systemd unit and a pacman hook.
They are named `.tar.zst` so the repository's `*.pkg.tar.zst` ignore rule
keeps them.

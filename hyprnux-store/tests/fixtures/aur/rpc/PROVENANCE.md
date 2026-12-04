# AUR RPC fixtures

Read by `src/aur/archive/tests.rs` and `src/ui/review/aur_confirm/prepare/tests.rs`.
`info-zqxpaint.json` is written by
hand in the shape of the AUR's RPC v5 `info` answer
(`/rpc/v5/info?arg[]=…`, documented at
<https://aur.archlinux.org/rpc/swagger>): the object with `resultcount`,
`results`, `type` (`multiinfo`) and `version`, one result with the fields
the AUR sends for a package, on one line as the AUR sends it. The package
is made up; nothing was fetched.

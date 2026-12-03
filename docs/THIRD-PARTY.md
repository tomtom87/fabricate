# Third-party licences

Fabricate itself is [MIT](../LICENSE), Copyright (c) 2026 Tom Whitbread.
This file is the inventory of other people's work that a build of this
repository pulls in, and the notices some of those licences require us to
keep with the software.

Nothing in this tree is vendored from a third party (no copied crates, no
bundled fonts or images, no in-tree `vendor/`).
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0)
is invoked when present; it is not shipped here. The SHA-256 implementation
in `crates/fabricate-core/src/sha256.rs` is an original in-tree coding of
FIPS 180-4, not a copied file.

The table is from `cargo license` on 2026-12-03, against `Cargo.lock` at
`a5d7af1`. Direct dependencies are serde, serde_json, toml, thiserror
(runtime), notify (the daemon, runtime), and tempfile (dev only). The rest
are transitive. Versions will drift when `Cargo.lock` changes; rerun
`cargo license` (and see [release-readiness.md](release-readiness.md)).

A crate offered under several licences (for example `Apache-2.0 OR MIT`) can
be used under the MIT option, which is compatible with distributing Fabricate
under MIT. No crate in the graph is GPL, AGPL, or missing a licence.

`r-efi` is also offered under `LGPL-2.1-or-later`, but it is *also* offered
under MIT and Apache-2.0, so a MIT distribution can take the MIT option. It
is a dev-only / cross-target crate here (via `tempfile` / `rustix`), not
linked into a default Linux `fabricated` build.

## Notices that must be reproduced

### Unicode License v3 (`unicode-ident` 1.0.27)

`unicode-ident` is licensed `(Apache-2.0 OR MIT) AND Unicode-3.0`. The
Unicode term requires this notice to appear with the Data Files or Software,
or in associated documentation. The text below is the crate's
`LICENSE-UNICODE`.

```
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### ISC (`inotify` 0.11.5, `inotify-sys` 0.1.8)

These are Linux-only transitive dependencies of `notify`. ISC requires the
copyright and permission notice in all copies. From each crate's `LICENSE`:

```
Copyright (c) Hanno Braun and contributors

Permission to use, copy, modify, and/or distribute this software for any purpose
with or without fee is hereby granted, provided that the above copyright notice
and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS
OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER
TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE.
```

### Other licences in the graph (no extra incompatibility)

| Licence | What it means here |
|---|---|
| MIT, Apache-2.0, Apache-2.0 WITH LLVM-exception, Zlib | Permissive; compatible with MIT distribution. Full texts live in each crate on crates.io and are fetched at `cargo build`. |
| Unlicense | Public-domain dedication; compatible. |
| CC0-1.0 (`notify`) | Public-domain dedication; compatible. |
| ISC | Permissive with a notice requirement; see above. |
| Unicode-3.0 | Permissive with a notice requirement; see above. |

## Inventory

"Dev-only" means the crate is not in the default runtime graph of
`fabricated` (it is pulled by `tempfile` or a `cargo test` build).

| Crate | Version | Licence | Dev-only |
|---|---|---|---|
| bitflags | 2.13.2 | Apache-2.0 OR MIT | |
| cfg-if | 1.0.5 | Apache-2.0 OR MIT | yes |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | |
| errno | 0.3.15 | Apache-2.0 OR MIT | yes |
| fastrand | 2.5.0 | Apache-2.0 OR MIT | yes |
| getrandom | 0.4.3 | Apache-2.0 OR MIT | yes |
| hashbrown | 0.17.2 | Apache-2.0 OR MIT | |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | |
| inotify | 0.11.5 | ISC | |
| inotify-sys | 0.1.8 | ISC | |
| itoa | 1.0.19 | Apache-2.0 OR MIT | |
| kqueue | 1.2.1 | MIT | |
| kqueue-sys | 1.1.2 | MIT | |
| libc | 0.2.191 | Apache-2.0 OR MIT | |
| linux-raw-sys | 0.12.1 | Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT | yes |
| log | 0.4.35 | Apache-2.0 OR MIT | |
| memchr | 2.8.3 | MIT OR Unlicense | |
| mio | 1.2.5 | MIT | |
| notify | 8.2.2 | CC0-1.0 | |
| notify-types | 2.3.1 | Apache-2.0 OR MIT | |
| objc2-core-foundation | 0.3.2 | Apache-2.0 OR MIT OR Zlib | |
| objc2-core-services | 0.3.2 | Apache-2.0 OR MIT OR Zlib | |
| once_cell | 1.21.4 | Apache-2.0 OR MIT | yes |
| proc-macro2 | 1.0.107 | Apache-2.0 OR MIT | |
| quote | 1.0.47 | Apache-2.0 OR MIT | |
| r-efi | 6.0.0 | Apache-2.0 OR LGPL-2.1-or-later OR MIT | yes |
| rustix | 1.1.6 | Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT | yes |
| same-file | 1.0.6 | MIT OR Unlicense | |
| serde | 1.0.229 | Apache-2.0 OR MIT | |
| serde_core | 1.0.229 | Apache-2.0 OR MIT | |
| serde_derive | 1.0.229 | Apache-2.0 OR MIT | |
| serde_json | 1.0.154 | Apache-2.0 OR MIT | |
| serde_spanned | 0.6.9 | Apache-2.0 OR MIT | |
| syn | 3.0.10 | Apache-2.0 OR MIT | |
| tempfile | 3.27.0 | Apache-2.0 OR MIT | yes |
| thiserror | 2.0.21 | Apache-2.0 OR MIT | |
| thiserror-impl | 2.0.21 | Apache-2.0 OR MIT | |
| toml | 0.8.23 | Apache-2.0 OR MIT | |
| toml_datetime | 0.6.11 | Apache-2.0 OR MIT | |
| toml_edit | 0.22.27 | Apache-2.0 OR MIT | |
| toml_write | 0.1.2 | Apache-2.0 OR MIT | |
| unicode-ident | 1.0.27 | (Apache-2.0 OR MIT) AND Unicode-3.0 | |
| walkdir | 2.5.1 | MIT OR Unlicense | |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT | |
| winapi-util | 0.1.11 | MIT OR Unlicense | |
| windows-link | 0.2.1 | Apache-2.0 OR MIT | |
| windows-sys | 0.61.2 | Apache-2.0 OR MIT | |
| winnow | 0.7.15 | MIT | |
| zmij | 1.0.23 | MIT | |

49 third-party crates; 9 of them are dev-only. The three workspace crates
(`fabricate-core`, `fabricate-daemon`, `fabricate-watchdog`) are MIT, as
above, and are not listed again here.

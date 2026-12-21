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
`a5d7af1`. The workspace inventory was rechecked on 2026-12-21 at `e3e71d6`
and is unchanged; the desktop crate (`apps/desktop/src-tauri/Cargo.lock`) was
inventoried then for the first time, see 'Desktop app dependencies' below.
Direct dependencies are serde, serde_json, toml, thiserror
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

## Desktop app dependencies (Tauri)

`cargo license` 0.7.0 on `apps/desktop/src-tauri`, 2026-12-21: **389**
crates, of which **354** third-party crates are not already in the workspace
inventory above. The UI (`apps/desktop/ui`) is plain HTML, CSS and ES modules
with no npm packages, and uses system fonts only.

Almost all are MIT and/or Apache-2.0 (some with Zlib, BSD-3-Clause,
Unlicense, MIT-0, 0BSD, CC0-1.0). Compatible with MIT distribution.

- **MPL-2.0** (weak, file-level copyleft): `cssparser` 0.38.0,
  `cssparser-macros` 0.7.1, `selectors` 0.41.0, `dtoa-short` 0.3.5,
  `option-ext` 0.2.0. Used unmodified from crates.io. When the desktop app is
  distributed, recipients must be told these MPL-covered components are
  included and where to get their source (crates.io / the crate
  repositories); any modifications to those files must remain MPL-2.0.
- **Unicode-3.0**: the `icu_*` and related crates listed in the table; the
  Unicode License v3 notice above applies to them too.
- **ISC**: `libloading` 0.9.1 (Windows target only; the ISC notice above
  applies).
- `r-efi` 5.3.0 and 7.2.0: `Apache-2.0 OR LGPL-2.1-or-later OR MIT`; take
  MIT.

| Crate | Version | Licence |
|---|---|---|
| adler2 | 2.0.1 | 0BSD OR Apache-2.0 OR MIT |
| aho-corasick | 1.1.5 | MIT OR Unlicense |
| alloc-no-stdlib | 3.0.0 | BSD-3-Clause |
| alloc-stdlib | 0.3.0 | BSD-3-Clause |
| anyhow | 1.0.105 | Apache-2.0 OR MIT |
| async-channel | 2.5.0 | Apache-2.0 OR MIT |
| atk | 0.19.0 | MIT |
| atk-sys | 0.19.0 | MIT |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT |
| autocfg | 1.5.2 | Apache-2.0 OR MIT |
| base64 | 0.21.7 | Apache-2.0 OR MIT |
| base64 | 0.23.1 | Apache-2.0 OR MIT |
| bit-set | 0.11.1 | Apache-2.0 OR MIT |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT |
| block-buffer | 0.12.2 | Apache-2.0 OR MIT |
| block2 | 0.6.2 | MIT |
| brotli | 9.1.6 | BSD-3-Clause AND MIT |
| brotli-decompressor | 6.4.2 | BSD-3-Clause OR MIT |
| bumpalo | 3.20.4 | Apache-2.0 OR MIT |
| byteorder | 1.5.1 | MIT OR Unlicense |
| bytes | 1.12.2 | MIT |
| cairo-rs | 0.22.11 | MIT |
| cairo-sys-rs | 0.22.9 | MIT |
| camino | 1.2.6 | Apache-2.0 OR MIT |
| cargo-platform | 0.3.3 | Apache-2.0 OR MIT |
| cargo_metadata | 0.23.1 | MIT |
| cargo_toml | 1.0.1 | Apache-2.0 OR MIT |
| cc | 1.14.0 | Apache-2.0 OR MIT |
| cesu8 | 1.1.0 | Apache-2.0 OR MIT |
| cfb | 0.14.0 | MIT |
| cfg-expr | 0.20.11 | Apache-2.0 OR MIT |
| combine | 4.6.10 | MIT |
| concurrent-queue | 2.5.0 | Apache-2.0 OR MIT |
| const-oid | 0.10.3 | Apache-2.0 OR MIT |
| cookie | 0.18.4 | Apache-2.0 OR MIT |
| core-foundation | 0.10.1 | Apache-2.0 OR MIT |
| core-foundation-sys | 0.8.7 | Apache-2.0 OR MIT |
| core-graphics | 0.25.0 | Apache-2.0 OR MIT |
| core-graphics-types | 0.2.0 | Apache-2.0 OR MIT |
| cpufeatures | 0.3.2 | Apache-2.0 OR MIT |
| crc32fast | 1.5.6 | Apache-2.0 OR MIT |
| crossbeam-channel | 0.5.17 | Apache-2.0 OR MIT |
| crossbeam-utils | 0.8.23 | Apache-2.0 OR MIT |
| crypto-common | 0.2.2 | Apache-2.0 OR MIT |
| cssparser | 0.38.0 | MPL-2.0 |
| cssparser-macros | 0.7.1 | MPL-2.0 |
| ctor | 1.0.15 | Apache-2.0 OR MIT |
| darling | 0.24.1 | MIT |
| darling_core | 0.24.1 | MIT |
| darling_macro | 0.24.1 | MIT |
| dbus | 0.9.12 | Apache-2.0 OR MIT |
| deranged | 0.5.9 | Apache-2.0 OR MIT |
| derive_more | 2.1.1 | MIT |
| derive_more-impl | 2.1.1 | MIT |
| digest | 0.11.3 | Apache-2.0 OR MIT |
| dirs | 7.0.0 | Apache-2.0 OR MIT |
| dirs-sys | 0.5.0 | Apache-2.0 OR MIT |
| dispatch2 | 0.3.1 | Apache-2.0 OR MIT OR Zlib |
| displaydoc | 0.2.7 | Apache-2.0 OR MIT |
| dlopen2 | 0.8.2 | MIT |
| dlopen2_derive | 0.4.3 | MIT |
| dom_query | 0.30.0 | MIT |
| dpi | 0.1.2 | Apache-2.0 AND MIT |
| dtoa | 1.0.11 | Apache-2.0 OR MIT |
| dtoa-short | 0.3.5 | MPL-2.0 |
| dunce | 1.0.5 | Apache-2.0 OR CC0-1.0 OR MIT-0 |
| dyn-clone | 1.0.20 | Apache-2.0 OR MIT |
| embed-resource | 3.0.12 | MIT |
| embed_plist | 1.2.2 | Apache-2.0 OR MIT |
| erased-serde | 0.4.12 | Apache-2.0 OR MIT |
| event-listener | 5.4.2 | Apache-2.0 OR MIT |
| event-listener-strategy | 0.5.4 | Apache-2.0 OR MIT |
| fdeflate | 0.3.7 | Apache-2.0 OR MIT |
| field-offset | 0.3.7 | Apache-2.0 OR MIT |
| find-msvc-tools | 0.1.18 | Apache-2.0 OR MIT |
| flate2 | 1.1.11 | Apache-2.0 OR MIT |
| fnv | 1.0.7 | Apache-2.0 OR MIT |
| foldhash | 0.2.0 | Zlib |
| foreign-types | 0.5.0 | Apache-2.0 OR MIT |
| foreign-types-macros | 0.2.4 | Apache-2.0 OR MIT |
| foreign-types-shared | 0.3.1 | Apache-2.0 OR MIT |
| form_urlencoded | 1.2.3 | Apache-2.0 OR MIT |
| futures-channel | 0.3.34 | Apache-2.0 OR MIT |
| futures-core | 0.3.34 | Apache-2.0 OR MIT |
| futures-executor | 0.3.34 | Apache-2.0 OR MIT |
| futures-io | 0.3.34 | Apache-2.0 OR MIT |
| futures-macro | 0.3.34 | Apache-2.0 OR MIT |
| futures-sink | 0.3.34 | Apache-2.0 OR MIT |
| futures-task | 0.3.34 | Apache-2.0 OR MIT |
| futures-util | 0.3.34 | Apache-2.0 OR MIT |
| gdk | 0.19.0 | MIT |
| gdk-pixbuf | 0.22.11 | MIT |
| gdk-pixbuf-sys | 0.22.9 | MIT |
| gdk-sys | 0.19.0 | MIT |
| gdkwayland-sys | 0.19.0 | MIT |
| gdkx11 | 0.19.0 | MIT |
| gdkx11-sys | 0.19.0 | MIT |
| getrandom | 0.3.4 | Apache-2.0 OR MIT |
| getrandom | 0.4.4 | Apache-2.0 OR MIT |
| gio | 0.22.11 | MIT |
| gio-sys | 0.22.11 | MIT |
| glib | 0.22.11 | MIT |
| glib-macros | 0.22.11 | MIT |
| glib-sys | 0.22.11 | MIT |
| glob | 0.3.4 | Apache-2.0 OR MIT |
| gobject-sys | 0.22.9 | MIT |
| gtk | 0.19.0 | MIT |
| gtk-sys | 0.19.0 | MIT |
| gtk3-macros | 0.19.0 | MIT |
| heck | 0.5.0 | Apache-2.0 OR MIT |
| html5ever | 0.40.1 | Apache-2.0 OR MIT |
| http | 1.6.0 | Apache-2.0 OR MIT |
| http-body | 1.1.0 | MIT |
| http-body-util | 0.1.5 | MIT |
| httparse | 1.10.1 | Apache-2.0 OR MIT |
| hybrid-array | 0.4.16 | Apache-2.0 OR MIT |
| hyper | 1.13.1 | MIT |
| hyper-util | 0.1.22 | MIT |
| ico | 0.6.0 | MIT |
| icu_collections | 2.4.0 | Unicode-3.0 |
| icu_locale_core | 2.4.0 | Unicode-3.0 |
| icu_normalizer | 2.4.0 | Unicode-3.0 |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 |
| icu_properties | 2.4.0 | Unicode-3.0 |
| icu_properties_data | 2.4.0 | Unicode-3.0 |
| icu_provider | 2.4.0 | Unicode-3.0 |
| ident_case | 1.0.1 | Apache-2.0 OR MIT |
| idna | 1.1.0 | Apache-2.0 OR MIT |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT |
| indexmap | 2.15.0 | Apache-2.0 OR MIT |
| infer | 0.22.0 | MIT |
| ipnet | 2.12.3 | Apache-2.0 OR MIT |
| javascriptcore-rs | 2.1.0 | MIT |
| javascriptcore-rs-sys | 2.1.0 | MIT |
| jni | 0.21.1 | Apache-2.0 OR MIT |
| jni-sys | 0.3.1 | Apache-2.0 OR MIT |
| jni-sys | 0.4.1 | Apache-2.0 OR MIT |
| jni-sys-macros | 0.4.1 | Apache-2.0 OR MIT |
| js-sys | 0.3.107 | Apache-2.0 OR MIT |
| json-patch | 5.0.0 | Apache-2.0 OR MIT |
| jsonptr | 0.8.2 | Apache-2.0 OR MIT |
| keyboard-types | 0.8.3 | Apache-2.0 OR MIT |
| libappindicator | 0.10.0 | Apache-2.0 OR MIT |
| libappindicator-sys | 0.10.0 | Apache-2.0 OR MIT |
| libdbus-sys | 0.2.7 | Apache-2.0 OR MIT |
| libloading | 0.9.1 | ISC |
| libredox | 0.1.25 | MIT |
| link-section | 0.19.5 | Apache-2.0 OR MIT |
| litemap | 0.8.3 | Unicode-3.0 |
| lock_api | 0.4.14 | Apache-2.0 OR MIT |
| markup5ever | 0.40.0 | Apache-2.0 OR MIT |
| memchr | 2.8.4 | MIT OR Unlicense |
| memoffset | 0.9.1 | MIT |
| mime | 0.3.18 | Apache-2.0 OR MIT |
| miniz_oxide | 0.8.9 | Apache-2.0 OR MIT OR Zlib |
| miniz_oxide | 0.9.1 | Apache-2.0 OR MIT OR Zlib |
| mio | 1.2.6 | MIT |
| muda | 0.22.3 | Apache-2.0 OR MIT |
| ndk | 0.9.0 | Apache-2.0 OR MIT |
| ndk-context | 0.1.1 | Apache-2.0 OR MIT |
| ndk-sys | 0.6.0+11769913 | Apache-2.0 OR MIT |
| new_debug_unreachable | 1.0.6 | MIT |
| num-conv | 0.2.2 | Apache-2.0 OR MIT |
| num_enum | 0.7.6 | Apache-2.0 OR BSD-3-Clause OR MIT |
| num_enum_derive | 0.7.6 | Apache-2.0 OR BSD-3-Clause OR MIT |
| objc2 | 0.6.5 | MIT |
| objc2-app-kit | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-cloud-kit | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-core-data | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-core-graphics | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-core-image | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-core-location | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-core-text | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-encode | 4.1.0 | MIT |
| objc2-exception-helper | 0.1.1 | Apache-2.0 OR MIT OR Zlib |
| objc2-foundation | 0.3.2 | MIT |
| objc2-io-surface | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-quartz-core | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-ui-kit | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-user-notifications | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| objc2-web-kit | 0.3.2 | Apache-2.0 OR MIT OR Zlib |
| option-ext | 0.2.0 | MPL-2.0 |
| pango | 0.22.9 | MIT |
| pango-sys | 0.22.11 | MIT |
| parking | 2.2.1 | Apache-2.0 OR MIT |
| parking_lot | 0.12.5 | Apache-2.0 OR MIT |
| parking_lot_core | 0.9.12 | Apache-2.0 OR MIT |
| percent-encoding | 2.3.2 | Apache-2.0 OR MIT |
| phf | 0.14.0 | MIT |
| phf_codegen | 0.14.0 | MIT |
| phf_generator | 0.14.0 | MIT |
| phf_macros | 0.14.0 | MIT |
| phf_shared | 0.14.0 | MIT |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT |
| pkg-config | 0.3.34 | Apache-2.0 OR MIT |
| plist | 1.10.5 | MIT |
| png | 0.18.1 | Apache-2.0 OR MIT |
| potential_utf | 0.1.6 | Unicode-3.0 |
| powerfmt | 0.2.1 | Apache-2.0 OR MIT |
| precomputed-hash | 0.1.1 | MIT |
| proc-macro-crate | 3.5.0 | Apache-2.0 OR MIT |
| quick-xml | 0.42.0 | MIT |
| r-efi | 5.3.0 | Apache-2.0 OR LGPL-2.1-or-later OR MIT |
| r-efi | 7.2.0 | Apache-2.0 OR LGPL-2.1-or-later OR MIT |
| raw-window-handle | 0.6.2 | Apache-2.0 OR MIT OR Zlib |
| redox_syscall | 0.5.18 | MIT |
| redox_users | 0.5.3 | MIT |
| regex | 1.13.2 | Apache-2.0 OR MIT |
| regex-automata | 0.4.19 | Apache-2.0 OR MIT |
| regex-syntax | 0.8.12 | Apache-2.0 OR MIT |
| reqwest | 0.13.5 | Apache-2.0 OR MIT |
| rustc-hash | 2.1.5 | Apache-2.0 OR MIT |
| rustc_version | 0.4.1 | Apache-2.0 OR MIT |
| rustversion | 1.0.23 | Apache-2.0 OR MIT |
| schemars | 0.8.22 | MIT |
| schemars_derive | 0.8.22 | MIT |
| scopeguard | 1.2.0 | Apache-2.0 OR MIT |
| selectors | 0.41.0 | MPL-2.0 |
| semver | 1.0.28 | Apache-2.0 OR MIT |
| serde | 1.0.230 | Apache-2.0 OR MIT |
| serde-untagged | 0.1.9 | Apache-2.0 OR MIT |
| serde_core | 1.0.230 | Apache-2.0 OR MIT |
| serde_derive | 1.0.230 | Apache-2.0 OR MIT |
| serde_derive_internals | 0.29.1 | Apache-2.0 OR MIT |
| serde_json | 1.0.157 | Apache-2.0 OR MIT |
| serde_repr | 0.1.21 | Apache-2.0 OR MIT |
| serde_spanned | 1.1.3 | Apache-2.0 OR MIT |
| serde_with | 3.25.0 | Apache-2.0 OR MIT |
| serde_with_macros | 3.25.0 | Apache-2.0 OR MIT |
| serialize-to-javascript | 0.1.2 | Apache-2.0 OR MIT |
| serialize-to-javascript-impl | 0.1.2 | Apache-2.0 OR MIT |
| servo_arc | 0.5.0 | Apache-2.0 OR MIT |
| sha2 | 0.11.3 | Apache-2.0 OR MIT |
| shlex | 2.0.1 | Apache-2.0 OR MIT |
| simd-adler32 | 0.3.10 | MIT |
| siphasher | 1.0.5 | Apache-2.0 OR MIT |
| slab | 0.4.12 | MIT |
| smallvec | 1.16.6 | Apache-2.0 OR MIT |
| socket2 | 0.6.7 | Apache-2.0 OR MIT |
| soup3 | 0.9.0 | MIT |
| soup3-sys | 0.9.0 | MIT |
| stable_deref_trait | 1.2.1 | Apache-2.0 OR MIT |
| static_vcruntime | 3.0.0 | Apache-2.0 OR MIT OR Zlib |
| string_cache | 0.11.0 | Apache-2.0 OR MIT |
| string_cache_codegen | 0.11.2 | Apache-2.0 OR MIT |
| strsim | 0.11.1 | MIT |
| swift-rs | 1.0.9 | Apache-2.0 OR MIT |
| syn | 2.0.119 | Apache-2.0 OR MIT |
| sync_wrapper | 1.0.3 | Apache-2.0 |
| synstructure | 0.14.0 | MIT |
| system-deps | 7.0.8 | Apache-2.0 OR MIT |
| system-deps | 9.0.1 | Apache-2.0 OR MIT |
| tao | 0.38.0 | Apache-2.0 |
| tao-macros | 0.1.4 | Apache-2.0 OR MIT |
| target-lexicon | 0.13.5 | Apache-2.0 WITH LLVM-exception |
| tauri | 2.13.1 | Apache-2.0 OR MIT |
| tauri-build | 2.8.1 | Apache-2.0 OR MIT |
| tauri-codegen | 2.8.1 | Apache-2.0 OR MIT |
| tauri-macros | 2.8.1 | Apache-2.0 OR MIT |
| tauri-runtime | 2.13.1 | Apache-2.0 OR MIT |
| tauri-runtime-wry | 2.14.0 | Apache-2.0 OR MIT |
| tauri-utils | 2.11.1 | Apache-2.0 OR MIT |
| tauri-winres | 0.3.7 | MIT |
| tendril | 0.5.1 | Apache-2.0 OR MIT |
| thiserror | 1.0.69 | Apache-2.0 OR MIT |
| thiserror-impl | 1.0.69 | Apache-2.0 OR MIT |
| time | 0.3.55 | Apache-2.0 OR MIT |
| time-core | 0.1.9 | Apache-2.0 OR MIT |
| time-macros | 0.2.32 | Apache-2.0 OR MIT |
| tinystr | 0.8.5 | Unicode-3.0 |
| tokio | 1.54.2 | MIT |
| tokio-util | 0.7.20 | MIT |
| toml | 1.2.3+spec-1.1.0 | Apache-2.0 OR MIT |
| toml_datetime | 1.1.3+spec-1.1.0 | Apache-2.0 OR MIT |
| toml_edit | 0.25.22+spec-1.1.0 | Apache-2.0 OR MIT |
| toml_parser | 1.1.7+spec-1.1.0 | Apache-2.0 OR MIT |
| toml_writer | 1.2.0+spec-1.1.0 | Apache-2.0 OR MIT |
| tower | 0.5.3 | MIT |
| tower-http | 0.6.11 | MIT |
| tower-layer | 0.3.3 | MIT |
| tower-service | 0.3.3 | MIT |
| tracing | 0.1.45 | MIT |
| tracing-core | 0.1.37 | MIT |
| tray-icon | 0.27.0 | Apache-2.0 OR MIT |
| try-lock | 0.2.5 | MIT |
| typeid | 1.0.3 | Apache-2.0 OR MIT |
| typenum | 1.20.1 | Apache-2.0 OR MIT |
| unicode-segmentation | 1.14.0 | Apache-2.0 OR MIT |
| url | 2.5.9 | Apache-2.0 OR MIT |
| urlpattern | 0.6.0 | MIT |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT |
| utf_types | 1.0.0 | Apache-2.0 OR MIT |
| uuid | 1.29.3 | Apache-2.0 OR MIT |
| version-compare | 0.2.2 | MIT |
| version_check | 0.9.5 | Apache-2.0 OR MIT |
| vswhom | 0.1.0 | MIT |
| vswhom-sys | 0.1.3 | MIT |
| want | 0.3.2 | MIT |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT |
| wasm-bindgen | 0.2.130 | Apache-2.0 OR MIT |
| wasm-bindgen-futures | 0.4.80 | Apache-2.0 OR MIT |
| wasm-bindgen-macro | 0.2.130 | Apache-2.0 OR MIT |
| wasm-bindgen-macro-support | 0.2.130 | Apache-2.0 OR MIT |
| wasm-bindgen-shared | 0.2.130 | Apache-2.0 OR MIT |
| wasm-streams | 0.5.0 | Apache-2.0 OR MIT |
| web-sys | 0.3.107 | Apache-2.0 OR MIT |
| web-time | 1.1.0 | Apache-2.0 OR MIT |
| web_atoms | 0.3.0 | Apache-2.0 OR MIT |
| webkit2gtk | 3.1.0 | MIT |
| webkit2gtk-sys | 3.1.0 | MIT |
| webview2-com | 0.39.1 | MIT |
| webview2-com-macros | 0.8.1 | MIT |
| webview2-com-sys | 0.39.1 | MIT |
| winapi | 0.3.9 | Apache-2.0 OR MIT |
| winapi-i686-pc-windows-gnu | 0.4.0 | Apache-2.0 OR MIT |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | Apache-2.0 OR MIT |
| window-vibrancy | 0.8.1 | Apache-2.0 OR MIT |
| windows | 0.62.2 | Apache-2.0 OR MIT |
| windows-collections | 0.3.2 | Apache-2.0 OR MIT |
| windows-core | 0.62.2 | Apache-2.0 OR MIT |
| windows-future | 0.3.2 | Apache-2.0 OR MIT |
| windows-implement | 0.60.2 | Apache-2.0 OR MIT |
| windows-interface | 0.59.3 | Apache-2.0 OR MIT |
| windows-link | 0.101.0 | Apache-2.0 OR MIT |
| windows-numerics | 0.3.1 | Apache-2.0 OR MIT |
| windows-result | 0.4.1 | Apache-2.0 OR MIT |
| windows-strings | 0.5.1 | Apache-2.0 OR MIT |
| windows-sys | 0.101.0 | Apache-2.0 OR MIT |
| windows-sys | 0.45.0 | Apache-2.0 OR MIT |
| windows-targets | 0.42.2 | Apache-2.0 OR MIT |
| windows-threading | 0.2.1 | Apache-2.0 OR MIT |
| windows-version | 0.1.7 | Apache-2.0 OR MIT |
| windows_aarch64_gnullvm | 0.42.2 | Apache-2.0 OR MIT |
| windows_aarch64_msvc | 0.42.2 | Apache-2.0 OR MIT |
| windows_i686_gnu | 0.42.2 | Apache-2.0 OR MIT |
| windows_i686_msvc | 0.42.2 | Apache-2.0 OR MIT |
| windows_x86_64_gnu | 0.42.2 | Apache-2.0 OR MIT |
| windows_x86_64_gnullvm | 0.42.2 | Apache-2.0 OR MIT |
| windows_x86_64_msvc | 0.42.2 | Apache-2.0 OR MIT |
| winnow | 1.0.5 | MIT |
| winreg | 0.56.0 | MIT |
| wit-bindgen | 0.57.1 | Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT |
| writeable | 0.6.4 | Unicode-3.0 |
| wry | 0.58.2 | Apache-2.0 OR MIT |
| x11 | 2.21.0 | MIT |
| x11-dl | 2.21.0 | MIT |
| yoke | 0.8.4 | Unicode-3.0 |
| yoke-derive | 0.8.4 | Unicode-3.0 |
| zerofrom | 0.1.8 | Unicode-3.0 |
| zerofrom-derive | 0.1.8 | Unicode-3.0 |
| zerotrie | 0.2.5 | Unicode-3.0 |
| zerovec | 0.11.9 | Unicode-3.0 |
| zerovec-derive | 0.11.7 | Unicode-3.0 |
| zlib-rs | 0.6.10 | Zlib |

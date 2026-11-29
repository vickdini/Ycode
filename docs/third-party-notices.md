# Third-party notices

## AssetKit

[src/assets_car.rs](../src/assets_car.rs) writes `Assets.car` files in the layout of AssetKit (https://github.com/xtool-org/AssetKit), including changes from its pull requests #3 and #6.

```
MIT License

Copyright (c) 2026 the AssetKit contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

---

## Third-party code

This repository vendors Apple's LZFSE reference implementation under
`Sources/CLZFSE/`, distributed under the BSD 3-Clause License. The original
license text and provenance are recorded at `Sources/CLZFSE/LICENSE` and
`Sources/CLZFSE/UPSTREAM.md`.
```

## SQLite

`assets/guest/libsqlite3.dylib` is SQLite 3.54.1, compiled from the
amalgamation published at https://sqlite.org by `tools/build-guest-sqlite.sh`.
SQLite is in the public domain: "The author disclaims copyright to this source
code."

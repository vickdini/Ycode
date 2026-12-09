# Third-party notices

Ycode is free software under the GNU General Public License, version 3 or later
(see [LICENSE](../LICENSE)). This page lists the code Ycode adapts or ships
that isn't a Rust crate. The installers and archives also carry
`THIRD-PARTY-LICENSES.txt`, which [third-party-licenses.py](../tools/third-party-licenses.py)
writes with the license of every crate in the binary followed by this page.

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
```

Ycode compresses with the `lzfse_rust` crate, whose license is with the other
crates' in `THIRD-PARTY-LICENSES.txt`.

## SQLite

`assets/guest/libsqlite3.dylib` is SQLite 3.54.1, compiled from the
amalgamation published at https://sqlite.org by `tools/build-guest-sqlite.sh`.
SQLite is in the public domain: "The author disclaims copyright to this source
code."

## Flutter

The launcher shells in `flutter-shells/` hold a `Runner.app` built by
[build-flutter-shells.sh](../tools/build-flutter-shells.sh) after Flutter's iOS
app template, including its compiled launch screen.

The simulator plugin shells also carry the Flutter Authors' BSD-licensed
[`path_provider_foundation` 2.4.2](https://pub.dev/packages/path_provider_foundation/versions/2.4.2)
and [`url_launcher_ios` 6.3.4](https://pub.dev/packages/url_launcher_ios/versions/6.3.4).
Each bundle includes both upstream license texts in `Runner.app/PluginLicenses/`.

```
Copyright 2014 The Flutter Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

    * Redistributions of source code must retain the above copyright
      notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
      copyright notice, this list of conditions and the following
      disclaimer in the documentation and/or other materials provided
      with the distribution.
    * Neither the name of Google Inc. nor the names of its
      contributors may be used to endorse or promote products derived
      from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

Ycode downloads the Flutter engine (`Flutter.framework`) and Flutter itself
from Google's servers when it needs them; it doesn't redistribute them.

## OpenH264

Screen recordings ([simulator_record.rs](../src/simulator_record.rs)) are
encoded with Cisco's OpenH264 (https://github.com/cisco/openh264, revision
1bca623), which the `openh264-sys2` crate compiles from source into Ycode. Its
BSD 2-Clause license, copyright (c) 2013 Cisco Systems, is with the crates' in
`THIRD-PARTY-LICENSES.txt`, under `openh264-sys2`.

H.264 is covered by patents in some countries. Cisco pays the royalties for the
OpenH264 binaries it distributes itself, but that license does not extend to
copies compiled from source, such as the one in Ycode. Ycode's license grants
no patent rights for H.264; check whether they matter where you distribute
Ycode or the videos it makes.

## Standard license texts

[tools/licenses](../tools/licenses) holds standard license texts from the SPDX
License List (https://github.com/spdx/license-list-data), used for crates that
don't ship their own license file.

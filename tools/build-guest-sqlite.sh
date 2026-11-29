#!/bin/zsh
# Builds assets/guest/libsqlite3.dylib, the SQLite that Ycode loads for apps
# linking iOS's /usr/lib/libsqlite3.dylib (sqflite, Core Data, ...). It runs as
# guest code, so the app gets real SQLite on top of Ycode's container file
# system. SQLite is in the public domain. Needs macOS with Xcode.
set -euo pipefail
VERSION=3540100   # 3.54.1
YEAR=2026
SHA3_256=92281c86e2957f9b9305890f9ac04204caa7b677cc868dc326d942689df28e30
REPO=${0:A:h:h}
work=$(mktemp -d)
trap 'rm -rf $work' EXIT
curl -fsSL -o $work/sqlite.zip https://sqlite.org/$YEAR/sqlite-amalgamation-$VERSION.zip
# sqlite.org publishes SHA3-256 hashes.
python3 -c 'import hashlib, sys; sys.exit(hashlib.sha3_256(open(sys.argv[1], "rb").read()).hexdigest() != sys.argv[2])' \
  $work/sqlite.zip $SHA3_256 || { echo "sqlite.zip doesn't match its published hash" >&2; exit 1; }
unzip -q $work/sqlite.zip -d $work
src=$work/sqlite-amalgamation-$VERSION
# Options close to iOS's own build: full-text search, R*Tree, sessions, and
# serialized threading off by default (sqflite opens one connection per
# database and serializes access itself). Memory-mapped I/O stays off.
xcrun --sdk iphonesimulator clang -target arm64-apple-ios15.0-simulator \
  -isysroot "$(xcrun --sdk iphonesimulator --show-sdk-path)" \
  -O2 -dynamiclib -o $work/libsqlite3.dylib $src/sqlite3.c \
  -install_name /usr/lib/libsqlite3.dylib -compatibility_version 9.0.0 -current_version 354.1.0 \
  -DSQLITE_THREADSAFE=2 -DSQLITE_DEFAULT_MEMSTATUS=0 -DSQLITE_MAX_MMAP_SIZE=0 \
  -DSQLITE_ENABLE_FTS3 -DSQLITE_ENABLE_FTS3_PARENTHESIS -DSQLITE_ENABLE_FTS4 -DSQLITE_ENABLE_FTS5 \
  -DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_COLUMN_METADATA -DSQLITE_ENABLE_PREUPDATE_HOOK \
  -DSQLITE_ENABLE_SESSION -DSQLITE_ENABLE_SNAPSHOT -DSQLITE_ENABLE_UNLOCK_NOTIFY \
  -DSQLITE_ENABLE_DBSTAT_VTAB -DSQLITE_OMIT_LOAD_EXTENSION -DHAVE_USLEEP=1 -DHAVE_LOCALTIME_R=1 \
  -DSQLITE_ENABLE_LOCKING_STYLE=0 -DSQLITE_WITHOUT_ZONEMALLOC
strip -x $work/libsqlite3.dylib
install -m 644 $work/libsqlite3.dylib $REPO/assets/guest/libsqlite3.dylib
ls -l $REPO/assets/guest/libsqlite3.dylib

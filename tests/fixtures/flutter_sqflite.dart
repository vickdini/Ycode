import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:path/path.dart';
import 'package:sqflite/sqflite.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(SqfliteProbe(result: probe()));
}

// Exercises sqflite as apps use it: open with a schema, insert, query,
// update, delete, a transaction that rolls back, a batch, raw SQL with
// arguments, blobs, and a database that persists across launches.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  final path = join(await getDatabasesPath(), 'probe.db');
  final db = await openDatabase(
    path,
    version: 2,
    onCreate: (db, version) async {
      await db.execute(
          'CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT, score REAL, data BLOB)');
      await db.execute('CREATE TABLE launches (n INTEGER)');
    },
  );
  await db.insert('launches', {'n': 1});
  final launches =
      Sqflite.firstIntValue(await db.rawQuery('SELECT COUNT(*) FROM launches'))!;

  await db.delete('notes');
  final a = await db.insert('notes', {'title': 'alpha', 'score': 1.5, 'data': Uint8List.fromList([1, 2, 3])});
  final b = await db.insert('notes', {'title': 'beta', 'score': 2.5});
  await db.update('notes', {'title': 'gamma'}, where: 'id = ?', whereArgs: [b]);
  try {
    await db.transaction((txn) async {
      await txn.insert('notes', {'title': 'rolled back'});
      throw StateError('roll back');
    });
  } on StateError {
    // Expected.
  }
  final batch = db.batch();
  for (var i = 0; i < 3; i++) {
    batch.insert('notes', {'title': 'batch $i', 'score': i});
  }
  await batch.commit(noResult: true);
  final rows = await db.query('notes', orderBy: 'id');
  final titles = rows.map((r) => r['title']).join(',');
  final blob = rows.first['data'] as List<int>?;
  final sum = (await db.rawQuery('SELECT SUM(score) AS s FROM notes WHERE score > ?', [0]))
      .first['s'];
  final version = await db.getVersion();
  final sqlite = (await db.rawQuery('SELECT sqlite_version() AS v')).first['v'];
  var constraint = 'none';
  try {
    await db.insert('notes', {'id': a, 'title': 'duplicate'});
  } on DatabaseException catch (e) {
    constraint = e.isUniqueConstraintError() ? 'unique' : 'other';
  }
  await db.close();

  final failures = <String>[
    if (titles != 'alpha,gamma,batch 0,batch 1,batch 2') 'titles=$titles',
    if (blob == null || blob.join(',') != '1,2,3') 'blob=$blob',
    if (sum != 7.0) 'sum=$sum',
    if (version != 2) 'version=$version',
    if (constraint != 'unique') 'constraint=$constraint',
  ];
  final result = failures.isEmpty
      ? 'SQLite OK\nsqlite $sqlite, 5 rows, sum $sum\nLaunches: $launches'
      : 'Mismatched SQLite: ${failures.join(', ')}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class SqfliteProbe extends StatelessWidget {
  const SqfliteProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('SQLite probe')),
        body: Center(
          child: FutureBuilder<String>(
            future: result,
            builder: (context, snapshot) {
              if (snapshot.hasError) {
                // ignore: avoid_print
                print('ycode-probe: error ${snapshot.error}');
              }
              return Text(
                snapshot.data ??
                    (snapshot.hasError ? 'Error: ${snapshot.error}' : 'Loading'),
                textAlign: TextAlign.center,
              );
            },
          ),
        ),
      ),
    );
  }
}

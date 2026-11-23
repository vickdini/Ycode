import 'dart:io';

import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(PathProbe(result: probe()));
}

Future<String> probe() async {
  final docs = await getApplicationDocumentsDirectory();
  final temp = await getTemporaryDirectory();
  await docs.create(recursive: true);
  final file = File.fromUri(docs.uri.resolve('probe.txt'));
  await file.writeAsString('Read/write OK');
  return '${await file.readAsString()}\nDocuments: ${docs.path}\nCache: ${temp.path}';
}

class PathProbe extends StatelessWidget {
  const PathProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Path provider probe')),
        body: Center(
          child: FutureBuilder<String>(
            future: result,
            builder: (context, snapshot) {
              return Text(
                snapshot.data ??
                    (snapshot.hasError
                        ? 'Error: ${snapshot.error}'
                        : 'Loading'),
              );
            },
          ),
        ),
      ),
    );
  }
}

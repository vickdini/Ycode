import 'dart:async';

import 'package:connectivity_plus/connectivity_plus.dart';
import 'package:flutter/material.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(ConnectivityProbe(result: probe()));
}

// Asks connectivity_plus for the current connection types twice, as apps do:
// checkConnectivity, which reads NWPathMonitor's current path, and the first
// event of onConnectivityChanged, which starts the monitor and reports its
// path. tests/flutter_connectivity.py checks the line it prints.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  final connectivity = Connectivity();
  final checked = await connectivity.checkConnectivity();
  final changed = await connectivity.onConnectivityChanged.first
      .timeout(const Duration(seconds: 10));
  final names = (List<ConnectivityResult> results) =>
      results.map((result) => result.name).join(',');
  final result = 'Connectivity OK\ncheck=${names(checked)}\nstream=${names(changed)}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class ConnectivityProbe extends StatelessWidget {
  const ConnectivityProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Connectivity probe')),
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

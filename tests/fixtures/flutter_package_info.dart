import 'package:flutter/material.dart';
import 'package:package_info_plus/package_info_plus.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(PackageInfoProbe(result: probe()));
}

// Reads PackageInfo through package_info_plus. The fixture's pubspec sets
// version 1.2.3+45, which Flutter writes to CFBundleShortVersionString and
// CFBundleVersion. Install and update times are checked for being plausible
// and printed as milliseconds, so tests/flutter_package_info.py can check that
// a second launch keeps the install time.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  final info = await PackageInfo.fromPlatform();
  final now = DateTime.now();
  final installed = info.installTime;
  final updated = info.updateTime;
  final failures = <String>[
    if (installed == null || installed.isAfter(now) || now.difference(installed).inDays > 3650)
      'installTime=$installed',
    if (updated == null || updated.isAfter(now)) 'updateTime=$updated',
  ];
  final fields = [
    'appName=${info.appName}',
    'packageName=${info.packageName}',
    'version=${info.version}',
    'buildNumber=${info.buildNumber}',
    'buildSignature=${info.buildSignature}',
    'installerStore=${info.installerStore}',
    'installTime=${installed?.millisecondsSinceEpoch}',
  ];
  final result = failures.isEmpty
      ? 'Package info OK\n${fields.join('\n')}'
      : 'Mismatched package info: ${failures.join(', ')}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class PackageInfoProbe extends StatelessWidget {
  const PackageInfoProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Package info probe')),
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

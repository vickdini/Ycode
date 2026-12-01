import 'dart:io';

import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';
import 'package:url_launcher/url_launcher.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final documents = await getApplicationDocumentsDirectory();
  final support = await getApplicationSupportDirectory();
  if (!documents.path.endsWith('/Documents')) {
    throw StateError('Unexpected Documents path: ${documents.path}');
  }
  await support.create(recursive: true);
  final file = File.fromUri(support.uri.resolve('plugin-probe.txt'));
  await file.writeAsString('Path provider OK');
  if (await file.readAsString() != 'Path provider OK') {
    throw StateError('Could not read the file written to Application Support');
  }

  if (await canLaunchUrl(Uri.parse('ycode-unregistered://probe'))) {
    throw StateError('The simulator accepted an unregistered URL scheme');
  }
  final url = Uri.parse('https://example.com/ycode');
  if (!await launchUrl(url, mode: LaunchMode.externalApplication)) {
    throw StateError('Could not launch the URL externally');
  }
  if (!await launchUrl(url, mode: LaunchMode.inAppBrowserView)) {
    throw StateError('Could not present the in-app browser');
  }
  await closeInAppWebView();

  debugPrint('YCODE_NATIVE_PLUGINS_OK');
  runApp(const MaterialApp(
    home: Scaffold(body: Center(child: Text('Native plugins passed'))),
  ));
}

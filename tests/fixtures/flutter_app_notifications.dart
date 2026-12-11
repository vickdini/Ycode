import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

// Runs the app notification checks: asks the Swift app delegate
// (flutter_app_notifications.swift) for its result, then hands it to the
// Objective-C probe (flutter_app_notifications.m), which logs it and runs its
// checks again from the method channel call. The panel turns green once the
// Swift checks said OK and the probe finished, red otherwise, and stays grey
// while waiting; tests/flutter_app_notifications.py checks the probe's log.
const channel = MethodChannel('ycode/app_notifications');
const swiftChannel = MethodChannel('ycode/app_notifications_swift');

Future<String> runChecks() async {
  final swift = await swiftChannel.invokeMethod<String>('result') ?? 'no result';
  final native = await channel.invokeMethod<String>('run', swift);
  return swift == 'OK' && native == 'done' ? 'OK' : 'Swift: $swift, native: $native';
}

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(NotificationsProbe(result: runChecks()));
}

class NotificationsProbe extends StatelessWidget {
  const NotificationsProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('App notifications probe')),
        body: FutureBuilder<String>(
          future: result,
          builder: (context, snapshot) {
            final text = snapshot.data ??
                (snapshot.hasError ? 'Error: ${snapshot.error}' : 'Loading');
            final passed = text == 'OK';
            final failed = snapshot.hasData || snapshot.hasError;
            return Center(
              child: Container(
                width: 240,
                height: 120,
                alignment: Alignment.center,
                color: passed
                    ? const Color(0xFF00C853)
                    : failed
                        ? const Color(0xFFD50000)
                        : const Color(0xFF9E9E9E),
                child: Text(passed ? 'App notifications OK' : text),
              ),
            );
          },
        ),
      ),
    );
  }
}

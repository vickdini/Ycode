import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

// Shows the result of the Swift lifetime checks in
// flutter_swift_lifetimes.swift: a green panel for "OK", red otherwise.
const channel = MethodChannel('ycode/swift_lifetimes');

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(LifetimesProbe(result: channel.invokeMethod<String>('result')));
}

class LifetimesProbe extends StatelessWidget {
  const LifetimesProbe({super.key, required this.result});

  final Future<String?> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Swift lifetimes probe')),
        body: FutureBuilder<String?>(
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
                child: Text(passed ? 'Swift lifetimes OK' : text),
              ),
            );
          },
        ),
      ),
    );
  }
}

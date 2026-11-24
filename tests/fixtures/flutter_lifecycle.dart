import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

// Records the AppLifecycleState changes Flutter's AppLifecycleListener sees and
// sends each one to the native probe in flutter_lifecycle.m over the
// "ycode/lifecycle" method channel. The probe keeps them in its log next to the
// UIKit callbacks and notifications, in NSUserDefaults, where
// tests/flutter_lifecycle.py reads them from the app container.
//
// The test sends the app home, opens it again from the home screen, locks the
// device, and unlocks it. The panel turns green once Flutter has seen the whole
// sequence, red if it sees an unexpected state, and stays grey while waiting.
const channel = MethodChannel('ycode/lifecycle');

// Each trip away from the app and back: home, then open; lock, then unlock.
const trip = ['inactive', 'hidden', 'paused', 'hidden', 'inactive', 'resumed'];
const expected = [...trip, ...trip];

void main() => runApp(const LifecycleProbe());

class LifecycleProbe extends StatefulWidget {
  const LifecycleProbe({super.key});

  @override
  State<LifecycleProbe> createState() => _LifecycleProbeState();
}

class _LifecycleProbeState extends State<LifecycleProbe> {
  final states = <String>[];
  late final AppLifecycleListener listener;
  int heartbeat = 0;
  Timer? timer;

  @override
  void initState() {
    super.initState();
    listener = AppLifecycleListener(onStateChange: (state) {
      setState(() => states.add(state.name));
      channel.invokeMethod<void>('state', state.name);
    });
    // Keep drawing frames while the app is in front, so the test can count
    // them before and after each trip.
    timer = Timer.periodic(const Duration(milliseconds: 100), (_) {
      setState(() => heartbeat++);
    });
  }

  @override
  void dispose() {
    timer?.cancel();
    listener.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    // The app may report resumed once at launch, before the first trip.
    final seen = states.isNotEmpty && states.first == 'resumed' ? states.sublist(1) : states;
    var matches = seen.length <= expected.length;
    for (var index = 0; matches && index < seen.length; index++) {
      matches = seen[index] == expected[index];
    }
    final passed = matches && seen.length == expected.length;
    final color = passed
        ? const Color(0xFF00C853)
        : matches
            ? const Color(0xFF9E9E9E)
            : const Color(0xFFD50000);
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Lifecycle probe')),
        body: Column(
          children: [
            Container(width: 240, height: 120, margin: const EdgeInsets.all(16), color: color),
            Text('frame $heartbeat'),
            Text(states.join(' ')),
          ],
        ),
      ),
    );
  }
}

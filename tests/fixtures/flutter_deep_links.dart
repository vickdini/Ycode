import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

// Collects the links the app receives: the native probe in flutter_deep_links.m
// reports what UIKit delivers to the app delegate, and Flutter's router reports
// each link it pushes. Shows a green panel once every expected event arrived,
// red as soon as an unexpected one does, and grey while waiting.
//
// tests/flutter_deep_links.py launches the app twice:
//  - with the custom-scheme URL ycode-deep-links://launch/1, then delivers
//    ycode-deep-links://mid/2 and the universal link
//    https://links.ycode.example/universal/3 while it runs;
//  - with the universal link https://links.ycode.example/universal/launch.
// Each time the app also opens its own scheme and presents view controllers.
const channel = MethodChannel('ycode/deep_links');

const selfUrl = 'ycode-deep-links://self';
const browsingWeb = 'NSUserActivityTypeBrowsingWeb';
const shared = [
  'self:canOpen=1 opened=1 universalOnly=0',
  'open:$selfUrl',
  'route:$selfUrl',
  'chain:ok',
];
const launchedWithUrl = [
  'launch-url:ycode-deep-links://launch/1',
  'open:ycode-deep-links://launch/1',
  'route:ycode-deep-links://launch/1',
  'open:ycode-deep-links://mid/2',
  'route:ycode-deep-links://mid/2',
  'activity:$browsingWeb https://links.ycode.example/universal/3',
  'route:https://links.ycode.example/universal/3',
  ...shared,
];
const launchedWithUniversalLink = [
  'launch-activity:$browsingWeb',
  'activity:$browsingWeb https://links.ycode.example/universal/launch',
  'route:https://links.ycode.example/universal/launch',
  ...shared,
];

void main() => runApp(const DeepLinksProbe());

class DeepLinksProbe extends StatefulWidget {
  const DeepLinksProbe({super.key});

  @override
  State<DeepLinksProbe> createState() => _DeepLinksProbeState();
}

class _DeepLinksProbeState extends State<DeepLinksProbe> with WidgetsBindingObserver {
  final events = <String>[];
  int heartbeat = 0;
  Timer? timer;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    channel.setMethodCallHandler((call) async {
      if (call.method == 'event') add(call.arguments as String);
      return null;
    });
    // Keep drawing frames so the test can capture one after late events.
    timer = Timer.periodic(const Duration(milliseconds: 100), (_) {
      setState(() => heartbeat++);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => probe());
  }

  @override
  void dispose() {
    timer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  void add(String event) => setState(() => events.add(event));

  Future<void> probe() async {
    try {
      final early = await channel.invokeListMethod<String>('events') ?? [];
      setState(() => events.insertAll(0, early));
      add('self:${await channel.invokeMethod<String>('openSelf')}');
      add('chain:${await channel.invokeMethod<String>('present')}');
    } catch (error) {
      add('error:$error');
    }
  }

  @override
  Future<bool> didPushRouteInformation(RouteInformation routeInformation) async {
    add('route:${routeInformation.uri}');
    return true;
  }

  List<String> get expected =>
      events.any((event) => event.startsWith('launch-activity:'))
          ? launchedWithUniversalLink
          : launchedWithUrl;

  @override
  Widget build(BuildContext context) {
    final wanted = expected;
    final unexpected = events.where((event) => !wanted.contains(event)).toList();
    final missing = wanted.where((event) => !events.contains(event)).toList();
    final duplicates = events.length != events.toSet().length;
    final passed = unexpected.isEmpty && missing.isEmpty && !duplicates;
    final failed = unexpected.isNotEmpty || duplicates;
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Deep links probe')),
        body: Column(
          children: [
            Container(
              width: 240,
              height: 120,
              margin: const EdgeInsets.all(16),
              alignment: Alignment.center,
              color: passed
                  ? const Color(0xFF00C853)
                  : failed
                      ? const Color(0xFFD50000)
                      : const Color(0xFF9E9E9E),
              child: Text(passed ? 'Deep links OK' : '${events.length}/${wanted.length}'),
            ),
            for (final event in failed ? unexpected : missing)
              Text(event, style: const TextStyle(fontSize: 10)),
            Text('$heartbeat', style: const TextStyle(fontSize: 8)),
          ],
        ),
      ),
    );
  }
}

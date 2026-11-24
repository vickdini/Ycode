import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

// Exercises the native side in flutter_channels.swift and the probe plugins:
// event channels fed by timers and dispatch queues, an event stream error,
// cancelling a stream, native calls into Dart, and plugins registered by
// GeneratedPluginRegistrant. A green panel means every check matched.
const calls = MethodChannel('ycode/calls');

const expected = <String, String>{
  'ticks': 'tick 1, tick 2, tick 3, done',
  'errors': 'boom: native error (42), done',
  'endless': '1, 2, cancelled',
  'objc events': '10, 20, done',
  'objc': 'objc hi',
  'objc literals': '[a, b, 3]; {k0: [1, 2.5], k1: 1, k2: v}; '
      '3, b, 3, true, 2, 3, v, [1, 2.5], 3, 1, 1, 1234567890123, 2.0, 3.0, 1, '
      '6, 3, 1, 4, 3, true, true, true',
  'swift': 'swift hi',
  'ping': '42',
  'native': 'reply=42 listens=3 cancels=1 handlers=2',
  'dispatch': 'offMain=3 utility=3 main=true serial=s1 s2 s3 store= r2 r1 w r3',
  'protocols': 'direct=small s,large 10 l,class c,object '
      'cast=small s,large 10 l,class c,+class c,object,+object '
      'objects=2 nsobjects=1 anyObject=class o generic=large 20 g copy=large 10 l',
  'waits': 'semaphore=timedOut wall=timedOut group=success worked=1 apply=10 item=2 '
      'label=ycode.apply',
  'stdlib': 'conditional=[small a|small b] plain=false error=7 caught=3 three=ada,36,p '
      'described=42;text;2.5;true;[1, 2];labelled 3 '
      'printed=42;text;2.5;true;[1, 2];labelled 3 '
      'hashables=4 keys=4 same=true different=false squares=[0, 1, 4, 9] ready=true',
  'queues': 'inactive=timedOut,success suspended=timedOut,success target=timedOut,success '
      'qos=true,true item=1 cancelled=true apply=success timer=3,true',
};

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const MaterialApp(home: ChannelsProbe()));
}

class ChannelsProbe extends StatefulWidget {
  const ChannelsProbe({super.key});

  @override
  State<ChannelsProbe> createState() => _ChannelsProbeState();
}

class _ChannelsProbeState extends State<ChannelsProbe> {
  final results = <String, String>{};
  String? verdict;
  int heartbeat = 0;

  void record(String key, String value) => setState(() => results[key] = value);

  /// Collects a stream's events, errors, and end into one line.
  Future<void> collect(String key, String channel) {
    final parts = <String>[];
    final done = Completer<void>();
    EventChannel(channel).receiveBroadcastStream().listen(
      (event) => record(key, (parts..add('$event')).join(', ')),
      onError: (Object error) {
        final e = error as PlatformException;
        record(key, (parts..add('${e.code}: ${e.message} (${e.details})')).join(', '));
      },
      onDone: () {
        record(key, (parts..add('done')).join(', '));
        done.complete();
      },
    );
    return done.future;
  }

  /// Takes two events from an endless stream, then cancels it.
  Future<void> cancelAfterTwo() async {
    final parts = <String>[];
    final two = Completer<void>();
    late StreamSubscription<dynamic> subscription;
    subscription = const EventChannel('ycode/endless').receiveBroadcastStream().listen((event) {
      record('endless', (parts..add('$event')).join(', '));
      if (parts.length == 2) two.complete();
    });
    await two.future;
    await subscription.cancel();
    record('endless', (parts..add('cancelled')).join(', '));
  }

  /// Answers the native ping and waits for the native side to report the reply.
  Future<void> answerNative() {
    final pong = Completer<void>();
    calls.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'ping':
          return ((call.arguments as Map)['value'] as int) + 1;
        case 'pong':
          record('ping', call.arguments as String);
          pong.complete();
      }
      return null;
    });
    calls.invokeMethod<void>('start');
    return pong.future;
  }

  Future<void> run() async {
    const objc = MethodChannel('ycode_objc_probe');
    const swift = MethodChannel('ycode_swift_probe');
    await Future.wait([
      collect('ticks', 'ycode/ticks'),
      collect('errors', 'ycode/errors'),
      collect('objc events', 'ycode_objc_probe/events'),
      cancelAfterTwo(),
      answerNative(),
      objc.invokeMethod<String>('hello', 'hi').then((v) => record('objc', '$v')),
      objc.invokeMethod<List<Object?>>('literals').then((v) {
        // The dictionary's keys in order, as NSDictionary does not keep one.
        final map = v![1]! as Map<Object?, Object?>;
        final keys = map.keys.map((key) => '$key').toList()..sort();
        final sorted = keys.map((key) => '$key: ${map[key]}').join(', ');
        record('objc literals', '${v[0]}; {$sorted}; ${v.skip(2).join(', ')}');
      }),
      swift.invokeMethod<String>('hello', 'hi').then((v) => record('swift', '$v')),
      calls.invokeMethod<String>('dispatch').then((v) => record('dispatch', '$v')),
      calls.invokeMethod<String>('protocols').then((v) => record('protocols', '$v')),
      calls.invokeMethod<String>('waits').then((v) => record('waits', '$v')),
      calls.invokeMethod<String>('stdlib').then((v) => record('stdlib', '$v')),
      calls.invokeMethod<String>('queues').then((v) => record('queues', '$v')),
    ]).timeout(const Duration(seconds: 30));
    record('native', '${await calls.invokeMethod<String>('summary')}');
  }

  @override
  void initState() {
    super.initState();
    run().then((_) {
      final failed = expected.keys.where((key) => results[key] != expected[key]);
      // The log (YCODE_TRACE_FLUTTER) shows what each mismatched check saw.
      for (final key in failed) {
        print('Channels mismatch $key: ${results[key]}');
      }
      return failed.isEmpty ? 'Channels OK' : 'Mismatch: ${failed.join(', ')}';
    }, onError: (Object error) => 'Error: $error').then((text) {
      setState(() => verdict = text);
      // Keep rendering after the verdict so the test may capture any later
      // frame: the panel color no longer changes.
      Timer.periodic(const Duration(milliseconds: 250), (_) => setState(() => heartbeat++));
    });
  }

  @override
  Widget build(BuildContext context) {
    final passed = verdict == 'Channels OK';
    return Scaffold(
      appBar: AppBar(title: const Text('Channels probe')),
      body: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            // The verdict comes first so that the long result lines below it
            // never push it off a small screen.
            Center(
              child: Container(
                width: 240,
                height: 120,
                alignment: Alignment.center,
                color: verdict == null
                    ? const Color(0xFF9E9E9E)
                    : passed
                        ? const Color(0xFF00C853)
                        : const Color(0xFFD50000),
                child: Text(verdict ?? 'Waiting for native events'),
              ),
            ),
            Text('Heartbeat: $heartbeat'),
            const SizedBox(height: 16),
            Expanded(
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    for (final key in expected.keys) Text('$key: ${results[key] ?? '…'}'),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

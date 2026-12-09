// Shows what the geolocator plugin and the native probe in flutter_location.m
// report about the simulated location.
//
// Each report is a row keyed by its first character. The rows are drawn in a
// fixed order as grey cells in the safe area's top left corner, one 8-point
// cell per character, whose red, green, and blue channels all equal the
// character code. A row that hasn't arrived yet shows its key and "-". Unused
// cells are black. tests/flutter_location.py reads the rows back.
//
// Rows from geolocator (geolocator_apple's CLLocationManager code):
//   p  checkPermission, requestPermission, isLocationServiceEnabled
//   g  getCurrentPosition: latitude and longitude with five decimals, or the
//      error: "denied", "timeout", or the exception type
//   h  that position's accuracy, altitude ("-" when invalid), and is_mocked
//   z  that position's timestamp in seconds after the simulated clock's start
//   s  the position stream: updates, distinct coordinates, the highest speed in
//      dm/s, or "!" and the error type
//   l  the stream's latest latitude and longitude with four decimals
//   k  the stream's latest speed in dm/s and heading in degrees
// Rows from the native probe (see flutter_location.m): a, o, u, r, m, i. They
// stay "-" in a build without it.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:geolocator/geolocator.dart';

const channel = MethodChannel('ycode/location');
const cell = 8.0;
const columns = 32;
const keys = ['p', 'g', 'h', 'z', 's', 'l', 'k', 'a', 'o', 'u', 'r', 'm', 'i'];
// The Unix time the simulated clock starts at.
const clockStart = 1760000000;

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: LocationProbe()));
}

class LocationProbe extends StatefulWidget {
  const LocationProbe({super.key});

  @override
  State<LocationProbe> createState() => _LocationProbeState();
}

String describe(Object error) {
  if (error is PermissionDeniedException) return 'denied';
  if (error is TimeoutException) return 'timeout';
  final name = error.runtimeType.toString();
  return name.length > 24 ? name.substring(0, 24) : name;
}

class _LocationProbeState extends State<LocationProbe> {
  final rows = <String, String>{};
  final coordinates = <String>{};
  int updates = 0;
  int fastest = 0;
  int heartbeat = 0;
  Timer? timer;
  StreamSubscription<Position>? subscription;

  @override
  void initState() {
    super.initState();
    channel.setMethodCallHandler((call) async {
      if (call.method == 'event') add(call.arguments as String);
      return null;
    });
    // Keep drawing frames so the test can capture one after late events.
    timer = Timer.periodic(const Duration(milliseconds: 100), (_) {
      setState(() => heartbeat++);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => start());
  }

  Future<void> start() async {
    // Without the native probe, as in an app that `ycode flutter run` builds,
    // only geolocator reports.
    var native = true;
    try {
      final early = await channel.invokeListMethod<String>('events') ?? [];
      early.forEach(add);
    } on MissingPluginException {
      native = false;
    }
    final checked = await Geolocator.checkPermission();
    final requested = await Geolocator.requestPermission();
    final enabled = await Geolocator.isLocationServiceEnabled();
    add('p${checked.index},${requested.index},${enabled ? 1 : 0}');
    if (native) await channel.invokeMethod<void>('start');
    try {
      final position = await Geolocator.getCurrentPosition(
        locationSettings: const LocationSettings(
          accuracy: LocationAccuracy.best,
          timeLimit: Duration(seconds: 2),
        ),
      );
      add('g${position.latitude.toStringAsFixed(5)},${position.longitude.toStringAsFixed(5)}');
      final altitude = position.altitudeAccuracy > 0 ? position.altitude.round().toString() : '-';
      add('h${position.accuracy.round()},$altitude,${position.isMocked ? 1 : 0}');
      add('z${position.timestamp.millisecondsSinceEpoch ~/ 1000 - clockStart}');
    } catch (error) {
      add('g${describe(error)}');
    }
    subscription = Geolocator.getPositionStream(
      locationSettings: const LocationSettings(accuracy: LocationAccuracy.best),
    ).listen(
      (position) {
        updates++;
        final latitude = position.latitude.toStringAsFixed(4);
        final longitude = position.longitude.toStringAsFixed(4);
        coordinates.add('$latitude,$longitude');
        final speed = (position.speed * 10).round();
        if (speed > fastest) fastest = speed;
        add('s$updates,${coordinates.length},$fastest');
        add('l$latitude,$longitude');
        add('k$speed,${position.heading.round()}');
      },
      onError: (Object error) => add('s!${describe(error)}'),
    );
  }

  @override
  void dispose() {
    timer?.cancel();
    subscription?.cancel();
    super.dispose();
  }

  void add(String event) {
    if (event.isEmpty) return;
    setState(() => rows[event[0]] = event);
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final lines = [for (final key in keys) rows[key] ?? '$key-'];
    return ColoredBox(
      color: const Color(0xFF101820),
      child: Padding(
        padding: media.padding + const EdgeInsets.all(cell),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final row in lines)
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  for (var i = 0; i < columns; i++)
                    SizedBox.square(
                      dimension: cell,
                      child: ColoredBox(
                        color: i < row.length
                            ? Color.fromARGB(
                                255, row.codeUnitAt(i), row.codeUnitAt(i), row.codeUnitAt(i))
                            : const Color(0xFF000000),
                      ),
                    ),
                ],
              ),
            const SizedBox(height: cell),
            Text(
              '${lines.join('\n')}\n$heartbeat',
              style: const TextStyle(
                color: Color(0xFFFFFFFF),
                fontSize: 12,
                decoration: TextDecoration.none,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

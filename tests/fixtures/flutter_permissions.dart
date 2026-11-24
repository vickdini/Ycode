// Shows the privacy permissions and notifications the native probe in
// flutter_permissions.m reports over the "ycode/permissions" method channel.
//
// Each report is a row keyed by its first character. The rows are drawn in a
// fixed order as grey cells in the safe area's top left corner, one 8-point
// cell per character, whose red, green, and blue channels all equal the
// character code. A row that hasn't arrived yet shows its key and "-". Unused
// cells are black. tests/flutter_permissions.py reads the rows back.
//
// Tapping anywhere asks for reminders access, which the Info.plist doesn't
// describe.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const channel = MethodChannel('ycode/permissions');
const cell = 8.0;
const columns = 32;
const keys = ['b', 'r', 'a', 'x', 'c', 'q', 'w', 'd', 't', 'k', 'n', 'm'];

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: PermissionsProbe()));
}

class PermissionsProbe extends StatefulWidget {
  const PermissionsProbe({super.key});

  @override
  State<PermissionsProbe> createState() => _PermissionsProbeState();
}

class _PermissionsProbeState extends State<PermissionsProbe> {
  final rows = <String, String>{};
  int heartbeat = 0;
  Timer? timer;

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
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      final early = await channel.invokeListMethod<String>('events') ?? [];
      early.forEach(add);
    });
  }

  @override
  void dispose() {
    timer?.cancel();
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
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () => channel.invokeMethod<void>('reminders'),
      child: ColoredBox(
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
      ),
    );
  }
}

// Shows what a Flutter app learns about the simulated device: MediaQuery size,
// devicePixelRatio, padding (safe area) and viewPadding, and the native traits
// that flutter_device_profile.m reports. A green box fills exactly the safe
// area, so tests/flutter_device_profile.py can check the insets by pixels.
//
// The same values are drawn as a strip of grey cells in the safe area's top
// left corner: one row per value and one 8-point cell per character, whose
// red, green, and blue channels all equal the character code. Unused cells are
// black.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const channel = MethodChannel('ycode/device_profile');
const background = Color(0xFF101820);
const safeArea = Color(0xFF2E9B57);
const cell = 8.0;
const columns = 32;

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: DeviceProfileProbe()));
}

String number(double value) =>
    value == value.roundToDouble() ? value.toInt().toString() : value.toStringAsFixed(2);

String insets(EdgeInsets edges) =>
    [edges.top, edges.left, edges.bottom, edges.right].map(number).join(',');

class DeviceProfileProbe extends StatefulWidget {
  const DeviceProfileProbe({super.key});

  @override
  State<DeviceProfileProbe> createState() => _DeviceProfileProbeState();
}

class _DeviceProfileProbeState extends State<DeviceProfileProbe> {
  List<String>? traits;
  Orientation? queried;

  // Size classes and the status bar change with orientation, so ask again
  // after each rotation.
  void query(Orientation orientation) {
    if (queried == orientation) return;
    queried = orientation;
    channel.invokeListMethod<String>('traits').then((values) {
      if (mounted && queried == orientation) setState(() => traits = values);
    });
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    query(media.orientation);
    final geometry = '${number(media.size.width)}x${number(media.size.height)}'
        '@${number(media.devicePixelRatio)}';
    final rows = [
      geometry,
      'p${insets(media.padding)}',
      'v${insets(media.viewPadding)}',
      ...?traits,
    ];
    const labels = [
      'size', 'padding', 'viewPadding', 'trait idiom', 'device idiom', 'width class',
      'height class', 'model', 'name', 'uname', 'hw.machine', 'model id', 'device name',
      'status bar', 'status bar manager',
    ];
    final description = [
      for (var i = 0; i < rows.length; i++) '${labels[i]}: ${rows[i]}',
      if (traits == null) 'Loading native traits',
    ].join('\n');
    return ColoredBox(
      color: background,
      child: Padding(
        padding: media.padding,
        child: ColoredBox(
          color: safeArea,
          child: Padding(
            padding: const EdgeInsets.all(cell),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (final row in rows)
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
                // Clip the text instead of overflowing on short landscape screens.
                Expanded(
                  child: ClipRect(
                    child: Text(
                      description,
                      style: const TextStyle(
                        color: Color(0xFFFFFFFF),
                        fontSize: 12,
                        decoration: TextDecoration.none,
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

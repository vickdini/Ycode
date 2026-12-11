// A probe for the system UI around a Flutter app: the status bar's style and
// visibility, the orientation, and the safe area, to compare Ycode with
// Apple's Simulator (tests/compare_simulator.py) and to check Ycode alone
// (tests/flutter_system_ui.py).
//
// Apple's Simulator has no command-line taps or rotation, so the scene comes
// from the GALLERY_SCENE environment variable (SIMCTL_CHILD_GALLERY_SCENE),
// which the gallery-compare app delegate passes to Dart: comma-separated
// words, any of
//
//   landscape   ask for landscape right (the device's top on the left), as
//               Ycode's YCODE_ROTATE_AFTER_FIRST_FRAME=landscape turns it
//   light       light status bar content (SystemUiOverlayStyle.light)
//   dark        dark status bar content (SystemUiOverlayStyle.dark)
//   hidden      hide the status bar (SystemUiMode.manual without the top)
//   bg=RRGGBB   the background colour; white, or black in dark mode, otherwise
//
// The safe area is filled with a tint of the background, and its size,
// padding, and view padding are drawn in its top left corner as rows of grey
// cells, one 8-point cell per character whose red, green, and blue all equal
// the character code, as the device-profile fixture does.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const channel = MethodChannel('gallery_compare');
const cell = 8.0;
const columns = 32;

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  String scene = '';
  try {
    scene = await channel.invokeMethod<String>('scene') ?? '';
  } on MissingPluginException {
    // Built without the gallery app delegate.
  }
  final words = scene.split(',').map((word) => word.trim()).where((word) => word.isNotEmpty);
  if (words.contains('landscape')) {
    await SystemChrome.setPreferredOrientations([DeviceOrientation.landscapeRight]);
  }
  if (words.contains('hidden')) {
    // Not awaited: the reply can wait for the status bar's animation.
    SystemChrome.setEnabledSystemUIMode(SystemUiMode.manual, overlays: [SystemUiOverlay.bottom]);
  }
  Color? background;
  for (final word in words) {
    if (word.startsWith('bg=')) {
      background = Color(0xFF000000 | int.parse(word.substring(3), radix: 16));
    }
  }
  final style = words.contains('light')
      ? SystemUiOverlayStyle.light
      : words.contains('dark')
          ? SystemUiOverlayStyle.dark
          : null;
  debugPrint('SYSTEM_UI scene=$scene');
  runApp(SystemUiProbe(background: background, style: style));
}

String number(double value) =>
    value == value.roundToDouble() ? value.toInt().toString() : value.toStringAsFixed(2);

String insets(EdgeInsets edges) =>
    [edges.top, edges.left, edges.bottom, edges.right].map(number).join(',');

class SystemUiProbe extends StatelessWidget {
  const SystemUiProbe({super.key, this.background, this.style});

  final Color? background;
  final SystemUiOverlayStyle? style;

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final dark = media.platformBrightness == Brightness.dark;
    final fill = background ?? (dark ? const Color(0xFF000000) : const Color(0xFFFFFFFF));
    // The safe area: a few steps from the background towards mid grey.
    final tint = Color.lerp(fill, const Color(0xFF3C8C64), 0.25)!;
    final rows = [
      '${number(media.size.width)}x${number(media.size.height)}@${number(media.devicePixelRatio)}',
      'p${insets(media.padding)}',
      'v${insets(media.viewPadding)}',
    ];
    debugPrint('SYSTEM_UI ${rows.join(' ')}');
    Widget probe = Directionality(
      textDirection: TextDirection.ltr,
      child: ColoredBox(
        color: fill,
        child: Padding(
          padding: media.padding,
          child: ColoredBox(
            color: tint,
            child: Padding(
              padding: const EdgeInsets.all(cell),
              child: Align(
                alignment: Alignment.topLeft,
                child: Column(
                  mainAxisSize: MainAxisSize.min,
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
                                    ? Color.fromARGB(255, row.codeUnitAt(i),
                                        row.codeUnitAt(i), row.codeUnitAt(i))
                                    : const Color(0xFF000000),
                              ),
                            ),
                        ],
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
    if (style != null) {
      probe = AnnotatedRegion<SystemUiOverlayStyle>(value: style!, child: probe);
    }
    return probe;
  }
}

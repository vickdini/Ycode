// Text rows for comparing Ycode's text with Apple's Simulator
// (tests/compare_simulator.py, measured by tests/text_compare_metrics.py).
// Black "Handgloves" on white, one per row, each in a box of a fixed height
// (1.5 × its size) below a 60-point top margin and 16 points from the left,
// so both sides put every row at the same place and its ink can be measured.
// The environment variable GALLERY_SCENE (read by the native side in
// flutter_gallery_compare.swift) picks the rows:
//   (empty)   12, 14, 17, 20, 22, 28, 34, 48 points at weight 400, then 700,
//             in the theme's family (CupertinoSystemText on iOS)
//   display   the same in CupertinoSystemDisplay
//   weights   17 and 34 points at weights 100–900
//   theme     Material's text theme styles, displayLarge to labelSmall
//   opsz      24 points with the `opsz` axis set to 10, 14, 17, 20, 24, 28,
//             32, 40, and 60, at weight 400, then 700
// A scene ending in `:alt` draws "Wavy fox 27" instead of "Handgloves".
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

String scene = '';

String sample = 'Handgloves';
const sizes = [12.0, 14.0, 17.0, 20.0, 22.0, 28.0, 34.0, 48.0];
const opticalSizes = [10.0, 14.0, 17.0, 20.0, 24.0, 28.0, 32.0, 40.0, 60.0];

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  scene = await const MethodChannel('gallery_compare').invokeMethod<String>('scene') ?? '';
  if (scene.endsWith(':alt')) {
    scene = scene.substring(0, scene.length - 4);
    sample = 'Wavy fox 27';
  }
  runApp(const TextCompareApp());
}

class TextCompareApp extends StatelessWidget {
  const TextCompareApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      debugShowCheckedModeBanner: false,
      title: 'Text compare',
      theme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.light),
      home: const TextComparePage(),
    );
  }
}

class TextComparePage extends StatelessWidget {
  const TextComparePage({super.key});

  Widget row(double size, TextStyle style) => SizedBox(
        height: size * 1.5,
        child: Align(
          alignment: Alignment.topLeft,
          child: Text(
            sample,
            softWrap: false,
            maxLines: 1,
            style: style.copyWith(fontSize: size, letterSpacing: 0, color: Colors.black),
          ),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final rows = <Widget>[];
    final base = TextStyle(fontFamily: scene == 'display' ? 'CupertinoSystemDisplay' : null);
    if (scene == 'weights') {
      for (final size in [17.0, 34.0]) {
        for (final weight in FontWeight.values) {
          rows.add(row(size, base.copyWith(fontWeight: weight)));
        }
      }
    } else if (scene == 'opsz') {
      for (final weight in [FontWeight.w400, FontWeight.w700]) {
        for (final opsz in opticalSizes) {
          rows.add(row(24, base.copyWith(
            fontWeight: weight,
            fontVariations: [FontVariation('wght', weight.value.toDouble()), FontVariation('opsz', opsz)],
          )));
        }
      }
    } else if (scene == 'theme') {
      final t = Theme.of(context).textTheme;
      for (final style in [
        t.displayLarge, t.displayMedium, t.displaySmall, t.headlineLarge, t.headlineMedium,
        t.headlineSmall, t.titleLarge, t.titleMedium, t.titleSmall, t.bodyLarge, t.bodyMedium,
        t.bodySmall, t.labelLarge, t.labelMedium, t.labelSmall,
      ]) {
        final s = style!;
        rows.add(SizedBox(
          height: s.fontSize! * 1.5,
          child: Align(
            alignment: Alignment.topLeft,
            child: Text(sample, softWrap: false, maxLines: 1, style: s.copyWith(color: Colors.black)),
          ),
        ));
      }
    } else {
      for (final weight in [FontWeight.w400, FontWeight.w700]) {
        for (final size in sizes) {
          rows.add(row(size, base.copyWith(fontWeight: weight)));
        }
      }
    }
    return Scaffold(
      backgroundColor: Colors.white,
      body: Padding(
        padding: const EdgeInsets.only(left: 16, top: 60),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: rows),
      ),
    );
  }
}

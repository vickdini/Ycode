// Shows what a Flutter app learns about the simulated device's settings:
// appearance, text size, bold text, reduced motion, increased contrast, the
// 24-hour clock, preferred languages, the locale, and the time zone, both from
// Flutter's own APIs and from the native probe in flutter_traits.m.
//
// The values are drawn as rows of grey cells in the safe area's top left
// corner, one 8-point cell per character, whose red, green, and blue channels
// all equal the character code. Unused cells are black.
// tests/flutter_traits.py reads the rows back from the frame.

import 'dart:io' show Platform;
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const channel = MethodChannel('ycode/traits');
const cell = 8.0;
const columns = 32;

void main() {
  runApp(const MaterialApp(debugShowCheckedModeBanner: false, home: TraitsProbe()));
}

String bit(bool value) => value ? '1' : '0';

String zone(DateTime time) => '${time.timeZoneName},${time.timeZoneOffset.inMinutes}';

String category(String value) => value.replaceFirst('UICTContentSizeCategory', '');

class TraitsProbe extends StatefulWidget {
  const TraitsProbe({super.key});

  @override
  State<TraitsProbe> createState() => _TraitsProbeState();
}

class _TraitsProbeState extends State<TraitsProbe> with WidgetsBindingObserver {
  List<String>? native;
  String? queried;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  // Locale and reduce motion changes don't rebuild this widget through
  // MediaQuery.
  @override
  void didChangeLocales(List<Locale>? locales) => setState(() {});

  @override
  void didChangeAccessibilityFeatures() => setState(() {});

  // Ask the native side again whenever a setting that Flutter sees changes.
  void query(String key) {
    if (queried == key) return;
    queried = key;
    channel.invokeListMethod<String>('traits').then((values) {
      if (mounted && queried == key) setState(() => native = values);
    });
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final dispatcher = ui.PlatformDispatcher.instance;
    final now = DateTime.now();
    final winter = DateTime.utc(2025, 1, 15, 12).toLocal();
    final rows = [
      media.platformBrightness == Brightness.dark ? 'dark' : 'light',
      't${media.textScaler.scale(1000).round()}',
      // iOS reports Reduce Motion as reduceMotion, not disableAnimations.
      'a${bit(media.boldText)}${bit(dispatcher.accessibilityFeatures.reduceMotion)}'
          '${bit(media.highContrast)}${bit(media.alwaysUse24HourFormat)}'
          '${bit(media.disableAnimations)}',
      dispatcher.locales.map((locale) => locale.toLanguageTag()).join(','),
      Platform.localeName,
      zone(now),
      zone(winter),
    ];
    query(rows.join('|'));
    final values = native;
    if (values != null) {
      // style, contrast, legibility weight, trait category, app category,
      // bold, reduce motion, darker colors, locale id, language, country,
      // time zone name, minutes from GMT, then preferred languages and
      // notification counts.
      rows.addAll([
        's${values[0]},${values[1]},${values[2]}',
        '${category(values[3])},${category(values[4])}',
        'x${values[5]}${values[6]}${values[7]}',
        '${values[8]},${values[9]},${values[10]}',
        '${values[11]},${values[12]}',
        values[13],
        'n${values[14]}',
      ]);
    }
    const labels = [
      'brightness', 'text scale x1000', 'bold, reduce motion, high contrast, 24h, no animations',
      'locales', 'Platform.localeName', 'now', 'January',
      'trait style, contrast, weight', 'trait and app text size', 'UIAccessibility',
      'NSLocale', 'NSTimeZone', 'preferredLanguages', 'notifications',
    ];
    final description = [
      for (var i = 0; i < rows.length; i++) '${labels[i]}: ${rows[i]}',
      if (values == null) 'Loading native traits',
    ].join('\n');
    return ColoredBox(
      color: const Color(0xFF101820),
      child: Padding(
        padding: media.padding + const EdgeInsets.all(cell),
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
    );
  }
}

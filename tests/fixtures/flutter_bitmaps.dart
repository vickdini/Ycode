import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final raw = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    Uint8List.fromList([
      255, 0, 0, 255, 0, 255, 0, 255,
      0, 0, 255, 255, 255, 255, 0, 255,
    ]),
    2, 2, ui.PixelFormat.rgba8888, raw.complete,
  );
  final codec = await ui.instantiateImageCodec(base64Decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR4nGP4z8DwHwyBNBAw/AcAR8oI+ItOQ4UAAAAASUVORK5CYII=',
  ));
  final png = (await codec.getNextFrame()).image;
  codec.dispose();
  runApp(CustomPaint(painter: BitmapSample(await raw.future, png), size: Size.infinite));
}

class BitmapSample extends CustomPainter {
  const BitmapSample(this.raw, this.png);
  final ui.Image raw;
  final ui.Image png;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()..filterQuality = FilterQuality.none;
    canvas.drawColor(const Color(0xFFFFFFFF), BlendMode.src);
    canvas.save();
    canvas.translate(20, 40);
    canvas.scale(40);
    canvas.drawImage(raw, Offset.zero, paint);
    canvas.restore();
    canvas.drawImageRect(
      png,
      const Rect.fromLTRB(1, 0, 2, 2),
      const Rect.fromLTRB(140, 40, 220, 120),
      paint,
    );
  }

  @override
  bool shouldRepaint(BitmapSample oldDelegate) => false;
}

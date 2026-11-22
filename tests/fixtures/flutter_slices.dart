import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final image = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    Uint8List.fromList([
      255, 0, 0, 255, 255, 128, 0, 255, 0, 255, 0, 255,
      128, 0, 128, 255, 0, 255, 255, 255, 255, 255, 255, 255,
      0, 0, 255, 255, 255, 0, 255, 255, 255, 255, 0, 255,
    ]),
    3, 3, ui.PixelFormat.rgba8888, image.complete,
  );
  runApp(CustomPaint(painter: SliceSample(await image.future), size: Size.infinite));
}

class SliceSample extends CustomPainter {
  const SliceSample(this.image);
  final ui.Image image;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()..filterQuality = FilterQuality.none;
    const center = Rect.fromLTRB(1, 1, 2, 2);
    canvas.drawColor(const Color(0xFFFFFFFF), BlendMode.src);

    canvas.save();
    canvas.translate(20, 40);
    canvas.scale(10);
    canvas.drawImageNine(image, center, const Rect.fromLTWH(0, 0, 9, 6), paint);
    canvas.restore();
    canvas.save();
    canvas.translate(140, 40);
    canvas.scale(20);
    canvas.drawImageNine(image, center, const Rect.fromLTWH(0, 0, 1.5, 1.5), paint);
    canvas.restore();

    canvas.drawAtlas(
      image,
      [RSTransform(30, 0, 20, 150), RSTransform(0, 25, 115, 150)],
      [const Rect.fromLTWH(0, 0, 1, 1), center],
      null, null, null, paint,
    );
    canvas.drawAtlas(
      image,
      [RSTransform(30, 0, 150, 150)],
      [const Rect.fromLTWH(2, 2, 1, 1)],
      [const Color(0xFF00FF00)], BlendMode.modulate, null, paint,
    );
  }

  @override
  bool shouldRepaint(SliceSample oldDelegate) => false;
}

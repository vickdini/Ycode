import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

void main() =>
    runApp(const CustomPaint(painter: GradientSample(), size: Size.infinite));

class GradientSample extends CustomPainter {
  const GradientSample();

  @override
  void paint(Canvas canvas, Size size) {
    const colors = [Color(0xFFFF0000), Color(0xFF0000FF)];
    canvas.drawColor(const Color(0xFFFFFFFF), BlendMode.src);
    canvas.drawRect(
      const Rect.fromLTRB(20, 40, 340, 120),
      Paint()
        ..shader = ui.Gradient.linear(
          const Offset(20, 0),
          const Offset(340, 0),
          colors,
        ),
    );
    canvas.drawRect(
      const Rect.fromLTRB(20, 140, 340, 300),
      Paint()..shader = ui.Gradient.radial(const Offset(180, 220), 80, colors),
    );
    canvas.drawRect(
      const Rect.fromLTRB(20, 320, 340, 480),
      Paint()
        ..shader = ui.Gradient.sweep(
          const Offset(180, 400),
          colors,
          null,
          TileMode.clamp,
          0,
          2 * math.pi,
        ),
    );
    canvas.drawRect(
      const Rect.fromLTRB(20, 500, 340, 580),
      Paint()..color = const Color(0xFF00FF00),
    );
  }

  @override
  bool shouldRepaint(GradientSample oldDelegate) => false;
}
